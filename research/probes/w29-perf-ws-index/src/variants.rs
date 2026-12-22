use ignore::{WalkBuilder, WalkState};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub const SKIP_DIR_NAMES: [&str; 6] = [".git", ".hg", ".svn", "node_modules", "target", ".nsh"];

pub fn is_skipped_dir(rel: &Path) -> bool {
    rel.components().any(|c| {
        c.as_os_str()
            .to_str()
            .is_some_and(|s| SKIP_DIR_NAMES.contains(&s))
    })
}

pub fn walker_configured(root: &Path, threads: usize, use_gitignore: bool) -> WalkBuilder {
    let mut builder = WalkBuilder::new(root);
    builder
        .follow_links(false)
        .threads(threads)
        .hidden(false)
        .require_git(false)
        .git_ignore(use_gitignore)
        .git_global(use_gitignore)
        .git_exclude(use_gitignore)
        .ignore(use_gitignore)
        .parents(use_gitignore);
    builder
}

pub struct BoxedEntry {
    pub rel: Box<Path>,
    pub is_dir: bool,
    pub bytes: u64,
}

pub struct BoxedCollect {
    pub entries: Vec<BoxedEntry>,
}

impl BoxedCollect {
    pub fn rel_paths(&self) -> Vec<PathBuf> {
        self.entries.iter().map(|e| e.rel.to_path_buf()).collect()
    }

    pub fn total_bytes(&self) -> u64 {
        self.entries.iter().fold(0u64, |a, e| a.saturating_add(e.bytes))
    }
}

struct BoxedCollector {
    root: PathBuf,
    shared: Arc<Mutex<Vec<BoxedEntry>>>,
    local: Vec<BoxedEntry>,
    with_metadata: bool,
}

impl BoxedCollector {
    fn flush(&mut self) {
        if self.local.is_empty() {
            return;
        }
        let taken = std::mem::take(&mut self.local);
        self.shared.lock().unwrap().extend(taken);
    }
}

impl Drop for BoxedCollector {
    fn drop(&mut self) {
        self.flush();
    }
}

impl ignore::ParallelVisitor for BoxedCollector {
    fn visit(&mut self, entry: Result<ignore::DirEntry, ignore::Error>) -> WalkState {
        let Ok(entry) = entry else {
            return WalkState::Continue;
        };
        let Ok(rel) = entry.path().strip_prefix(&self.root) else {
            return WalkState::Continue;
        };
        if rel.as_os_str().is_empty() {
            return WalkState::Continue;
        }
        let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
        if is_dir && is_skipped_dir(rel) {
            return WalkState::Skip;
        }
        let bytes = if is_dir || !self.with_metadata {
            0
        } else {
            entry.metadata().map(|m| m.len()).unwrap_or(0)
        };
        self.local.push(BoxedEntry {
            rel: rel.to_path_buf().into_boxed_path(),
            is_dir,
            bytes,
        });
        if self.local.len() >= 512 {
            self.flush();
        }
        WalkState::Continue
    }
}

struct BoxedBuilder {
    root: PathBuf,
    shared: Arc<Mutex<Vec<BoxedEntry>>>,
    with_metadata: bool,
}

impl<'s> ignore::ParallelVisitorBuilder<'s> for BoxedBuilder {
    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
        Box::new(BoxedCollector {
            root: self.root.clone(),
            shared: Arc::clone(&self.shared),
            local: Vec::with_capacity(512),
            with_metadata: self.with_metadata,
        })
    }
}

fn collect_boxed_inner(root: &Path, with_metadata: bool) -> BoxedCollect {
    let shared = Arc::new(Mutex::new(Vec::new()));
    let walker = walker_configured(root, 0, true).build_parallel();
    let mut builder = BoxedBuilder {
        root: root.to_path_buf(),
        shared: Arc::clone(&shared),
        with_metadata,
    };
    walker.visit(&mut builder);
    drop(builder);
    let entries = Arc::try_unwrap(shared)
        .unwrap_or_else(|s| panic!("shared collect still held: {}", Arc::strong_count(&s)))
        .into_inner()
        .unwrap();
    BoxedCollect { entries }
}

pub fn collect_boxed(root: &Path) -> BoxedCollect {
    collect_boxed_inner(root, true)
}

pub fn collect_nometa(root: &Path) -> BoxedCollect {
    collect_boxed_inner(root, false)
}

pub struct ArenaRec {
    pub off: u32,
    pub len: u32,
    pub bytes: u64,
    pub is_dir: bool,
}

pub struct ArenaCollect {
    pub blob: Vec<u8>,
    pub recs: Vec<ArenaRec>,
}

