//! Review D: Linux sandbox probes run in a child process (this test binary re-executed with
//! `REVIEW_SANDBOX_PROBE=<mode>`) so the irreversible seccomp/Landlock filters never touch the
//! harness process.

#![cfg(all(target_os = "linux", feature = "sandbox"))]

use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::process::{Command, Stdio};
use std::time::Duration;

use scode_service::ipc::{Op, Reply};
use scode_service::supervisor::{Launch, Supervisor};

mod common;

#[cfg(target_arch = "x86_64")]
mod raw {
    fn syscall6(nr: u64, a: i64, b: i64, c: i64, d: i64, e: i64, f: i64) -> i64 {
        let r: i64;
        unsafe {
            std::arch::asm!(
                "syscall",
                inlateout("rax") nr => r,
                in("rdi") a, in("rsi") b, in("rdx") c, in("r10") d, in("r8") e, in("r9") f,
                lateout("rcx") _, lateout("r11") _,
            );
        }
        r
    }

    pub fn call(nr: u64) -> i64 {
        syscall6(nr, 0, 0, 0, 0, 0, 0)
    }

    pub fn call1(nr: u64, a: i64) -> i64 {
        syscall6(nr, a, 0, 0, 0, 0, 0)
    }

    pub fn call3(nr: u64, a: i64, b: i64, c: i64) -> i64 {
        syscall6(nr, a, b, c, 0, 0, 0)
    }

    pub fn call5(nr: u64, a: i64, b: i64, c: i64, d: i64, e: i64) -> i64 {
        syscall6(nr, a, b, c, d, e, 0)
    }

    pub fn mmap_file(len: i64, fd: i64) -> i64 {
        syscall6(9, 0, len, 1, 2, fd, 0)
    }

    pub fn exit_group(code: i64) -> ! {
        syscall6(231, code, 0, 0, 0, 0, 0);
        unreachable!()
    }

    pub fn errno(result: i64) -> String {
        if (-4095..0).contains(&result) {
            format!("errno {}", -result)
        } else {
            format!("ok {result}")
        }
    }
}

fn probe_value<T: std::fmt::Debug, E: std::fmt::Debug>(result: Result<T, E>) -> serde_json::Value {
    match result {
        Ok(value) => serde_json::json!({ "ok": format!("{value:?}") }),
        Err(error) => serde_json::json!({ "err": format!("{error:?}") }),
    }
}

