//! Linux FD-only self-sandbox: seccomp-bpf (`seccompiler`) then Landlock (`landlock`), then
//! capability drop. Safe crates only; `#![forbid(unsafe_code)]` holds crate-wide.
//!
//! Order in [`LinuxSandbox::apply`]:
//! 1. **seccomp-bpf** via `seccompiler` (it sets `PR_SET_NO_NEW_PRIVS` itself): deny-list with
//!    default action Allow so `mmap`/`madvise`/`memfd_create` keep working for PDFs > 4 MiB.
//!    `clone3` answers `ENOSYS` so glibc falls back to `clone`; `clone` is denied **only when
//!    `CLONE_THREAD` is not set** (process creation), so threads keep working. `setsid` is denied
//!    with `deny_fork` so a service never leaves the process group the host kills. `io_uring_*`
//!    is denied with `deny_network`: io_uring operations do not pass the syscall gate, so an
//!    open ring would bypass every deny below. Process introspection and namespace/mount
//!    changes (`ptrace`, `process_vm_*`, `pidfd_getfd`, `kcmp`, `unshare`, `setns`, `mount`,
//!    `fsopen`, `open_tree`, `userfaultfd`, `bpf`) are denied with `deny_fork`. Every denied
//!    syscall is also denied under its x32 number (`nr | 0x4000_0000`): x32 shares
//!    `AUDIT_ARCH_X86_64`, so without the twin entries the x32 ABI would bypass the whole list.
//!    Beyond the policy flags, a compromised parser gets nothing from process or file
//!    management either: no `setpgid` (it would leave the group the host kills), no signal to
//!    another process (`kill` only to itself or its own group, `tgkill` only to its own thread
//!    group), no metadata change on any path or fd it still holds (`chmod`/`chown`/`utimes`
//!    families, xattr setters — Landlock does not gate those, so the inherited document fd
//!    is the target), no path `truncate` (Landlock gates it only from ABI 3) and `prlimit64`
//!    on itself only.
//! 2. **Landlock**: probe ABI 6 → 1 (hard requirement, no silent downgrade), every access
//!    right of that ABI is handled (read **and** write family), read-only rules for `font_dirs`
//!    only, and from ABI 6 the scopes `AbstractUnixSocket` + `Signal` (no connection to
//!    abstract sockets created outside the sandbox, no signal to a process outside it),
//!    `restrict_self()`. Inherited fd 0 stays readable (Landlock does not restrict
//!    already-open fds).
//! 3. **Capabilities**: effective/permitted/inheritable sets are read; they are cleared only if
//!    non-empty. Under `NO_NEW_PRIVS` an unprivileged service (the only kind scode spawns) holds
//!    nothing to drop and cannot regain any, and `execve` is denied anyway, so on this box the
//!    step is a no-op that is verified rather than assumed.
//!
//! Never used: `RLIMIT_AS` (breaks `mmap` for PDFs > 4 MiB) and `PR_SET_PDEATHSIG` (fires on
//! the creating thread's exit; the host uses socket EOF + own process group + `killpg`).

use std::collections::BTreeMap;

use landlock::{
    ABI, Access, AccessFs, BitFlags, CompatLevel, Compatible, Ruleset, RulesetAttr,
    RulesetCreatedAttr, RulesetStatus, Scope, path_beneath_rules,
};
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use seccompiler::{
    SeccompAction, SeccompCmpArgLen, SeccompCmpOp, SeccompCondition, SeccompFilter, SeccompRule,
};

use super::{PlatformSandbox, SandboxPolicy};

const CLONE_THREAD: u64 = 0x0001_0000;
const EPERM: u32 = 1;
const ENOSYS: u32 = 38;