impl ArenaCollect {
    pub fn rel_paths(&self) -> Vec<PathBuf> {
        use std::os::unix::ffi::OsStrExt as _;
        self.recs
            .iter()
            .map(|r| {
                Path::new(std::ffi::OsStr::from_bytes(
                    &self.blob[r.off as usize..(r.off + r.len) as usize],
                ))
                .to_path_buf()
            })
            .collect()
    }

    pub fn total_bytes(&self) -> u64 {
        self.recs.iter().fold(0u64, |a, r| a.saturating_add(r.bytes))
    }
}

struct ArenaShared {
    blob: Vec<u8>,
    recs: Vec<ArenaRec>,
}

struct ArenaCollector {
    root: PathBuf,
    shared: Arc<Mutex<ArenaShared>>,
    blob: Vec<u8>,
    recs: Vec<ArenaRec>,
}

impl ArenaCollector {
    fn flush(&mut self) {
        if self.recs.is_empty() {
            return;
        }
        let mut guard = self.shared.lock().unwrap();
        let base = u32::try_from(guard.blob.len()).expect("arena blob exceeds u32");
        guard.blob.extend_from_slice(&self.blob);
        for rec in &mut self.recs {
            rec.off += base;
        }
        guard.recs.append(&mut self.recs);
        self.blob.clear();
    }
}

impl Drop for ArenaCollector {
    fn drop(&mut self) {
        self.flush();
    }
}

impl ignore::ParallelVisitor for ArenaCollector {
    fn visit(&mut self, entry: Result<ignore::DirEntry, ignore::Error>) -> WalkState {
        let Ok(entry) = entry else {
            return WalkState::Continue;
        };
        let Ok(rel) = entry.path().strip_prefix(&self.root) else {
            return WalkState::Continue;
        };
        if rel.as_os_str().is_empty() {
            return WalkState::Continue;
        }
        let is_dir = entry.file_type().is_some_and(|t| t.is_dir());
        if is_dir && is_skipped_dir(rel) {
            return WalkState::Skip;
        }
        let bytes = if is_dir {
            0
        } else {
            entry.metadata().map(|m| m.len()).unwrap_or(0)
        };
        let rel_bytes = rel.as_os_str().as_encoded_bytes();
        let off = u32::try_from(self.blob.len()).expect("arena blob exceeds u32");
        let len = u32::try_from(rel_bytes.len()).expect("rel path exceeds u32");
        self.blob.extend_from_slice(rel_bytes);
        self.recs.push(ArenaRec {
            off,
            len,
            bytes,
            is_dir,
        });
        if self.recs.len() >= 512 {
            self.flush();
        }
        WalkState::Continue
    }
}

struct ArenaBuilder {
    root: PathBuf,
    shared: Arc<Mutex<ArenaShared>>,
}

impl<'s> ignore::ParallelVisitorBuilder<'s> for ArenaBuilder {
    fn build(&mut self) -> Box<dyn ignore::ParallelVisitor + 's> {
        Box::new(ArenaCollector {
            root: self.root.clone(),
            shared: Arc::clone(&self.shared),
            blob: Vec::with_capacity(16 * 1024),
            recs: Vec::with_capacity(512),
        })
    }
}

pub fn collect_arena(root: &Path) -> ArenaCollect {
    let shared = Arc::new(Mutex::new(ArenaShared {
        blob: Vec::new(),
        recs: Vec::new(),
    }));
    let walker = walker_configured(root, 0, true).build_parallel();
    let mut builder = ArenaBuilder {
        root: root.to_path_buf(),
        shared: Arc::clone(&shared),
    };
    walker.visit(&mut builder);
    drop(builder);
    let shared = Arc::try_unwrap(shared)
        .unwrap_or_else(|s| panic!("shared arena still held: {}", Arc::strong_count(&s)));
    let ArenaShared { blob, recs } = shared.into_inner().unwrap();
    ArenaCollect { blob, recs }
}

fn glob_bytes(pattern: &[u8], text: &[u8]) -> bool {
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut star_t): (Option<usize>, usize) = (None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == b'?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == b'*' {
            star_p = Some(p);
            star_t = t;
            p += 1;
        } else if let Some(sp) = star_p {
            p = sp + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pattern.len() && pattern[p] == b'*' {
        p += 1;
    }
    p == pattern.len()
}

