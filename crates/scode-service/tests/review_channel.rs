//! Review B: `SCM_RIGHTS` receive paths — truncated control buffer, fds closed on drop,
//! non-memfd fds, the per-frame fd count cap, zero-length fd messages, close-on-exec of
//! received fds. Every test holds the file's serial lock: the fd-count probes need the
//! process's fd table to be quiet.

use std::io::Write;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};
use scode_service::ipc::{Channel, Limits, MAX_FDS_PER_FRAME};

static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

fn serial() -> std::sync::MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(|guard| guard.into_inner())
}

fn open_fds() -> usize {
    std::fs::read_dir("/proc/self/fd")
        .map(|entries| entries.count())
        .unwrap_or(0)
}

fn memfd(n: usize) -> Vec<OwnedFd> {
    (0..n)
        .map(|i| {
            let fd = memfd::MemfdOptions::new()
                .allow_sealing(true)
                .create(format!("review-{i}"))
                .unwrap();
            fd.into_file().into()
        })
        .collect()
}

fn send_with_fds(stream: &UnixStream, bytes: &[u8], fds: &[BorrowedFd<'_>]) -> usize {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_FRAME))];
    let mut control = SendAncillaryBuffer::new(&mut space);
    assert!(control.push(SendAncillaryMessage::ScmRights(fds)));
    rustix::net::sendmsg(
        stream.as_fd(),
        &[std::io::IoSlice::new(bytes)],
        &mut control,
        SendFlags::empty(),
    )
    .unwrap()
}

fn send_raw_fds(sender: &Channel, bytes: &[u8], fds: &[OwnedFd]) -> usize {
    let borrowed: Vec<BorrowedFd<'_>> = fds.iter().map(OwnedFd::as_fd).collect();
    send_with_fds(sender.stream(), bytes, &borrowed)
}

fn prefix(header_len: u32, payload_len: u32) -> [u8; 8] {
    let mut prefix = [0u8; 8];
    prefix[..4].copy_from_slice(&header_len.to_le_bytes());
    prefix[4..].copy_from_slice(&payload_len.to_le_bytes());
    prefix
}

const HEADER: &[u8] = br#"{"id":1,"gen":0,"ok":true,"result":{}}"#;

#[test]
fn b1_f04_fds_accumulated_over_a_split_prefix_beyond_the_cap_are_a_parse_fault() {
    let _serial = serial();
    let baseline = open_fds();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let fds = memfd(8);
    let prefix = prefix(HEADER.len() as u32, 0);
    let writer = std::thread::spawn(move || {
        for chunk in prefix.chunks(2) {
            send_raw_fds(&host, chunk, &fds);
        }
        host.stream().write_all(HEADER).unwrap();
        let _ = host.shutdown_write();
    });
    let result = service.recv();
    writer.join().unwrap();
    eprintln!("b1: split prefix × 8 fds per chunk → {result:?}");
    let Err(error) = &result else {
        panic!("a frame carrying 4× the fd cap was delivered: {result:?}");
    };
    assert_eq!(error.code, scode_proto::ErrorCode::Parse, "{error:?}");
    assert!(error.message.contains("fds"), "{error:?}");
    drop(service);
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        (open_fds() as isize - baseline as isize).abs() <= 1,
        "fd leak: baseline {baseline}, now {}",
        open_fds()
    );
}

#[test]
fn b2b_sixteen_fds_in_one_message_extras_closed_by_kernel() {
    let _serial = serial();
    let baseline = open_fds();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let fds = memfd(16);
    let prefix = prefix(HEADER.len() as u32, 0);
    let writer = std::thread::spawn(move || {
        let borrowed: Vec<BorrowedFd<'_>> = fds.iter().map(OwnedFd::as_fd).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(16))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(&borrowed)));
        rustix::net::sendmsg(
            host.stream().as_fd(),
            &[std::io::IoSlice::new(&prefix)],
            &mut control,
            SendFlags::empty(),
        )
        .unwrap();
        host.stream().write_all(HEADER).unwrap();
        let _ = host.shutdown_write();
    });
    let received = service.recv().unwrap().expect("frame");
    writer.join().unwrap();
    eprintln!(
        "b2b: fds delivered of 16 sent in one message: {} (control buffer sized for {MAX_FDS_PER_FRAME})",
        received.fds.len()
    );
    assert!(
        received.fds.len() >= MAX_FDS_PER_FRAME && received.fds.len() < 16,
        "unexpected delivered count {}",
        received.fds.len()
    );
    drop(received);
    drop(service);
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        (open_fds() as isize - baseline as isize).abs() <= 1,
        "fd leak: baseline {baseline}, now {}",
        open_fds()
    );
}