/// Syscall numbers per architecture. Negative: the syscall does not exist there.
///
/// aarch64 is the generic table: `__NR_socket 198`, `__NR_accept 202`, `__NR_accept4 242`,
/// `__NR_ptrace 117`, `__NR_unshare 97`, `__NR_setns 268`, `__NR_process_vm_readv 270`,
/// `__NR_process_vm_writev 271`, `__NR_kcmp 272`, `__NR_bpf 280`, `__NR_userfaultfd 282`,
/// `__NR_open_tree 428`, `__NR_fsopen 430`, `__NR_pidfd_open 434`, `__NR_pidfd_getfd 438`
/// (`asm-generic/unistd.h`, linux-libc-dev 6.12.94-1, read on the host).
#[cfg(target_arch = "x86_64")]
mod sysno {
    pub const SOCKET: i64 = 41;
    pub const SOCKETPAIR: i64 = 53;
    pub const CONNECT: i64 = 42;
    pub const ACCEPT: i64 = 43;
    pub const ACCEPT4: i64 = 288;
    pub const BIND: i64 = 49;
    pub const LISTEN: i64 = 50;
    pub const EXECVE: i64 = 59;
    pub const EXECVEAT: i64 = 322;
    pub const FORK: i64 = 57;
    pub const VFORK: i64 = 58;
    pub const CLONE: i64 = 56;
    pub const CLONE3: i64 = 435;
    pub const SETSID: i64 = 112;
    pub const IO_URING_SETUP: i64 = 425;
    pub const IO_URING_ENTER: i64 = 426;
    pub const IO_URING_REGISTER: i64 = 427;
    pub const PTRACE: i64 = 101;
    pub const PROCESS_VM_READV: i64 = 310;
    pub const PROCESS_VM_WRITEV: i64 = 311;
    pub const KCMP: i64 = 312;
    pub const PIDFD_OPEN: i64 = 434;
    pub const PIDFD_GETFD: i64 = 438;
    pub const UNSHARE: i64 = 272;
    pub const SETNS: i64 = 308;
    pub const MOUNT: i64 = 165;
    pub const FSOPEN: i64 = 430;
    pub const OPEN_TREE: i64 = 428;
    pub const USERFAULTFD: i64 = 323;
    pub const BPF: i64 = 321;
    pub const KILL: i64 = 62;
    pub const TGKILL: i64 = 234;
    pub const TKILL: i64 = 200;
    pub const RT_SIGQUEUEINFO: i64 = 129;
    pub const RT_TGSIGQUEUEINFO: i64 = 297;
    pub const PIDFD_SEND_SIGNAL: i64 = 424;
    pub const SETPGID: i64 = 109;
    pub const UTIME: i64 = 132;
    pub const UTIMES: i64 = 235;
    pub const UTIMENSAT: i64 = 280;
    pub const FUTIMESAT: i64 = 261;
    pub const CHMOD: i64 = 90;
    pub const FCHMOD: i64 = 91;
    pub const FCHMODAT: i64 = 268;
    pub const FCHMODAT2: i64 = 452;
    pub const CHOWN: i64 = 92;
    pub const FCHOWN: i64 = 93;
    pub const LCHOWN: i64 = 94;
    pub const FCHOWNAT: i64 = 260;
    pub const SETXATTR: i64 = 188;
    pub const LSETXATTR: i64 = 189;
    pub const FSETXATTR: i64 = 190;
    pub const REMOVEXATTR: i64 = 197;
    pub const LREMOVEXATTR: i64 = 198;
    pub const FREMOVEXATTR: i64 = 199;
    pub const TRUNCATE: i64 = 76;
    pub const PRLIMIT64: i64 = 302;
}

#[cfg(target_arch = "aarch64")]
mod sysno {
    pub const SOCKET: i64 = 198;
    pub const SOCKETPAIR: i64 = 199;
    pub const CONNECT: i64 = 203;
    pub const ACCEPT: i64 = 202;
    pub const ACCEPT4: i64 = 242;
    pub const BIND: i64 = 200;
    pub const LISTEN: i64 = 201;
    pub const EXECVE: i64 = 221;
    pub const EXECVEAT: i64 = 281;
    pub const FORK: i64 = -1;
    pub const VFORK: i64 = -1;
    pub const CLONE: i64 = 220;
    pub const CLONE3: i64 = 435;
    pub const SETSID: i64 = 157;
    pub const IO_URING_SETUP: i64 = 425;
    pub const IO_URING_ENTER: i64 = 426;
    pub const IO_URING_REGISTER: i64 = 427;
    pub const PTRACE: i64 = 117;
    pub const PROCESS_VM_READV: i64 = 270;
    pub const PROCESS_VM_WRITEV: i64 = 271;
    pub const KCMP: i64 = 272;
    pub const PIDFD_OPEN: i64 = 434;
    pub const PIDFD_GETFD: i64 = 438;
    pub const UNSHARE: i64 = 97;
    pub const SETNS: i64 = 268;
    pub const MOUNT: i64 = 40;
    pub const FSOPEN: i64 = 430;
    pub const OPEN_TREE: i64 = 428;
    pub const USERFAULTFD: i64 = 282;
    pub const BPF: i64 = 280;
    pub const KILL: i64 = 129;
    pub const TGKILL: i64 = 131;
    pub const TKILL: i64 = 130;
    pub const RT_SIGQUEUEINFO: i64 = 138;
    pub const RT_TGSIGQUEUEINFO: i64 = 240;
    pub const PIDFD_SEND_SIGNAL: i64 = 424;
    pub const SETPGID: i64 = 154;
    pub const UTIME: i64 = -1;
    pub const UTIMES: i64 = -1;
    pub const UTIMENSAT: i64 = 88;
    pub const FUTIMESAT: i64 = -1;
    pub const CHMOD: i64 = -1;
    pub const FCHMOD: i64 = 52;
    pub const FCHMODAT: i64 = 53;
    pub const FCHMODAT2: i64 = 452;
    pub const CHOWN: i64 = -1;
    pub const FCHOWN: i64 = 55;
    pub const LCHOWN: i64 = -1;
    pub const FCHOWNAT: i64 = 54;
    pub const SETXATTR: i64 = 5;
    pub const LSETXATTR: i64 = 6;
    pub const FSETXATTR: i64 = 7;
    pub const REMOVEXATTR: i64 = 14;
    pub const LREMOVEXATTR: i64 = 15;
    pub const FREMOVEXATTR: i64 = 16;
    pub const TRUNCATE: i64 = 45;
    pub const PRLIMIT64: i64 = 261;
}