fn glob_chars(pattern: &str, text: &str) -> bool {
    let pat: Vec<char> = pattern.chars().collect();
    let txt: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0usize, 0usize);
    let (mut star_p, mut star_t): (Option<usize>, usize) = (None, 0);
    while t < txt.len() {
        if p < pat.len() && (pat[p] == '?' || pat[p] == txt[t]) {
            p += 1;
            t += 1;
        } else if p < pat.len() && pat[p] == '*' {
            star_p = Some(p);
            star_t = t;
            p += 1;
        } else if let Some(sp) = star_p {
            p = sp + 1;
            star_t += 1;
            t = star_t;
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == '*' {
        p += 1;
    }
    p == pat.len()
}

fn glob_any(pattern: &str, text: &[u8]) -> bool {
    if pattern.is_ascii() && text.is_ascii() {
        glob_bytes(pattern.as_bytes(), text)
    } else {
        match std::str::from_utf8(text) {
            Ok(t) => glob_chars(pattern, t),
            Err(_) => glob_chars(pattern, &String::from_utf8_lossy(text)),
        }
    }
}

fn ends_with(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.len() >= needle.len() && &haystack[haystack.len() - needle.len()..] == needle
}

pub struct ByteIgnoreSet {
    names: Vec<Vec<u8>>,
    patterns: Vec<String>,
}

impl ByteIgnoreSet {
    pub fn new(user_excludes: &[String]) -> Self {
        let mut names: Vec<Vec<u8>> = [".git", ".hg", ".svn", "node_modules", "target", ".nsh"]
            .iter()
            .map(|s| s.as_bytes().to_vec())
            .collect();
        let mut patterns = Vec::new();
        for exclude in user_excludes {
            let exclude = exclude.trim();
            if exclude.is_empty() {
                continue;
            }
            if exclude.contains('*') || exclude.contains('?') || exclude.contains('/') {
                patterns.push(exclude.trim_matches('/').to_string());
            } else {
                names.push(exclude.as_bytes().to_vec());
            }
        }
        Self { names, patterns }
    }

    pub fn is_ignored(&self, path: &Path) -> bool {
        for component in path.components() {
            let bytes = component.as_os_str().as_encoded_bytes();
            if std::str::from_utf8(bytes).is_err() {
                return self.is_ignored_lossy(path);
            }
            if self.names.iter().any(|n| n.as_slice() == bytes) {
                return true;
            }
        }
        if self.patterns.is_empty() {
            return false;
        }
        let full_raw = path.as_os_str().as_encoded_bytes();
        let full_owned: Vec<u8>;
        let full: &[u8] = if full_raw.contains(&b'\\') {
            full_owned = full_raw
                .iter()
                .map(|&b| if b == b'\\' { b'/' } else { b })
                .collect();
            &full_owned
        } else {
            full_raw
        };
        let file_name: &[u8] = path
            .file_name()
            .map(|n| n.as_encoded_bytes())
            .unwrap_or(&[]);
        for pattern in &self.patterns {
            if glob_any(pattern, file_name) || glob_any(pattern, full) {
                return true;
            }
            let mut rest: &[u8] = full;
            while let Some(pos) = rest.iter().position(|&b| b == b'/') {
                rest = &rest[pos + 1..];
                if glob_any(pattern, rest) {
                    return true;
                }
            }
            if !pattern.contains('*') && !pattern.contains('?') {
                let pb = pattern.as_bytes();
                if full == pb {
                    return true;
                }
                if full.len() > pb.len()
                    && ends_with(full, pb)
                    && full[full.len() - pb.len() - 1] == b'/'
                {
                    return true;
                }
                if full.len() > pb.len()
                    && full[full.len() - 1] == b'/'
                    && ends_with(&full[..full.len() - 1], pb)
                {
                    return true;
                }
            }
        }
        false
    }

    fn is_ignored_lossy(&self, path: &Path) -> bool {
        for component in path.components() {
            let text = component.as_os_str().to_string_lossy();
            if self.names.iter().any(|n| n.as_slice() == text.as_bytes()) {
                return true;
            }
        }
        if self.patterns.is_empty() {
            return false;
        }
        let full = path.to_string_lossy().replace('\\', "/");
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        for pattern in &self.patterns {
            if glob_chars(pattern, &file_name) || glob_chars(pattern, &full) {
                return true;
            }
            let mut rest: &str = &full;
            while let Some(pos) = rest.find('/') {
                rest = &rest[pos + 1..];
                if glob_chars(pattern, rest) {
                    return true;
                }
            }
            if !pattern.contains('*')
                && !pattern.contains('?')
                && (full == *pattern
                    || full.ends_with(&format!("/{pattern}"))
                    || full.ends_with(&format!("{pattern}/")))
            {
                return true;
            }
        }
        false
    }
}