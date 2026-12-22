use super::*;
use std::ffi::CString;

const IN_Q_OVERFLOW: u32 = 0x4000;
const WATCH_MASK: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800;

struct RawInotify {
    fd: i32,
}

impl RawInotify {
    fn new() -> Self {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        assert!(fd >= 0);
        Self { fd }
    }
    fn add(&self, path: &Path) {
        let c = CString::new(path.to_str().unwrap()).unwrap();
        let w = unsafe { libc::inotify_add_watch(self.fd, c.as_ptr(), WATCH_MASK) };
        assert!(w >= 0, "add watch {}", path.display());
    }
    /// Drains everything queued and returns (events, overflow events).
    fn drain(&self) -> (usize, usize) {
        let mut buf = vec![0u8; 1 << 20];
        let (mut events, mut overflows) = (0usize, 0usize);
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
            if n < 0 {
                break;
            }
            let mut off = 0usize;
            while off + 16 <= n as usize {
                let ev = &buf[off..off + 16];
                let mask = u32::from_ne_bytes([ev[4], ev[5], ev[6], ev[7]]);
                let len = u32::from_ne_bytes([ev[12], ev[13], ev[14], ev[15]]) as usize;
                events += 1;
                if mask & IN_Q_OVERFLOW != 0 {
                    overflows += 1;
                }
                off += 16 + len;
            }
        }
        (events, overflows)
    }
}

impl Drop for RawInotify {
    fn drop(&mut self) {
        unsafe {
            libc::close(self.fd);
        }
    }
}

fn rescan_count(events: &[AppEvent], p: ProjectHandle) -> usize {
    events.iter().filter(|e| matches!(e, AppEvent::RescanNeeded { project, .. } if *project == p)).count()
}