/// The x86_64 numbers were read from `/usr/include/x86_64-linux-gnu/asm/unistd_64.h`, the
/// aarch64 ones from `/usr/include/asm-generic/unistd.h` (linux-libc-dev 6.12.94-1, this host);
/// `-1` marks a syscall the architecture does not have.
///
/// `__X32_SYSCALL_BIT`: x86_64 x32 syscall numbers are the native number with bit 30 set.
const X32_BIT: i64 = 0x4000_0000;

/// Outcome of a successful [`LinuxSandbox::apply`], for logs and self-tests.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct SandboxReport {
    /// Landlock ABI the ruleset was created for.
    pub landlock_abi: u32,
    /// Font directories that existed and got a read rule.
    pub font_rules: usize,
    /// Landlock access rights handled by the ruleset (read and write family).
    pub handled_access: u64,
    /// Landlock scopes handled by the ruleset (ABI 6: abstract sockets and signals).
    pub scopes: u64,
    /// Whether the process held any capability before the drop.
    pub had_capabilities: bool,
}

/// Linux implementation of [`PlatformSandbox`].
#[derive(Clone, Copy, Debug, Default)]
pub struct LinuxSandbox;

impl PlatformSandbox for LinuxSandbox {
    fn apply(&self, policy: &SandboxPolicy) -> ScodeResult<()> {
        self.apply_reported(policy).map(|_| ())
    }
}

impl LinuxSandbox {
    /// Applies the policy and returns what was enforced.
    pub fn apply_reported(&self, policy: &SandboxPolicy) -> ScodeResult<SandboxReport> {
        let arch = match std::env::consts::ARCH {
            "x86_64" | "aarch64" => std::env::consts::ARCH,
            other => {
                return Err(ScodeError::new(
                    ErrorCode::Unsupported,
                    format!("seccomp sandbox: unsupported architecture {other}"),
                ));
            }
        };
        apply_seccomp(policy, arch)?;
        let (landlock_abi, font_rules, handled_access, scopes) =
            apply_landlock(&policy.expanded_font_dirs())?;
        let had_capabilities = drop_capabilities()?;
        Ok(SandboxReport {
            landlock_abi,
            font_rules,
            handled_access,
            scopes,
            had_capabilities,
        })
    }
}

fn seccomp_error<E: std::fmt::Display>(error: E) -> ScodeError {
    ScodeError::new(
        ErrorCode::Permission,
        format!("sandbox: seccomp filter could not be installed ({error})"),
    )
    .with_detail("fail closed: refusing to run the service unsandboxed")
}

fn rule(conditions: Vec<SeccompCondition>) -> ScodeResult<SeccompRule> {
    SeccompRule::new(conditions)
        .map_err(|error| ScodeError::new(ErrorCode::Internal, format!("seccomp rule: {error}")))
}

fn deny(rules: &mut BTreeMap<i64, Vec<SeccompRule>>, syscall: i64) {
    if syscall >= 0 {
        rules.entry(syscall).or_default();
    }
}

