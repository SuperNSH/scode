//! Cancellation property tests (`SearchCancel.tla` actions:
//! `cancel_props`, `stale_results_dropped`) and Esc-latency tests.

use scode_search::{CancelToken, CollectSink, FileMatch, MatchSink, TextQuery, search_text};
use std::path::Path;
use std::time::{Duration, Instant};

fn literal_needle() -> TextQuery {
    TextQuery {
        pattern: "needle".to_string(),
        case: scode_search::Case::Sensitive,
        ..TextQuery::default()
    }
}

/// Sink that cancels the token once it has seen `at` matches and
/// counts any emissions arriving after cancellation.
struct CancelSink {
    token: CancelToken,
    at: usize,
    seen: usize,
    after_cancel: usize,
    cancel_instant: Option<Instant>,
}

impl MatchSink for CancelSink {
    fn on_file(&mut self, _p: &Path) -> bool {
        true
    }
    fn on_match(&mut self, _m: &FileMatch) -> bool {
        if self.token.is_cancelled() {
            self.after_cancel += 1;
        }
        self.seen += 1;
        if self.seen == self.at {
            self.token.cancel();
            self.cancel_instant = Some(Instant::now());
        }
        true
    }
    fn on_file_done(&mut self, _p: &Path, _m: &[FileMatch]) {}
}

fn corpus(files: usize, lines_per_file: usize) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("tempdir");
    for f in 0..files {
        let mut content = String::new();
        for i in 0..lines_per_file {
            content.push_str(&format!("needle {f} {i}\n"));
        }
        std::fs::write(dir.path().join(format!("f{f}.txt")), content).expect("write");
    }
    dir
}

#[test]
fn cancel_at_1k_no_emission_after_and_fast_join() {
    let dir = corpus(20, 200); // 4000 matches
    let token = CancelToken::new();
    let mut sink = CancelSink {
        token: token.clone(),
        at: 1000,
        seen: 0,
        after_cancel: 0,
        cancel_instant: None,
    };
    let report =
        search_text(None, dir.path(), &literal_needle(), &mut sink, &token, 4).expect("search");
    assert!(report.cancelled, "report cancelled");
    assert_eq!(sink.seen, 1000);
    assert_eq!(sink.after_cancel, 0, "no emission after cancel ack");
    let latency = sink.cancel_instant.expect("cancelled").elapsed();
    assert!(
        latency <= Duration::from_millis(200),
        "workers joined within 200 ms of cancel, took {latency:?}"
    );
    eprintln!("CANCEL_LATENCY_1K {:?}", latency.as_secs_f64() * 1e3);
    assert!(token.is_acknowledged());
}

#[test]
fn stale_results_dropped() {
    // Unit-level: a result tagged with generation N-1 is stale
    // after Cancel bumps to N.
    let token = CancelToken::new();
    let generation0 = token.generation();
    assert!(token.is_current(generation0));
    token.cancel();
    assert!(!token.is_current(generation0), "stale generation dropped");
    assert!(
        !token.is_current(token.generation()),
        "cancelled token matches nothing"
    );

    // Search-level: cancel from another thread mid-run; the sink
    // must never observe a match after the cancel instant.
    let dir = corpus(30, 300);
    let token = CancelToken::new();
    let token2 = token.clone();
    let root = dir.path().to_path_buf();
    let handle = std::thread::spawn(move || {
        let mut sink = CancelSink {
            token: token2.clone(),
            at: usize::MAX, // never self-cancels; external cancel below
            seen: 0,
            after_cancel: 0,
            cancel_instant: None,
        };
        let report =
            search_text(None, &root, &literal_needle(), &mut sink, &token2, 4).expect("search");
        (report, sink.seen, sink.after_cancel)
    });
    std::thread::sleep(Duration::from_millis(5));
    token.cancel();
    let (report, seen, after_cancel) = handle.join().expect("thread panicked");
    assert_eq!(
        after_cancel, 0,
        "no emission observed after external cancel"
    );
    assert!(seen <= 9000);
    assert_eq!(report.matches, seen);
}

