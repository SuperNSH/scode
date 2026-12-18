use ignore::gitignore::{Gitignore, GitignoreBuilder};
use std::path::Path;

/// Precomputed ignore-rule stack for one directory level.
#[derive(Clone, Debug)]
pub struct DirIgnoreMatcher {
    stack: Vec<Gitignore>,
    has_rules: bool,
}

fn build_dir_ignore_matcher(dir: &Path, is_root: bool) -> Gitignore {
    let mut builder = GitignoreBuilder::new(dir);
    if is_root {
        let _ = builder.add(dir.join(".git").join("info").join("exclude"));
    }
    let _ = builder.add(dir.join(".gitignore"));
    let _ = builder.add(dir.join(".ignore"));
    builder.build().unwrap_or_else(|_| Gitignore::empty())
}

impl DirIgnoreMatcher {
    /// Builds the matcher stack for entries directly inside `dir`
    /// (an absolute path under `root`).
    #[must_use]
    pub fn new(root: &Path, dir: &Path) -> Self {
        let mut stack = Vec::new();
        let mut has_rules = false;
        if let Ok(dir_rel) = dir.strip_prefix(root) {
            let mut cursor = Some(dir_rel);
            loop {
                let rel = cursor.unwrap_or_else(|| Path::new(""));
                let ancestor = root.join(rel);
                let is_root = rel.as_os_str().is_empty();
                let matcher = build_dir_ignore_matcher(&ancestor, is_root);
                has_rules |= !matcher.is_empty();
                stack.push(matcher);
                if is_root {
                    break;
                }
                cursor = rel.parent();
            }
        } else {
            let matcher = build_dir_ignore_matcher(root, true);
            has_rules = !matcher.is_empty();
            stack.push(matcher);
        }
        Self { stack, has_rules }
    }

    /// Whether any loaded ignore file contributed a rule.
    #[must_use]
    pub fn has_rules(&self) -> bool {
        self.has_rules
    }

    /// Whether `path` is ignored by the stack; a whitelist in a
    /// more specific directory stops the search, matching git.
    #[must_use]
    pub fn is_ignored(&self, path: &Path, is_dir: bool) -> bool {
        if !self.has_rules {
            return false;
        }
        for matcher in &self.stack {
            if matcher.is_empty() {
                continue;
            }
            let outcome = matcher.matched(path, is_dir);
            if outcome.is_ignore() {
                return true;
            }
            if outcome.is_whitelist() {
                return false;
            }
        }
        false
    }
}