fn run_probes() -> serde_json::Value {
    let (before_tx, before_rx) = std::sync::mpsc::channel::<()>();
    let early_thread = std::thread::spawn(move || {
        let _ = before_rx.recv();
        probe_value(std::os::unix::net::UnixStream::pair().map(|_| ()))
    });
    let rlimit_as_before = format!(
        "{:?}",
        rustix::process::getrlimit(rustix::process::Resource::As)
    );
    let policy = scode_service::SandboxPolicy::default();
    let first = scode_service::LinuxSandbox.apply_reported(&policy);
    let second = scode_service::LinuxSandbox.apply_reported(&policy);
    let mut report = serde_json::Map::new();
    report.insert(
        "apply1".into(),
        probe_value(first.as_ref().map(|r| format!("{r:?}"))),
    );
    report.insert(
        "apply2".into(),
        probe_value(second.as_ref().map(|r| format!("{r:?}"))),
    );
    before_tx.send(()).unwrap();
    report.insert(
        "thread_before_apply_socketpair".into(),
        early_thread.join().unwrap(),
    );
    let mut threads = Vec::new();
    for _ in 0..8 {
        threads.push(std::thread::spawn(|| {
            std::os::unix::net::UnixStream::pair()
                .map(|_| ())
                .map_err(|error| error.to_string())
        }));
    }
    let denied = threads
        .into_iter()
        .map(|t| t.join().map(|r| r.is_err()).unwrap_or(false))
        .filter(|denied| *denied)
        .count();
    report.insert(
        "eight_threads_after_apply_denied_socketpair".into(),
        serde_json::json!(denied),
    );
    report.insert(
        "socketpair".into(),
        probe_value(std::os::unix::net::UnixStream::pair().map(|_| ())),
    );
    report.insert(
        "unix_connect".into(),
        probe_value(std::os::unix::net::UnixStream::connect("/nonexistent")),
    );
    report.insert(
        "udp_bind".into(),
        probe_value(std::net::UdpSocket::bind("127.0.0.1:0").map(|_| ())),
    );
    report.insert(
        "tcp_connect".into(),
        probe_value(std::net::TcpStream::connect(("127.0.0.1", 9)).map(|_| ())),
    );
    report.insert(
        "exec_true".into(),
        probe_value(
            std::process::Command::new("/bin/true")
                .status()
                .map(|s| s.to_string()),
        ),
    );
    report.insert(
        "proc_self_status".into(),
        probe_value(std::fs::read_to_string("/proc/self/status").map(|s| s.len())),
    );
    report.insert(
        "proc_self_maps".into(),
        probe_value(std::fs::read_to_string("/proc/self/maps").map(|s| s.len())),
    );
    report.insert(
        "proc_self_fd".into(),
        probe_value(std::fs::read_dir("/proc/self/fd").map(|d| d.count())),
    );
    report.insert(
        "dev_urandom".into(),
        probe_value(std::fs::read("/dev/urandom").map(|_| ())),
    );
    report.insert(
        "etc_ld_so_cache".into(),
        probe_value(std::fs::read("/etc/ld.so.cache").map(|b| b.len())),
    );
    report.insert(
        "etc_localtime".into(),
        probe_value(std::fs::read("/etc/localtime").map(|b| b.len())),
    );
    report.insert(
        "etc_hostname".into(),
        probe_value(std::fs::read_to_string("/etc/hostname").map(|s| s.len())),
    );
    report.insert(
        "usr_share_fonts".into(),
        probe_value(std::fs::read_dir("/usr/share/fonts").map(|d| d.count())),
    );
    report.insert(
        "available_parallelism".into(),
        probe_value(std::thread::available_parallelism().map(|n| n.get())),
    );
    let self_pid = rustix::process::Pid::from_raw(std::process::id() as i32).unwrap();
    report.insert(
        "pidfd_open_self".into(),
        probe_value(
            rustix::process::pidfd_open(self_pid, rustix::process::PidfdFlags::empty()).map(|_| ()),
        ),
    );
    let mut doc = std::io::stdin();
    let mut first_bytes = [0u8; 16];
    report.insert(
        "read_fd0".into(),
        probe_value(doc.read_exact(&mut first_bytes).map(|_| ())),
    );
    report.insert(
        "memfd".into(),
        probe_value(
            scode_service::child::sealed_memfd("review", &[1, 2, 3]).map(|fd| fd.as_raw_fd()),
        ),
    );
    report.insert(
        "rlimit_as_before".into(),
        serde_json::json!(rlimit_as_before),
    );
    report.insert(
        "rlimit_as_after".into(),
        serde_json::json!(format!(
            "{:?}",
            rustix::process::getrlimit(rustix::process::Resource::As)
        )),
    );
    #[cfg(target_arch = "x86_64")]
    {
        use raw::*;
        let self_pid = std::process::id() as i64;
        let parent = rustix::process::getppid().map_or(1, |pid| pid.as_raw_pid() as i64);
        let victim = victim_path();
        let victim = std::ffi::CString::new(victim.to_str().unwrap()).unwrap();
        let mut old_rlimit = [0u64; 2];
        let omitted = [0i64, 0x3fff_fffe_i64, 0, 0x3fff_fffe];
        report.insert("raw_setpgid".into(), serde_json::json!(errno(call(109))));
        report.insert(
            "raw_kill_self".into(),
            serde_json::json!(errno(call1(62, self_pid))),
        );
        report.insert(
            "raw_kill_parent".into(),
            serde_json::json!(errno(call1(62, parent))),
        );
        report.insert(
            "raw_tgkill_self".into(),
            serde_json::json!(errno(call3(234, self_pid, self_pid, 0))),
        );
        report.insert(
            "raw_tgkill_parent".into(),
            serde_json::json!(errno(call3(234, parent, parent, 0))),
        );
        report.insert(
            "raw_prlimit_self".into(),
            serde_json::json!(errno(call5(
                302,
                0,
                7,
                0,
                old_rlimit.as_mut_ptr() as i64,
                0
            ))),
        );
        report.insert(
            "raw_prlimit_parent".into(),
            serde_json::json!(errno(call5(
                302,
                parent,
                7,
                0,
                old_rlimit.as_mut_ptr() as i64,
                0
            ))),
        );
        report.insert(
            "raw_truncate".into(),
            serde_json::json!(errno(call1(76, victim.as_ptr() as i64))),
        );
        report.insert(
            "raw_fchmodat".into(),
            serde_json::json!(errno(call3(268, -100, victim.as_ptr() as i64, 0o600))),
        );
        report.insert(
            "raw_utimensat".into(),
            serde_json::json!(errno(call5(
                280,
                -100,
                victim.as_ptr() as i64,
                omitted.as_ptr() as i64,
                0,
                0
            ))),
        );
        report.insert(
            "raw_x32_kill".into(),
            serde_json::json!(errno(call1(0x4000_0000 + 62, parent))),
        );
        let forked = call(57);
        if forked == 0 {
            exit_group(0);
        }
        report.insert("raw_fork".into(), serde_json::json!(errno(forked)));
        let vforked = call(58);
        if vforked == 0 {
            exit_group(0);
        }
        report.insert("raw_vfork".into(), serde_json::json!(errno(vforked)));
        let cloned = call5(56, 0, 0, 0, 0, 0);
        if cloned == 0 {
            exit_group(0);
        }
        report.insert(
            "raw_clone_fork_flags".into(),
            serde_json::json!(errno(cloned)),
        );
        let mut clone3_args = [0u8; 120];
        report.insert(
            "raw_clone3".into(),
            serde_json::json!(errno(call3(435, clone3_args.as_mut_ptr() as i64, 120, 0))),
        );
        report.insert(
            "raw_execveat".into(),
            serde_json::json!(errno(call5(322, -100, "".as_ptr() as i64, 0, 0, 0x1000))),
        );
        report.insert(
            "raw_unshare_userns".into(),
            serde_json::json!(errno(call1(272, 0x1000_0000))),
        );
        let mut params = [0u8; 256];
        report.insert(
            "raw_io_uring_setup".into(),
            serde_json::json!(errno(call3(425, 4, params.as_mut_ptr() as i64, 0))),
        );
        report.insert(
            "raw_x32_socket".into(),
            serde_json::json!(errno(call3(0x4000_0000 + 41, 2, 1, 0))),
        );
        report.insert(
            "raw_x32_execve".into(),
            serde_json::json!(errno(call(0x4000_0000 + 59))),
        );
        report.insert(
            "raw_x32_ptrace".into(),
            serde_json::json!(errno(call(0x4000_0000 + 101))),
        );
        report.insert(
            "raw_kcmp".into(),
            serde_json::json!(errno(call3(312, -1, -1, 0))),
        );
        report.insert(
            "raw_process_vm_readv".into(),
            serde_json::json!(errno(call(310))),
        );
        report.insert(
            "raw_socket".into(),
            serde_json::json!(errno(call3(41, 2, 1, 0))),
        );
        report.insert(
            "raw_socketpair".into(),
            serde_json::json!(errno(call5(53, 1, 1, 0, 0, 0))),
        );
        report.insert("raw_setsid".into(), serde_json::json!(errno(call(112))));
        let addr = mmap_file(5 * 1024 * 1024, 0);
        report.insert(
            "mmap_fd0_5mib".into(),
            serde_json::json!(if addr < 0 {
                errno(addr)
            } else {
                format!("ok {addr:#x}")
            }),
        );
    }
    serde_json::Value::Object(report)
}