/// Adds the deny rule for a `pid_t`-first syscall so that it stays usable on the calling
/// process only: denied unless the first argument is `pid` (and, with `zero_ok`, `0`, which
/// the kernel reads as "the caller"). A rule is the condition that *triggers* the deny action.
fn only_self(
    rules: &mut BTreeMap<i64, Vec<SeccompRule>>,
    syscall: i64,
    pid: u32,
    zero_ok: bool,
) -> ScodeResult<()> {
    if syscall < 0 {
        return Ok(());
    }
    let mut conditions = vec![condition(0, SeccompCmpOp::Ne, u64::from(pid))?];
    if zero_ok {
        conditions.push(condition(0, SeccompCmpOp::Ne, 0)?);
    }
    rules.entry(syscall).or_default().push(rule(conditions)?);
    Ok(())
}

fn condition(index: u8, op: SeccompCmpOp, value: u64) -> ScodeResult<SeccompCondition> {
    SeccompCondition::new(index, SeccompCmpArgLen::Dword, op, value)
        .map_err(|error| ScodeError::internal(format!("seccomp condition: {error}")))
}

/// Denies what no document parser needs and a compromised one could weaponise: process-group
/// changes, signals to other processes, metadata changes on any path or inherited fd, path
/// `truncate` and `prlimit64` on other processes. Always applied, whatever the policy flags.
fn deny_parser_escalation(rules: &mut BTreeMap<i64, Vec<SeccompRule>>) -> ScodeResult<()> {
    let pid = std::process::id();
    for syscall in [
        sysno::SETPGID,
        sysno::TKILL,
        sysno::RT_SIGQUEUEINFO,
        sysno::RT_TGSIGQUEUEINFO,
        sysno::PIDFD_SEND_SIGNAL,
        sysno::UTIME,
        sysno::UTIMES,
        sysno::UTIMENSAT,
        sysno::FUTIMESAT,
        sysno::CHMOD,
        sysno::FCHMOD,
        sysno::FCHMODAT,
        sysno::FCHMODAT2,
        sysno::CHOWN,
        sysno::FCHOWN,
        sysno::LCHOWN,
        sysno::FCHOWNAT,
        sysno::SETXATTR,
        sysno::LSETXATTR,
        sysno::FSETXATTR,
        sysno::REMOVEXATTR,
        sysno::LREMOVEXATTR,
        sysno::FREMOVEXATTR,
        sysno::TRUNCATE,
    ] {
        deny(rules, syscall);
    }
    only_self(rules, sysno::KILL, pid, true)?;
    only_self(rules, sysno::TGKILL, pid, false)?;
    only_self(rules, sysno::PRLIMIT64, pid, true)?;
    Ok(())
}

fn apply_seccomp(policy: &SandboxPolicy, arch: &str) -> ScodeResult<()> {
    let arch: seccompiler::TargetArch = arch
        .try_into()
        .map_err(|_| ScodeError::new(ErrorCode::Unsupported, "seccomp: unknown arch"))?;
    let mut denied = BTreeMap::new();
    deny_parser_escalation(&mut denied)?;
    if policy.deny_network {
        for syscall in [
            sysno::SOCKET,
            sysno::SOCKETPAIR,
            sysno::CONNECT,
            sysno::ACCEPT,
            sysno::ACCEPT4,
            sysno::BIND,
            sysno::LISTEN,
            sysno::IO_URING_SETUP,
            sysno::IO_URING_ENTER,
            sysno::IO_URING_REGISTER,
        ] {
            deny(&mut denied, syscall);
        }
    }
    if policy.deny_exec {
        deny(&mut denied, sysno::EXECVE);
        deny(&mut denied, sysno::EXECVEAT);
    }
    if policy.deny_fork {
        for syscall in [
            sysno::FORK,
            sysno::VFORK,
            sysno::SETSID,
            sysno::PTRACE,
            sysno::PROCESS_VM_READV,
            sysno::PROCESS_VM_WRITEV,
            sysno::KCMP,
            sysno::PIDFD_OPEN,
            sysno::PIDFD_GETFD,
            sysno::UNSHARE,
            sysno::SETNS,
            sysno::MOUNT,
            sysno::FSOPEN,
            sysno::OPEN_TREE,
            sysno::USERFAULTFD,
            sysno::BPF,
        ] {
            deny(&mut denied, syscall);
        }
        let no_thread = SeccompCondition::new(
            0,
            SeccompCmpArgLen::Qword,
            SeccompCmpOp::MaskedEq(CLONE_THREAD),
            0,
        )
        .map_err(|error| ScodeError::internal(format!("seccomp clone condition: {error}")))?;
        if sysno::CLONE >= 0 {
            denied
                .entry(sysno::CLONE)
                .or_default()
                .push(rule(vec![no_thread])?);
        }
    }
    denied = with_x32_twins(denied);
    let filter = SeccompFilter::new(
        denied,
        SeccompAction::Allow,
        SeccompAction::Errno(EPERM),
        arch,
    )
    .map_err(seccomp_error)?;
    let program: seccompiler::BpfProgram = filter.try_into().map_err(seccomp_error)?;
    seccompiler::apply_filter_all_threads(&program).map_err(seccomp_error)?;
    if policy.deny_fork {
        let mut clone3: BTreeMap<i64, Vec<SeccompRule>> = BTreeMap::new();
        deny(&mut clone3, sysno::CLONE3);
        clone3 = with_x32_twins(clone3);
        let filter = SeccompFilter::new(
            clone3,
            SeccompAction::Allow,
            SeccompAction::Errno(ENOSYS),
            arch,
        )
        .map_err(seccomp_error)?;
        let program: seccompiler::BpfProgram = filter.try_into().map_err(seccomp_error)?;
        seccompiler::apply_filter_all_threads(&program).map_err(seccomp_error)?;
    }
    Ok(())
}

