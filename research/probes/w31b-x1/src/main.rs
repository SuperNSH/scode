
use scode_index::{FileIndex, StoragePaths};
use std::time::{Duration, Instant};

fn cpu_ticks() -> u64 {
    let stat = std::fs::read_to_string("/proc/self/stat").expect("stat");
    let after = stat.rsplit(')').next().expect("stat fields");
    let fields: Vec<&str> = after.split_whitespace().collect();
    let utime: u64 = fields[11].parse().expect("utime");
    let stime: u64 = fields[12].parse().expect("stime");
    utime + stime
}

fn voluntary_sum() -> u64 {
    let mut total = 0u64;
    if let Ok(rd) = std::fs::read_dir("/proc/self/task") {
        for entry in rd.flatten() {
            if let Ok(status) = std::fs::read_to_string(entry.path().join("status")) {
                for line in status.lines() {
                    if let Some(rest) = line.strip_prefix("voluntary_ctxt_switches:") {
                        total += rest.trim().parse::<u64>().unwrap_or(0);
                    }
                }
            }
        }
    }
    total
}

fn main() {
    let mode = std::env::args().nth(1).unwrap_or_else(|| "default".to_string());
    let fixture = std::env::var("W31B_FIXTURE")
        .unwrap_or_else(|_| format!("{}/cache/w6-bench-fixtures/index-100000-tree", std::env::var("HOME").unwrap_or_default()));
    let root = std::path::PathBuf::from(fixture);
    if mode == "halved" {
        fff_search::set_full_parallel_indexing(false);
    }
    let storage = StoragePaths::new(
        std::path::PathBuf::from(format!("{}/cache/w31b-x1-storage-{mode}", std::env::var("HOME").unwrap_or_default())),
    );
    let _ = std::fs::remove_dir_all(storage.root());
    let started = Instant::now();
    let (index, engine) = scode_index::open_best(&root, &storage).expect("open_best");
    let open_elapsed = started.elapsed();
    let stats0 = index.wait_ready(Duration::from_secs(120)).expect("wait_ready");
    let ready_elapsed = started.elapsed();
    let _handle = index.watch().expect("watch");
    println!("mode={mode} engine={engine:?} open_ms={} ready_ms={} files={} complete={}", open_elapsed.as_millis(), ready_elapsed.as_millis(), stats0.files, stats0.complete);
    let clk = 100u64;
    let mut last_cpu = cpu_ticks();
    let mut last_vol = voluntary_sum();
    let mut last = Instant::now();
    for sec in 1..=30 {
        std::thread::sleep(Duration::from_secs(1));
        let cpu = cpu_ticks();
        let vol = voluntary_sum();
        let wall = last.elapsed().as_secs_f64();
        let cpu_pct = (cpu - last_cpu) as f64 / (clk as f64 * wall) * 100.0;
        println!("t={sec}s cpu_pct={cpu_pct:.1} voluntary_delta={}", vol - last_vol);
        last_cpu = cpu;
        last_vol = vol;
        last = Instant::now();
    }
    drop(_handle);
    drop(index);
}