#[test]
fn b2_f04_max_fds_per_frame_is_not_the_receive_cap() {
    let _serial = serial();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let fds = memfd(16);
    let prefix = prefix(HEADER.len() as u32, 0);
    let writer = std::thread::spawn(move || {
        let borrowed: Vec<BorrowedFd<'_>> = fds.iter().map(OwnedFd::as_fd).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(16))];
        let mut control = SendAncillaryBuffer::new(&mut space);
        assert!(control.push(SendAncillaryMessage::ScmRights(&borrowed)));
        rustix::net::sendmsg(
            host.stream().as_fd(),
            &[std::io::IoSlice::new(&prefix)],
            &mut control,
            SendFlags::empty(),
        )
        .unwrap();
        host.stream().write_all(HEADER).unwrap();
        let _ = host.shutdown_write();
    });
    let received = service.recv().unwrap().expect("frame");
    writer.join().unwrap();
    eprintln!(
        "b2: fds delivered of 16 sent in one message: {} (control buffer sized for {MAX_FDS_PER_FRAME})",
        received.fds.len()
    );
    assert_eq!(
        received.fds.len(),
        MAX_FDS_PER_FRAME,
        "MAX_FDS_PER_FRAME is not the receive cap"
    );
}

#[test]
fn b3_zero_length_fd_message_is_harmless_and_fds_attach_to_the_next_frame() {
    let _serial = serial();
    let baseline = open_fds();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let fds = memfd(1);
    let prefix = prefix(HEADER.len() as u32, 0);
    let writer = std::thread::spawn(move || {
        send_raw_fds(&host, &[], &fds);
        std::thread::sleep(std::time::Duration::from_millis(100));
        host.stream().write_all(&prefix).unwrap();
        host.stream().write_all(HEADER).unwrap();
        let _ = host.shutdown_write();
    });
    let received = service.recv().unwrap().expect("frame");
    writer.join().unwrap();
    eprintln!(
        "b3: zero-length SCM_RIGHTS message then a frame → frame delivered with {} fd(s)",
        received.fds.len()
    );
    drop(received);
    drop(service);
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        (open_fds() as isize - baseline as isize).abs() <= 1,
        "fd leak: baseline {baseline}, now {}",
        open_fds()
    );
}

#[test]
fn b4_non_memfd_fds_are_delivered_and_closed_on_drop() {
    let _serial = serial();
    let baseline = open_fds();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let file = std::fs::File::create(std::env::temp_dir().join("review-not-a-memfd")).unwrap();
    let (sock_a, _sock_b) = UnixStream::pair().unwrap();
    let header = br#"{"id":1,"gen":0,"ok":true,"result":{},"pixels":{"shm":{"slot":1,"len":16}}}"#;
    let prefix = prefix(header.len() as u32, 0);
    let moved: Vec<OwnedFd> = vec![OwnedFd::from(file), OwnedFd::from(sock_a)];
    let writer = std::thread::spawn(move || {
        send_raw_fds(&host, &prefix, &moved);
        host.stream().write_all(header).unwrap();
        let _ = host.shutdown_write();
    });
    let received = service.recv().unwrap().expect("frame");
    writer.join().unwrap();
    assert_eq!(received.fds.len(), 2);
    let target =
        std::fs::read_link(format!("/proc/self/fd/{}", received.fds[0].as_raw_fd())).unwrap();
    eprintln!("b4: delivered fd 0 is {target:?} (a regular file passed off as the shm slot)");
    assert!(target.to_string_lossy().contains("review-not-a-memfd"));
    drop(received);
    drop(service);
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        (open_fds() as isize - baseline as isize).abs() <= 1,
        "fd leak: baseline {baseline}, now {}",
        open_fds()
    );
}