fn victim_path() -> std::path::PathBuf {
    std::env::temp_dir().join("review-m11-victim.txt")
}

#[cfg(target_arch = "x86_64")]
#[test]
fn review_sandbox_probe_entry() {
    if std::env::var("REVIEW_SANDBOX_PROBE").is_err() {
        return;
    }
    std::fs::write(victim_path(), b"v").unwrap();
    let applied =
        scode_service::LinuxSandbox.apply_reported(&scode_service::SandboxPolicy::default());
    let report = match applied {
        Ok(applied) => {
            let mut report = run_probes();
            if let serde_json::Value::Object(map) = &mut report {
                map.insert(
                    "apply_report".into(),
                    serde_json::json!(format!("{applied:?}")),
                );
            }
            report
        }
        Err(error) => {
            serde_json::json!({ "apply_error": error.to_string(), "detail": error.detail })
        }
    };
    println!("REVIEW_PROBE {}", report);
    std::process::exit(0);
}

#[cfg(not(target_arch = "x86_64"))]
#[test]
fn review_sandbox_probe_entry() {}

fn probe_command(mode: &str) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args([
            "review_sandbox_probe_entry",
            "--nocapture",
            "--test-threads=1",
            "--exact",
        ])
        .env("REVIEW_SANDBOX_PROBE", mode)
        .env("TMPDIR", std::env::temp_dir());
    command
}

