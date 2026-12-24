//! M10 (audit v3, owner decision "Option 1"): the host keeps the invariant that every
//! descriptor it opens is close-on-exec, so a service spawned through the supervisor sees
//! exactly fd 0 (its document), fd 1 (the socket) and fd 2 (`/dev/null`). Nothing the host
//! holds while spawning — files, sockets, pipes, memfds, a descriptor another service handed
//! over, a second live service's socket and wake pipe — survives `exec` into it. The last
//! test marks the boundary of the claim: a descriptor the host itself keeps without
//! `CLOEXEC` is inherited, which is why the invariant is the host's to keep (no `pre_exec`,
//! no `unsafe`).

mod common;

use std::net::TcpListener;
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::time::Duration;

use common::*;
use rustix::fs::{Mode, OFlags};
use rustix::pipe::PipeFlags;
use scode_service::ipc::{Channel, Frame, Limits, Op, Reply};
use scode_service::supervisor::{MemoryLimitStatus, ServiceState, Supervisor, SupervisorConfig};

type FdTable = serde_json::Map<String, serde_json::Value>;

/// The control keeps a descriptor without `CLOEXEC` in this process; every spawn of the
/// other tests would inherit it, so they never overlap.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|guard| guard.into_inner())
}

/// Spawns `fd-list` for `doc` and returns what the service saw in `/proc/self/fd`.
fn listing(supervisor: &Supervisor, doc: OwnedFd) -> FdTable {
    let handle = spawn(supervisor, doc, args("fd-list")).unwrap();
    let delivered = supervisor
        .request(
            &handle,
            Op::Status,
            serde_json::json!({}),
            Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(
        handle.state(),
        ServiceState::Active,
        "{:?}",
        supervisor.stats()
    );
    let Reply::Ok(frame) = &delivered.reply else {
        panic!("{:?}", delivered.reply)
    };
    let fds = frame.result["fds"]
        .as_object()
        .cloned()
        .unwrap_or_else(|| panic!("fd table missing: {}", frame.result));
    supervisor.close(&handle).unwrap();
    fds
}

fn assert_only_stdio(fds: &FdTable, doc: &str) {
    let mut sorted: Vec<(u32, &serde_json::Value)> = fds
        .iter()
        .filter_map(|(fd, target)| Some((fd.parse().ok()?, target)))
        .collect();
    sorted.sort_by_key(|(fd, _)| *fd);
    for (fd, target) in &sorted {
        eprintln!("m10: fd {fd} -> {target}");
    }
    assert_eq!(
        sorted.iter().map(|(fd, _)| *fd).collect::<Vec<_>>(),
        [0, 1, 2],
        "fds visible to the service: {sorted:?}"
    );
    assert_eq!(fds["0"], doc, "{sorted:?}");
    assert!(
        fds["1"].as_str().is_some_and(|t| t.starts_with("socket:[")),
        "{sorted:?}"
    );
    assert_eq!(fds["2"], "/dev/null", "{sorted:?}");
}

/// A memfd document (`MemfdOptions::new()` is close-on-exec).
fn memfd_doc() -> OwnedFd {
    memfd::MemfdOptions::new()
        .create("m10-doc")
        .expect("memfd")
        .into_file()
        .into()
}

/// A descriptor received over a channel (`SCM_RIGHTS`, close-on-exec since M10's first half).
fn received_fd() -> OwnedFd {
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let sent = memfd::MemfdOptions::new()
        .create("m10-received")
        .expect("memfd");
    let sent: OwnedFd = sent.into_file().into();
    host.send(
        &Frame::json(serde_json::json!({"id": 0, "ok": true, "result": {}})),
        &[sent.as_fd()],
    )
    .unwrap();
    drop(sent);
    let received = service.recv().unwrap().expect("frame");
    assert_eq!(received.fds.len(), 1);
    received.fds.into_iter().next().unwrap()
}

#[test]
fn m10_a_service_sees_only_its_document_the_socket_and_dev_null() {
    let _serial = serial();
    let dir = scratch("m10-fds");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, live_doc) = write_doc(&dir, "live.pdf", b"doc");
    let live = spawn(&supervisor, live_doc, args("echo")).unwrap();
    let file: OwnedFd = std::fs::File::open(dir.path().join("live.pdf"))
        .unwrap()
        .into();
    let (a, b) = UnixStream::pair().unwrap();
    let (pipe_r, pipe_w) = rustix::pipe::pipe_with(PipeFlags::CLOEXEC).unwrap();
    let memfd = memfd::MemfdOptions::new().create("m10-open").unwrap();
    let tcp: OwnedFd = TcpListener::bind("127.0.0.1:0").unwrap().into();
    let held: Vec<OwnedFd> = vec![
        file,
        a.into(),
        b.into(),
        pipe_r,
        pipe_w,
        memfd.into_file().into(),
        tcp,
        received_fd(),
    ];
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let doc_path = dir.path().join("a.pdf");
    let fds = listing(&supervisor, doc);
    drop(held);
    assert_only_stdio(&fds, doc_path.to_str().unwrap());
    let fds = listing(&supervisor, memfd_doc());
    assert_only_stdio(&fds, "/memfd:m10-doc (deleted)");
    assert_eq!(live.state(), ServiceState::Active);
    supervisor.close(&live).unwrap();
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m10_a_file_document_too_shows_nothing_else() {
    let _serial = serial();
    let dir = scratch("m10-file");
    let supervisor = Supervisor::new(config(&dir));
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let doc_path = dir.path().join("a.pdf");
    let fds = listing(&supervisor, doc);
    assert_only_stdio(&fds, doc_path.to_str().unwrap());
    assert!(wait_zero_threads(&supervisor));
}

#[test]
fn m10_the_systemd_run_wrapper_of_a_memory_limit_passes_no_descriptor_either() {
    let _serial = serial();
    let dir = scratch("m10-scope");
    let supervisor = Supervisor::new(SupervisorConfig {
        memory_limit: Some(64 * 1024 * 1024),
        ..config(&dir)
    });
    let status = supervisor.stats().memory_limit;
    eprintln!("m10: memory_limit status: {status:?}");
    let MemoryLimitStatus::Applied(_) = status else {
        eprintln!("m10: skipped, no user manager scope on this box: {status:?}");
        return;
    };
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let doc_path = dir.path().join("a.pdf");
    let fds = listing(&supervisor, doc);
    assert_only_stdio(&fds, doc_path.to_str().unwrap());
    assert!(wait_zero_threads(&supervisor));
}

/// The control: the probe does detect an inherited descriptor, and the only way one gets in
/// is the host keeping it without `CLOEXEC` (the limitation Option 1 accepts).
#[test]
fn m10_the_probe_sees_a_descriptor_the_host_keeps_without_cloexec() {
    let _serial = serial();
    let dir = scratch("m10-control");
    let supervisor = Supervisor::new(config(&dir));
    let (leak_path, _doc) = write_doc(&dir, "leak.txt", b"secret");
    let leak = rustix::fs::open(&leak_path, OFlags::RDONLY, Mode::empty()).unwrap();
    let (_path, doc) = write_doc(&dir, "a.pdf", b"doc");
    let fds = listing(&supervisor, doc);
    drop(leak);
    let doc_path = dir.path().join("a.pdf");
    let leaked: Vec<_> = fds
        .iter()
        .filter(|(_, target)| target.as_str().is_some_and(|t| t.ends_with("leak.txt")))
        .collect();
    assert!(
        !leaked.is_empty(),
        "the control leaked nothing, so the probe cannot detect an inherited descriptor: {fds:?}"
    );
    assert_eq!(fds["0"], doc_path.to_str().unwrap());
    assert!(wait_zero_threads(&supervisor));
}