/// Adds every x32 twin (`nr | X32_BIT`) of the denied syscalls with the same rule chain. A
/// no-op on architectures without x32 (the twin numbers simply never occur).
fn with_x32_twins(denied: BTreeMap<i64, Vec<SeccompRule>>) -> BTreeMap<i64, Vec<SeccompRule>> {
    let twins: Vec<(i64, Vec<SeccompRule>)> = denied
        .iter()
        .map(|(nr, chain)| (nr | X32_BIT, chain.clone()))
        .collect();
    denied.into_iter().chain(twins).collect()
}

fn apply_landlock(font_dirs: &[std::path::PathBuf]) -> ScodeResult<(u32, usize, u64, u64)> {
    let mut last_error = None;
    for abi in [ABI::V6, ABI::V5, ABI::V4, ABI::V3, ABI::V2, ABI::V1] {
        let handled = AccessFs::from_all(abi);
        let scopes: BitFlags<Scope> = Scope::from_all(abi);
        let granted = AccessFs::from_read(abi);
        let rules: Vec<_> = path_beneath_rules(font_dirs.iter(), granted).collect();
        let font_rules = rules.iter().filter(|rule| rule.is_ok()).count();
        let built = Ruleset::default()
            .set_compatibility(CompatLevel::HardRequirement)
            .handle_access(handled)
            .and_then(|ruleset| {
                // why: requesting scopes on an ABI below 6 is a hard-requirement error.
                if scopes.is_empty() {
                    Ok(ruleset)
                } else {
                    ruleset.scope(scopes)
                }
            })
            .and_then(|ruleset| ruleset.create())
            .and_then(|created| created.add_rules(rules))
            .and_then(|created| created.restrict_self());
        match built {
            Ok(status)
                if status.ruleset == RulesetStatus::FullyEnforced
                    && status.no_new_privs
                    && matches!(status.landlock, landlock::LandlockStatus::Available { .. }) =>
            {
                return Ok((abi as u32, font_rules, handled.bits(), scopes.bits()));
            }
            Ok(status) => {
                last_error = Some(format!(
                    "landlock ABI {} not fully enforced: {:?}",
                    abi as u32, status
                ));
            }
            Err(error) => {
                last_error = Some(format!("landlock ABI {}: {error}", abi as u32));
            }
        }
    }
    Err(ScodeError::new(
        ErrorCode::Permission,
        format!(
            "sandbox: no Landlock ABI 1..=6 could be enforced ({})",
            last_error.unwrap_or_default()
        ),
    )
    .with_detail("fail closed: refusing to run the service unsandboxed"))
}

fn drop_capabilities() -> ScodeResult<bool> {
    let sets = [
        caps::CapSet::Effective,
        caps::CapSet::Permitted,
        caps::CapSet::Inheritable,
    ];
    let mut had = false;
    for set in sets {
        let held = caps::read(None, set).map_err(|error| {
            ScodeError::new(ErrorCode::Permission, format!("caps::read: {error}"))
        })?;
        if !held.is_empty() {
            had = true;
            caps::clear(None, set).map_err(|error| {
                ScodeError::new(ErrorCode::Permission, format!("caps::clear: {error}"))
            })?;
        }
    }
    Ok(had)
}