fn burst(dir: &Path, files: usize, threads: usize) -> Duration {
    let per = files.div_ceil(threads);
    let start = Instant::now();
    let mut handles = Vec::new();
    for t in 0..threads {
        let dir = dir.to_path_buf();
        handles.push(std::thread::spawn(move || {
            for i in (t * per)..((t * per + per).min(files)) {
                use std::io::Write;
                let mut f = std::fs::OpenOptions::new().append(true).open(dir.join(format!("f{i:06}.txt"))).unwrap();
                f.write_all(b"y").unwrap();
            }
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    start.elapsed()
}

fn burst_after_install(failures: &mut Vec<String>) {
    let fx = fixture("overflow-burst");
    let dir = fx.root.join("burst");
    std::fs::create_dir_all(&dir).unwrap();
    let doc_path = write_text(&fx.root, "open.txt", "one\n");
    for i in 0..8000 {
        std::fs::write(dir.join(format!("f{i:06}.txt")), "x\n").unwrap();
    }
    let app = new_app(&fx.storage);
    let p = open_untrusted(&app, &fx.root);
    wait_index_complete(&app, p);
    let warm = settle(&app, 2);
    let warm_rescans = rescan_count(&warm, p);
    let doc = app.open_document(p, &doc_path).unwrap();
    let raw = RawInotify::new();
    raw.add(&dir);
    let mut report = Vec::new();
    let mut exercised = 0usize;
    let mut ok_exercised = true;
    let mut any_app_rescan = 0usize;
    for round in 0..3 {
        let took = burst(&dir, 8000, 12);
        std::thread::sleep(Duration::from_millis(400));
        let (raw_events, raw_overflows) = raw.drain();
        let ev1 = settle(&app, 6);
        let r1 = rescan_count(&ev1, p);
        let ev2 = settle(&app, 3);
        let r2 = rescan_count(&ev2, p);
        let batch_followed = ev1.iter().any(|e| matches!(e, AppEvent::FileChanged { .. } | AppEvent::Conflict { .. } | AppEvent::DocumentReloaded { .. }));
        report.push(format!("round{round}: burst={took:?} raw_events={raw_events} raw_overflows={raw_overflows} app_rescan={r1} later_rescan={r2}"));
        if r1 > 0 {
            exercised += 1;
            any_app_rescan += r1;
            ok_exercised &= r2 == 0;
        }
        if raw_overflows == 0 && r1 == 0 {
            break;
        }
    }
    info(
        "overflow-burst-rounds",
        format!("max_queued_events={} warm_rescans={warm_rescans} {}", std::fs::read_to_string("/proc/sys/fs/inotify/max_queued_events").unwrap_or_default().trim(), report.join(" | ")),
    );
    let doc_ok = app.document_text(doc).unwrap_or_default() == "one\n" && app.document(doc).map(|i| i.conflict == ConflictView::Clean).unwrap_or(false);
    if exercised == 0 {
        info("attack-w52-inotify-overflow-surfaces-rescan-needed-exactly-once", "NOT EXERCISED: no overflow reached the app watcher in 3 rounds".to_string());
    } else {
        check(
            failures,
            "attack-w52-inotify-overflow-surfaces-rescan-needed-exactly-once",
            ok_exercised && doc_ok,
            format!("rounds_with_rescan={exercised} total_rescan_events={any_app_rescan} no-repeat-without-new-burst={ok_exercised} doc_untouched={doc_ok}"),
        );
    }
}

fn install_time_overflow(failures: &mut Vec<String>) {
    let fx = fixture("overflow-install");
    for d in 0..200 {
        let dir = fx.root.join(format!("d{d:03}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            std::fs::write(dir.join(format!("f{f:03}.txt")), "content line\n").unwrap();
        }
    }
    let app = new_app(&fx.storage);
    let started = Instant::now();
    let p = open_untrusted(&app, &fx.root);
    let ev = poll_until(&app, Duration::from_secs(120), |e| matches!(e, AppEvent::IndexReady { complete: true, .. }));
    let until_complete = started.elapsed();
    let r_complete = rescan_count(&ev, p);
    let ev2 = settle(&app, 10);
    let r_later = rescan_count(&ev2, p);
    let ev3 = settle(&app, 3);
    let r_idle = rescan_count(&ev3, p);
    info(
        "overflow-install-20k",
        format!("index_complete_after={until_complete:?} rescan_before_complete={r_complete} rescan_after={r_later} rescan_idle={r_idle}"),
    );
    check(
        failures,
        "attack-w52-install-time-overflow-rescan-needed-not-repeated-while-idle",
        r_idle == 0,
        format!("rescan_before_complete={r_complete} rescan_after={r_later} rescan_idle={r_idle}"),
    );
}

fn workspace_watcher_ordering() {
    let fx = fixture("overflow-ws");
    let dir = fx.root.join("w");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..4000 {
        std::fs::write(dir.join(format!("f{i:06}.txt")), "x\n").unwrap();
    }
    let mut w = scode_workspace::Watcher::with_timeout(&dir, Duration::from_millis(50), &[]).expect("watcher");
    std::thread::sleep(Duration::from_millis(300));
    let _ = w.poll().unwrap();
    let took = burst(&dir, 4000, 12);
    std::thread::sleep(Duration::from_millis(400));
    let mut seq = Vec::new();
    for _ in 0..200 {
        match w.poll() {
            Ok(Some(scode_workspace::WatchEvent::Batch(events))) => seq.push(format!("Batch({})", events.len())),
            Ok(Some(scode_workspace::WatchEvent::RescanNeeded)) => seq.push("RescanNeeded".to_string()),
            Ok(None) => break,
            Err(e) => seq.push(format!("Err({e:?})")),
        }
    }
    let idle = w.poll().unwrap();
    info("overflow-workspace-watcher-sequence", format!("burst={took:?} seq={seq:?} idle_poll={idle:?}"));
}

pub fn run_all(failures: &mut Vec<String>) {
    workspace_watcher_ordering();
    burst_after_install(failures);
    install_time_overflow(failures);
}
