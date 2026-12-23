//! Review E: cgroup v2 helper — every failure is `E_UNSUPPORTED` with the syscall text; no
//! partial state on this box; `remove()` reachability.

use scode_proto::ErrorCode;
use scode_service::cgroup::CgroupV2;

fn scode_cgroups() -> Vec<String> {
    let mut found = Vec::new();
    let Ok(entries) = std::fs::read_dir("/sys/fs/cgroup/user.slice") else {
        return found;
    };
    for entry in entries.flatten() {
        if entry.file_name().to_string_lossy().starts_with("scode-") {
            found.push(entry.path().to_string_lossy().into_owned());
        }
    }
    found
}

#[test]
fn e1_try_new_failure_is_e_unsupported_with_syscall_text_and_leaves_no_scode_cgroup() {
    let before = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    let parent_subtree = std::fs::read_to_string(
        std::path::Path::new("/sys/fs/cgroup")
            .join(
                before
                    .lines()
                    .find_map(|l| l.strip_prefix("0::"))
                    .unwrap()
                    .trim_start_matches('/'),
            )
            .join("cgroup.subtree_control"),
    );
    let first = CgroupV2::try_new("review", 64 * 1024 * 1024);
    let second = CgroupV2::try_new("review", 64 * 1024 * 1024);
    for result in [&first, &second] {
        let error = result
            .as_ref()
            .err()
            .expect("a cgroup was created on this box");
        assert_eq!(error.code, ErrorCode::Unsupported, "{error:?}");
        eprintln!(
            "e1: {error} | detail: {}",
            error.detail.clone().unwrap_or_default()
        );
        assert!(!error.message.is_empty());
    }
    let after = std::fs::read_to_string("/proc/self/cgroup").unwrap();
    assert_eq!(before, after);
    let parent_subtree_after = std::fs::read_to_string(
        std::path::Path::new("/sys/fs/cgroup")
            .join(
                after
                    .lines()
                    .find_map(|l| l.strip_prefix("0::"))
                    .unwrap()
                    .trim_start_matches('/'),
            )
            .join("cgroup.subtree_control"),
    );
    assert_eq!(
        parent_subtree.ok(),
        parent_subtree_after.ok(),
        "parent subtree_control changed by a failed try_new"
    );
    eprintln!(
        "e1: scode-* cgroups visible under /sys/fs/cgroup/user.slice after failures: {:?}",
        scode_cgroups()
    );
    assert!(
        scode_cgroups().is_empty(),
        "partial cgroup state left behind"
    );
}

#[test]
fn e2_remove_is_only_reachable_after_a_successful_try_new() {
    let error = CgroupV2::try_new("review", 64 * 1024 * 1024)
        .err()
        .expect("created");
    eprintln!("e2: try_new → {error}");
    let callers = grep_remove_callers();
    eprintln!("e2: `.remove()` call sites in crates/scode-service/src: {callers:?}");
    assert!(
        callers
            .iter()
            .all(|site| site.contains("bin/mock.rs") || site.contains("cgroup.rs"))
    );
}

fn grep_remove_callers() -> Vec<String> {
    let output = std::process::Command::new("grep")
        .args([
            "-rn",
            ".remove()",
            concat!(env!("CARGO_MANIFEST_DIR"), "/src"),
        ])
        .output()
        .expect("grep");
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter(|line| line.contains("cgroup"))
        .map(str::to_owned)
        .collect()
}
