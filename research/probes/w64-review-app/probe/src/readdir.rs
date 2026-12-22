use super::*;
use scode_proto::ScodeResult;
use scode_workspace::{BoundedDirListing, DirEntry, FileBytes, FileSystem, LocalFs, Metadata, WriteOptions, WriteReport};

/// A foreign `FileSystem` that does not override `read_dir_bounded`, so the
/// trait default (materialise via `read_dir`, then truncate) applies.
struct ForeignFs(LocalFs);

impl FileSystem for ForeignFs {
    fn read(&self, path: &Path, max: usize) -> ScodeResult<FileBytes> {
        self.0.read(path, max)
    }
    fn write_atomic(&self, path: &Path, bytes: &[u8], opts: WriteOptions) -> ScodeResult<WriteReport> {
        self.0.write_atomic(path, bytes, opts)
    }
    fn metadata(&self, path: &Path) -> ScodeResult<Metadata> {
        self.0.metadata(path)
    }
    fn read_dir(&self, path: &Path) -> ScodeResult<Vec<DirEntry>> {
        self.0.read_dir(path)
    }
    fn create_dir_all(&self, path: &Path) -> ScodeResult<()> {
        self.0.create_dir_all(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> ScodeResult<()> {
        self.0.rename(from, to)
    }
    fn remove(&self, path: &Path, trash: bool) -> ScodeResult<()> {
        self.0.remove(path, trash)
    }
}

fn names(listing: &BoundedDirListing) -> Vec<String> {
    let mut v: Vec<String> = listing
        .entries
        .iter()
        .map(|e| e.file_name.to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

fn summary(listing: &BoundedDirListing) -> String {
    format!("({}, truncated={})", listing.entries.len(), listing.truncated)
}

pub fn run_all(failures: &mut Vec<String>) {
    let fx = fixture("w55-readdir");
    let dir = fx.base.join("d");
    std::fs::create_dir_all(&dir).unwrap();
    let fs = LocalFs::new();
    let empty0 = fs.read_dir_bounded(&dir, 0).unwrap();
    let empty5 = fs.read_dir_bounded(&dir, 5).unwrap();
    check(
        failures,
        "attack-w54-07-read-dir-bounded-empty-directory",
        (empty0.entries.len(), empty0.truncated) == (0, false) && (empty5.entries.len(), empty5.truncated) == (0, false),
        format!("max0={} max5={}", summary(&empty0), summary(&empty5)),
    );
    for i in 0..5 {
        std::fs::write(dir.join(format!("f{i}.txt")), "x").unwrap();
    }
    std::fs::create_dir_all(dir.join("subdir")).unwrap();
    std::os::unix::fs::symlink(dir.join("f0.txt"), dir.join("link")).unwrap();
    let n = 7;
    let exact = fs.read_dir_bounded(&dir, n).unwrap();
    let cut = fs.read_dir_bounded(&dir, 4).unwrap();
    let zero = fs.read_dir_bounded(&dir, 0).unwrap();
    let over = fs.read_dir_bounded(&dir, 1000).unwrap();
    let full = fs.read_dir(&dir).unwrap();
    let full_names: Vec<String> = full.iter().map(|e| e.file_name.to_string_lossy().into_owned()).collect();
    check(
        failures,
        "attack-w54-07-read-dir-bounded-bound-is-exact-n-pairs-n-plus-one-truncates",
        (exact.entries.len(), exact.truncated) == (n, false)
            && (cut.entries.len(), cut.truncated) == (4, true)
            && (zero.entries.len(), zero.truncated) == (0, true)
            && (over.entries.len(), over.truncated) == (n, false)
            && names(&exact) == full_names
            && names(&over) == full_names,
        format!("exact={} cut={} zero={} over={} full={}", summary(&exact), summary(&cut), summary(&zero), summary(&over), full_names.len()),
    );
    let cut_names = names(&cut);
    check(
        failures,
        "control-w54-07-read-dir-bounded-entries-are-a-distinct-prefix-of-the-directory-in-directory-order",
        cut_names.iter().all(|c| full_names.contains(c)) && cut_names.windows(2).all(|w| w[0] != w[1]) && cut.entries.first().map(|e| e.path == dir.join(&e.file_name)).unwrap_or(false),
        format!("cut_names={cut_names:?} first_path={:?}", cut.entries.first().map(|e| e.path.display().to_string())),
    );
    let link = exact.entries.iter().find(|e| e.file_name == "link").map(|e| (e.is_symlink, e.is_file, e.is_dir));
    let sub = exact.entries.iter().find(|e| e.file_name == "subdir").map(|e| (e.is_symlink, e.is_file, e.is_dir));
    let file = exact.entries.iter().find(|e| e.file_name == "f1.txt").map(|e| (e.is_symlink, e.is_file, e.is_dir));
    check(
        failures,
        "control-w54-07-read-dir-bounded-entry-kinds-symlink-directory-file",
        link == Some((true, false, false)) && sub == Some((false, false, true)) && file == Some((false, true, false)),
        format!("link={link:?} subdir={sub:?} file={file:?}"),
    );
    let missing = fs.read_dir_bounded(&dir.join("nope"), 3).map_err(|e| e.code);
    check(
        failures,
        "control-w54-07-read-dir-bounded-missing-directory-is-not-found",
        missing == Err(ErrorCode::NotFound),
        format!("missing={missing:?}"),
    );
    let foreign = ForeignFs(LocalFs::new());
    let f_exact = foreign.read_dir_bounded(&dir, n).unwrap();
    let f_cut = foreign.read_dir_bounded(&dir, 4).unwrap();
    let f_cut_sorted = f_cut.entries.windows(2).all(|w| w[0].path <= w[1].path);
    check(
        failures,
        "control-w54-07-default-read-dir-bounded-for-foreign-filesystems-agrees-with-the-bound",
        (f_exact.entries.len(), f_exact.truncated) == (n, false) && (f_cut.entries.len(), f_cut.truncated) == (4, true) && f_cut_sorted && names(&f_cut) == full_names[..4],
        format!("exact={} cut={} cut_sorted={f_cut_sorted} cut_names={:?}", summary(&f_exact), summary(&f_cut), names(&f_cut)),
    );
    for e in full {
        if e.file_name != "f0.txt" {
            let _ = std::fs::remove_file(e.path);
        }
    }
    let seed = dir.join("f0.txt");
    let total = 100_021usize;
    let started = Instant::now();
    for i in 0..total {
        let name = format!("e{i:06}.txt");
        if i % 2 == 0 {
            std::fs::hard_link(&seed, dir.join(name)).unwrap();
        } else {
            std::fs::write(dir.join(name), "x").unwrap();
        }
    }
    let created = started.elapsed();
    let mut bounded_times = Vec::new();
    let mut bounded_shape = None;
    for _ in 0..5 {
        let t = Instant::now();
        let l = fs.read_dir_bounded(&dir, 1000).unwrap();
        bounded_times.push(t.elapsed());
        bounded_shape = Some((l.entries.len(), l.truncated));
    }
    let t = Instant::now();
    let whole = fs.read_dir(&dir).unwrap();
    let whole_time = t.elapsed();
    let mut bounded20 = Duration::ZERO;
    for _ in 0..20 {
        let t = Instant::now();
        let _ = fs.read_dir_bounded(&dir, 1000).unwrap();
        bounded20 += t.elapsed();
    }
    let max_bounded = bounded_times.iter().max().copied().unwrap();
    check(
        failures,
        "attack-w54-07-read-dir-bounded-100k-directory-stops-at-the-bound-within-the-10ms-budget",
        bounded_shape == Some((1000, true)) && max_bounded <= Duration::from_millis(10) && bounded20 <= Duration::from_millis(200) && whole.len() == total + 2,
        format!("created_in={created:?} bounded(1000)_x5={bounded_times:?} max={max_bounded:?} budget=10ms twenty_summed={bounded20:?} read_dir_whole_len={} whole_time={whole_time:?}", whole.len()),
    );
    let bounded_all = fs.read_dir_bounded(&dir, 200_000).unwrap();
    let sorted = bounded_all.entries.windows(2).all(|w| w[0].path <= w[1].path);
    info(
        "w54-07-read-dir-bounded-ordering",
        format!(
            "unsorted_output={} (directory order, not sorted by path) bounded_mean={:?}",
            !sorted,
            bounded_times.iter().sum::<Duration>() / 5
        ),
    );
}
