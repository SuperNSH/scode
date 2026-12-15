use scode_workspace::IgnoreSet;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

fn glob_match(pattern: &str, text: &str) -> bool {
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

fn classify(user: &[String]) -> (HashSet<String>, Vec<String>) {
    let mut names: HashSet<String> = [".git", ".hg", ".svn", "node_modules", "target", ".nsh"]
        .iter()
        .map(|s| s.to_string())
        .collect();
    let mut patterns = Vec::new();
    for exclude in user {
        let exclude = exclude.trim();
        if exclude.is_empty() {
            continue;
        }
        if exclude.contains('*') || exclude.contains('?') || exclude.contains('/') {
            patterns.push(exclude.trim_matches('/').to_string());
        } else {
            names.insert(exclude.to_string());
        }
    }
    (names, patterns)
}

fn oracle(names: &HashSet<String>, patterns: &[String], path: &Path) -> bool {
    for component in path.components() {
        let text = component.as_os_str().to_string_lossy();
        if names.contains(text.as_ref()) {
            return true;
        }
    }
    if patterns.is_empty() {
        return false;
    }
    let full = path.to_string_lossy().replace('\\', "/");
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for pattern in patterns {
        if glob_match(pattern, &file_name) || glob_match(pattern, &full) {
            return true;
        }
        let mut rest: &str = &full;
        while let Some(pos) = rest.find('/') {
            rest = &rest[pos + 1..];
            if glob_match(pattern, rest) {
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

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn pick<'a>(&mut self, pool: &'a [&'a str]) -> &'a str {
        pool[(self.next() % pool.len() as u64) as usize]
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

pub fn fuzz(args: &[String]) -> i32 {
    let seed: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0xC0FFEE);
    let sets_n: u64 = args.get(3).and_then(|s| s.parse().ok()).unwrap_or(300);
    let mut rng = Rng(seed | 1);
    let excludes: Vec<&str> = vec![
        "*.log", "caf?", "caf\u{e9}*", "*\u{1f980}*", "vendor/bundle.js", "dist", "pkg99/*", "?",
        "*", "a?c", "*_*", "x\\y", "*.rs", "caf\u{e9}.rs", "target", ".git", "a*b*c", "???",
        "*\u{e9}*", "back\\slash", "/abs/path/", "mod?.rs", "\u{1f980}", "*.tmp", "main_module_*.rs",
    ];
    let components: Vec<&str> = vec![
        "ws", "src", "caf\u{e9}", "caf?", "caf\u{e9}.rs", "\u{1f980}dir", "a*b", "x?y", ".git",
        "dist", "vendor", "ab", "a", "*", "?", "back\\slash", "\u{e9}", "e\u{301}", "\u{fffd}",
        "main_module_0.rs", "app.log", "bundle.js", "mod1.rs", "x", "caf\u{e9}x", "plain",
        "target", "node_modules", ".nsh", "a.tmp", "star*.rs", "file.rs",
    ];
    let mut paths: Vec<PathBuf> = Vec::new();
    for _ in 0..400 {
        let depth = 1 + rng.below(4) as usize;
        let mut p = String::new();
        if rng.below(2) == 0 {
            p.push('/');
        }
        for i in 0..depth {
            if i > 0 {
                p.push('/');
            }
            p.push_str(rng.pick(&components));
        }
        if rng.below(6) == 0 {
            p.push('/');
        }
        paths.push(PathBuf::from(p));
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt as _;
        let raw_cases: Vec<Vec<u8>> = vec![
            vec![b'/', 0xFF, b'.', b'r', b's'],
            vec![b'/', b'w', b's', b'/', 0xC3, b'.', b'r', b's'],
            vec![b'/', b'w', b's', b'/', 0x80, 0x80, b'a', b'.', b'l', b'o', b'g'],
            vec![b'/', 0xE6, 0xBC, b'x', b'/', b'm', b'a', b'i', b'n', b'.', b'r', b's'],
            vec![b'/', b'w', b's', b'/', 0xF0, 0x9F, 0xA6, b'y'],
            vec![b'/', 0xFF, b'd', b'i', b'r', b'/', b'c', b'a', b'f', 0xC3, 0xA9, b'.', b'r', b's'],
            vec![b'/', b'w', b's', b'/', b'c', b'a', b'f', 0xFF, b'.', b'l', b'o', b'g'],
        ];
        for raw in raw_cases {
            paths.push(PathBuf::from(std::ffi::OsString::from_vec(raw)));
        }
    }
    let mut checked = 0usize;
    let mut mismatches = 0usize;
    for _ in 0..sets_n {
        let n_ex = 1 + rng.below(6) as usize;
        let user: Vec<String> = (0..n_ex).map(|_| rng.pick(&excludes).to_string()).collect();
        let (names, patterns) = classify(&user);
        let ignore = IgnoreSet::new(&user);
        for path in &paths {
            checked += 1;
            let got = ignore.is_ignored(path);
            let want = oracle(&names, &patterns, path);
            if got != want {
                mismatches += 1;
                if mismatches <= 20 {
                    println!("MISMATCH user={user:?} path={path:?} got={got} want={want}");
                }
            }
        }
    }
    println!("ignoreset-fuzz seed={seed} checked={checked} mismatches={mismatches}");
    if mismatches == 0 { 0 } else { 1 }
}