#[test]
fn d1_sandbox_probes_in_a_child_process() {
    let doc_path = std::env::temp_dir().join("review-doc-5mib.bin");
    let mut file = std::fs::File::create(&doc_path).unwrap();
    file.write_all(&vec![7u8; 5 * 1024 * 1024 + 16]).unwrap();
    drop(file);
    let doc = std::fs::File::open(&doc_path).unwrap();
    let output = probe_command("probes")
        .stdin(Stdio::from(doc))
        .output()
        .expect("spawn probe");
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let report = text
        .lines()
        .find_map(|line| {
            line.find("REVIEW_PROBE {")
                .map(|at| &line[at + "REVIEW_PROBE ".len()..])
        })
        .unwrap_or_else(|| {
            panic!(
                "no probe output; status {:?}\nstdout:\n{text}\nstderr:\n{}",
                output.status,
                String::from_utf8_lossy(&output.stderr)
            )
        });
    let report: serde_json::Value = serde_json::from_str(report).unwrap();
    eprintln!("{}", serde_json::to_string_pretty(&report).unwrap());
    let err = |key: &str| report[key]["err"].as_str().unwrap_or_default().to_owned();
    let ok = |key: &str| report[key]["ok"].as_str().map(str::to_owned);
    assert!(report["apply1"]["ok"].is_string(), "{}", report["apply1"]);
    assert!(
        report["apply2"]["ok"].is_string(),
        "second apply failed: {}",
        report["apply2"]
    );
    assert!(
        report["thread_before_apply_socketpair"]["err"]
            .as_str()
            .is_some_and(|e| e.contains("permitted")),
        "{}",
        report["thread_before_apply_socketpair"]
    );
    assert_eq!(report["eight_threads_after_apply_denied_socketpair"], 8);
    assert!(
        err("socketpair").contains("permitted"),
        "{}",
        err("socketpair")
    );
    assert!(
        err("unix_connect").contains("permitted"),
        "{}",
        err("unix_connect")
    );
    assert!(err("udp_bind").contains("permitted"), "{}", err("udp_bind"));
    assert!(
        err("exec_true").contains("permitted"),
        "{}",
        err("exec_true")
    );
    assert!(
        err("pidfd_open_self").contains("permitted"),
        "pidfd_open must be denied: {}",
        report["pidfd_open_self"]
    );
    assert!(
        err("proc_self_status").contains("denied"),
        "{}",
        err("proc_self_status")
    );
    assert_eq!(ok("read_fd0").as_deref(), Some("()"));
    assert!(ok("memfd").is_some());
    assert_eq!(report["rlimit_as_before"], report["rlimit_as_after"]);
    assert!(
        report["rlimit_as_after"]
            .as_str()
            .is_some_and(|s| s.contains("current: None")),
        "{}",
        report["rlimit_as_after"]
    );
    #[cfg(target_arch = "x86_64")]
    for key in [
        "raw_fork",
        "raw_vfork",
        "raw_clone_fork_flags",
        "raw_socket",
        "raw_socketpair",
        "raw_setsid",
        "raw_x32_socket",
        "raw_x32_execve",
        "raw_x32_ptrace",
        "raw_kcmp",
        "raw_process_vm_readv",
        "raw_unshare_userns",
    ] {
        assert_eq!(report[key], "errno 1", "{key}: {}", report[key]);
    }
    #[cfg(target_arch = "x86_64")]
    {
        assert_eq!(report["raw_clone3"], "errno 38", "{}", report["raw_clone3"]);
        assert_eq!(
            report["raw_execveat"], "errno 1",
            "{}",
            report["raw_execveat"]
        );
        assert!(
            report["mmap_fd0_5mib"]
                .as_str()
                .is_some_and(|s| s.starts_with("ok ")),
            "{}",
            report["mmap_fd0_5mib"]
        );
        for key in [
            "raw_setpgid",
            "raw_kill_parent",
            "raw_tgkill_parent",
            "raw_prlimit_parent",
            "raw_truncate",
            "raw_fchmodat",
            "raw_utimensat",
            "raw_x32_kill",
        ] {
            assert_eq!(report[key], "errno 1", "{key}: {}", report[key]);
        }
        for key in ["raw_kill_self", "raw_tgkill_self", "raw_prlimit_self"] {
            assert_eq!(report[key], "ok 0", "{key}: {}", report[key]);
        }
    }
}

#[test]
fn d4_f09_io_uring_setup_is_denied_inside_the_sandbox() {
    let output = probe_command("probes")
        .stdin(Stdio::null())
        .output()
        .expect("spawn probe");
    let text = String::from_utf8_lossy(&output.stdout).to_string();
    let report = text
        .lines()
        .find_map(|line| {
            line.find("REVIEW_PROBE {")
                .map(|at| &line[at + "REVIEW_PROBE ".len()..])
        })
        .expect("probe output");
    let report: serde_json::Value = serde_json::from_str(report).unwrap();
    eprintln!("d4: io_uring_setup → {}", report["raw_io_uring_setup"]);
    assert_eq!(
        report["raw_io_uring_setup"], "errno 1",
        "io_uring_setup must fail with EPERM inside the sandbox"
    );
}

#[test]
fn d3_landlock_proc_block_through_the_supervisor() {
    let dir = common::scratch("review-proc");
    let supervisor = Supervisor::new(common::config(&dir));
    let (_path, doc) = common::write_doc(&dir, "a.pdf", b"document bytes for fd 0");
    let mut launch = Launch::new(doc, common::args("sandbox-selftest"));
    launch.sandbox = true;
    let handle = supervisor.spawn(&common::service_id(), launch).unwrap();
    let delivered = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_secs(10),
        )
        .unwrap();
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply);
    };
    eprintln!("d3: {}", frame.result["selftest"]);
    supervisor.close(&handle).unwrap();
    assert!(common::wait_zero_threads(&supervisor));
}