#[test]
fn esc_cancel_100mb_single_line_latency() {
    // A 100 MB single-line file: skipped by the > 5 MiB policy
    // before scanning, so teardown latency is what is measured
    // here. Mid-scan cancel latency on a scannable single-line
    // file is covered by cancel_at_1k_* above and the sub-5MiB
    // single-line case in search_one_file tests.
    let dir = tempfile::tempdir().expect("tempdir");
    let big = dir.path().join("big.txt");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&big).expect("create");
        f.write_all(b"needle").expect("write head");
        let chunk = vec![b'a'; 1024 * 1024];
        for _ in 0..100 {
            f.write_all(&chunk).expect("write chunk");
        }
    }
    let token = CancelToken::new();
    let root = dir.path().to_path_buf();
    let token2 = token.clone();
    let handle = std::thread::spawn(move || {
        let mut sink = CollectSink::new();
        search_text(None, &root, &literal_needle(), &mut sink, &token2, 4).expect("search")
    });
    std::thread::sleep(Duration::from_millis(10));
    let cancelled_at = Instant::now();
    token.cancel();
    let report = handle.join().expect("thread panicked");
    let latency = cancelled_at.elapsed();
    eprintln!(
        "CANCEL_100MB_LATENCY_MS {:.3} cancelled={}",
        latency.as_secs_f64() * 1e3,
        report.cancelled
    );
    assert!(
        latency <= Duration::from_millis(200),
        "no worker alive after 200 ms, took {latency:?}"
    );
    assert_eq!(report.matches, 0, "100 MB file skipped by size policy");
}

proptest::proptest! {
    /// Random cancel points against the real pool with a mock
    /// sink: after cancel + ack, zero further emissions, and the
    /// emitted count is exactly the cancel point (or the corpus
    /// total when the cancel point is never reached).
    #[test]
    fn cancel_props(cancel_after in 0u8..40, workers_sel in 0u8..4) {
        let dir = corpus(3, 30); // 90 matches total
        let total = 90usize;
        let workers = [1usize, 2, 4, 8][workers_sel as usize % 4];
        let token = CancelToken::new();
        let at = if cancel_after == 0 { total + 1 } else { cancel_after as usize };
        let mut sink = CancelSink {
            token: token.clone(),
            at,
            seen: 0,
            after_cancel: 0,
            cancel_instant: None,
        };
        let report = search_text(None, dir.path(), &literal_needle(), &mut sink, &token, workers)
            .expect("search");
        proptest::prop_assert_eq!(sink.after_cancel, 0, "emission after cancel: seen={} report={:?}", sink.seen, report);
        if at <= total {
            proptest::prop_assert!(report.cancelled);
            proptest::prop_assert_eq!(sink.seen, at);
            proptest::prop_assert_eq!(report.matches, at);
        } else {
            proptest::prop_assert!(!report.cancelled);
            proptest::prop_assert_eq!(report.matches, total);
        }
        // Queue bound mirror: dispatched files never exceed the
        // corpus size (the pool's in-flight window is internal;
        // the observable bound is that no file is searched twice).
        proptest::prop_assert!(report.files <= 3);
    }
}

#[test]
fn l1_concurrent_cancel_all_return_generation_one() {
    use std::sync::{Arc, Barrier};
    for _round in 0..400 {
        let token = CancelToken::new();
        let barrier = Arc::new(Barrier::new(16));
        let mut handles = Vec::new();
        for _ in 0..16 {
            let token = token.clone();
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                token.cancel()
            }));
        }
        for handle in handles {
            assert_eq!(
                handle.join().expect("thread panicked"),
                1,
                "every concurrent cancel() must return the bumped generation 1"
            );
        }
    }
}