#[test]
fn b5_fds_attached_to_body_bytes_are_not_leaked() {
    let _serial = serial();
    let baseline = open_fds();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let fds = memfd(8);
    let prefix = prefix(HEADER.len() as u32, 0);
    let writer = std::thread::spawn(move || {
        host.stream().write_all(&prefix).unwrap();
        send_raw_fds(&host, HEADER, &fds);
        let _ = host.shutdown_write();
    });
    let received = service.recv().unwrap().expect("frame");
    writer.join().unwrap();
    assert!(received.fds.is_empty());
    drop(received);
    drop(service);
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        (open_fds() as isize - baseline as isize).abs() <= 1,
        "fd leak: baseline {baseline}, now {}",
        open_fds()
    );
}

#[test]
fn b6_truncated_frame_after_fds_is_parse_and_fds_closed() {
    let _serial = serial();
    let baseline = open_fds();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let fds = memfd(4);
    let prefix = prefix(10, 0);
    let writer = std::thread::spawn(move || {
        send_raw_fds(&host, &prefix, &fds);
        host.stream().write_all(b"{\"id\"").unwrap();
        let _ = host.shutdown_write();
    });
    let result = service.recv();
    writer.join().unwrap();
    assert!(
        matches!(result, Err(ref e) if e.message == "eof inside frame"),
        "{result:?}"
    );
    drop(service);
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert!(
        (open_fds() as isize - baseline as isize).abs() <= 1,
        "fd leak: baseline {baseline}, now {}",
        open_fds()
    );
}

#[test]
fn b7_eof_inside_frame_is_parse_even_with_fds_in_flight() {
    let _serial = serial();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let fds = memfd(1);
    let writer = std::thread::spawn(move || {
        send_raw_fds(&host, &[1, 0, 0], &fds);
        let _ = host.shutdown_write();
    });
    let result = service.recv();
    writer.join().unwrap();
    assert!(
        matches!(result, Err(ref e) if e.code == scode_proto::ErrorCode::Parse),
        "{result:?}"
    );
}

#[test]
fn b8_split_prefix_without_fds_reassembles() {
    let _serial = serial();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let prefix = prefix(HEADER.len() as u32, 0);
    let writer = std::thread::spawn(move || {
        for byte in prefix {
            host.stream().write_all(&[byte]).unwrap();
        }
        host.stream().write_all(HEADER).unwrap();
        let _ = host.shutdown_write();
    });
    let received = service.recv().unwrap().expect("frame");
    writer.join().unwrap();
    assert!(received.fds.is_empty());
    assert_eq!(received.frame.header["id"], 1);
    assert!(matches!(service.recv(), Ok(None)));
}

#[test]
fn b9_received_fds_are_close_on_exec_and_do_not_leak_into_children() {
    let _serial = serial();
    let (host, mut service) = Channel::pair(Limits::default()).unwrap();
    let fds = memfd(1);
    let prefix = prefix(HEADER.len() as u32, 0);
    let writer = std::thread::spawn(move || {
        send_raw_fds(&host, &prefix, &fds);
        host.stream().write_all(HEADER).unwrap();
        let _ = host.shutdown_write();
    });
    let received = service.recv().unwrap().expect("frame");
    writer.join().unwrap();
    assert_eq!(received.fds.len(), 1);
    let listing = std::process::Command::new("/bin/ls")
        .args(["-l", "/proc/self/fd"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .stdin(std::process::Stdio::null())
        .output()
        .expect("ls");
    let listing = String::from_utf8_lossy(&listing.stdout);
    eprintln!("b9: child sees {}\n{listing}", listing.lines().count());
    assert!(
        !listing.contains("memfd:"),
        "the received memfd leaked through exec:\n{listing}"
    );
    drop(received);
    drop(service);
}
