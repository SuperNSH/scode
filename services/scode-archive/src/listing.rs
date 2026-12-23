//! Folder view over the flat central directory: paths are normalised once, synthesised
//! folders are inserted for every `/` in an entry name (OwlCommander `list_archive_dir`
//! idea), and every entry keeps its index so `read` can find it back.
//!
//! Zip-slip policy: a name that is absolute (`/x`, `\server\share`), has a drive letter
//! (`C:\x`) or contains a `..` segment stays in the listing and is refused on `read` with
//! `E_PERMISSION`. Nested archives (`.zip` inside) are listed like any other entry and read
//! verbatim; nothing is ever opened recursively.

use std::collections::BTreeMap;
use std::collections::HashMap;

use scode_proto::ScodeResult;
use serde_json::{Value, json};

use crate::caps::{self, permission};
use crate::zip::{Entry, EntryRead, ReadAt, read_entry};

/// Canonical form of a path: backslashes to `/`, empty and `.` segments dropped.
pub fn canonical(path: &str) -> String {
    path.replace('\\', "/")
        .split('/')
        .filter(|seg| !seg.is_empty() && *seg != ".")
        .collect::<Vec<_>>()
        .join("/")
}

/// Whether an entry name may be read: not absolute, no drive letter, no `..` segment.
pub fn is_safe(name: &str) -> bool {
    let normalised = name.replace('\\', "/");
    let mut segments = normalised.split('/');
    let first = segments.next().unwrap_or("");
    let drive =
        first.len() == 2 && first.ends_with(':') && first.as_bytes()[0].is_ascii_alphabetic();
    !(normalised.starts_with('/') || drive || normalised.split('/').any(|seg| seg == ".."))
}

/// A directory in the synthesised tree.
#[derive(Debug, Default)]
pub struct Dir {
    /// Explicit `folder/` entry backing this directory, if the archive has one.
    pub entry: Option<usize>,
    /// Sub-directories by name.
    pub dirs: BTreeMap<String, Dir>,
    /// Files by name; several entries may share a name (first one wins for `read`).
    pub files: BTreeMap<String, Vec<usize>>,
}

/// The whole archive indexed for `list`, `tree` and `read`.
#[derive(Debug, Default)]
pub struct Listing {
    /// Root directory.
    pub root: Dir,
    /// Canonical path → index of the first entry with that path.
    pub index: HashMap<String, usize>,
}

impl Listing {
    /// Builds the tree from the parsed entries.
    #[must_use]
    pub fn build(entries: &[Entry]) -> Self {
        let mut listing = Self::default();
        for (idx, entry) in entries.iter().enumerate() {
            let key = canonical(&entry.name);
            if key.is_empty() {
                continue;
            }
            listing.index.entry(key.clone()).or_insert(idx);
            let mut segments = key.split('/');
            let leaf = segments.next_back().unwrap_or("").to_owned();
            let mut dir = &mut listing.root;
            for segment in segments {
                dir = dir.dirs.entry(segment.to_owned()).or_default();
            }
            if entry.is_dir {
                let node = dir.dirs.entry(leaf).or_default();
                node.entry = Some(idx);
            } else {
                dir.files.entry(leaf).or_default().push(idx);
            }
        }
        listing
    }

    fn dir_at(&self, path: &str) -> ScodeResult<&Dir> {
        let mut dir = &self.root;
        for segment in canonical(path).split('/').filter(|s| !s.is_empty()) {
            dir = dir.dirs.get(segment).ok_or_else(|| {
                caps::parse(
                    "no such directory in archive",
                    format!("{path:?} → /{segment}"),
                )
            })?;
        }
        Ok(dir)
    }

    /// Resolves a `read` path to an entry index, enforcing the zip-slip policy.
    pub fn entry_at(&self, entries: &[Entry], path: &str) -> ScodeResult<usize> {
        let key = canonical(path);
        let Some(idx) = self.index.get(&key) else {
            let message = if self.dir_at(&key).is_ok() {
                caps::parse("entry is a directory", format!("/{key}"))
            } else {
                caps::parse("no such entry in archive", format!("{path:?} → /{key}"))
            };
            return Err(message);
        };
        let idx = *idx;
        let entry = &entries[idx];
        if entry.is_dir {
            return Err(caps::parse("entry is a directory", format!("/{key}")));
        }
        if !is_safe(&entry.name) {
            return Err(permission(
                "entry name escapes the archive root",
                format!(
                    "{:?} (absolute, drive letter or .. segment); listed, never read",
                    entry.name
                ),
            ));
        }
        Ok(idx)
    }

    /// One sorted page (directories first, then files, each lexicographic by name) of a
    /// directory. Stops early when `budget` serialized bytes would be exceeded; the result's
    /// `len` tells the host how many entries came back.
    pub fn list(
        &self,
        entries: &[Entry],
        path: &str,
        offset: usize,
        limit: usize,
    ) -> ScodeResult<Value> {
        let dir = self.dir_at(path)?;
        let base = canonical(path);
        let mut items: Vec<(String, usize, bool)> = Vec::new();
        for (name, node) in &dir.dirs {
            let idx = node.entry.unwrap_or(usize::MAX);
            items.push((name.clone(), idx, true));
        }
        for (name, idxs) in &dir.files {
            for idx in idxs {
                items.push((name.clone(), *idx, false));
            }
        }
        items.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
        let total = items.len();
        let page = items.into_iter().skip(offset).take(limit);
        let mut out = Vec::new();
        let mut bytes = 0usize;
        for (name, idx, is_dir) in page {
            let entry = entries.get(idx);
            let full = if base.is_empty() {
                format!("/{name}")
            } else {
                format!("/{base}/{name}")
            };
            let value = json!({
                "path": full,
                "isDir": is_dir,
                "size": entry.map_or(0, |e| e.size),
                "compressed": entry.map_or(0, |e| e.compressed),
                "method": entry.map_or(0, |e| e.method),
                "mtime": entry.and_then(|e| e.mtime),
                "crc32": entry.map_or(0, |e| e.crc32),
            });
            bytes += value.to_string().len() + 1;
            if bytes > caps::HEADER_BUDGET && !out.is_empty() {
                break;
            }
            out.push(value);
        }
        let len = out.len();
        Ok(json!({
            "path": format!("/{base}"),
            "total": total,
            "offset": offset,
            "len": len,
            "eof": offset + len >= total,
            "entries": out,
        }))
    }

    /// The directory skeleton (directories only) rooted at `path`, depth-first, cut when
    /// the header budget or the node cap is reached (`truncated` tells the host).
    pub fn tree(&self, path: &str) -> ScodeResult<Value> {
        let dir = self.dir_at(path)?;
        let base = canonical(path);
        let mut nodes = 0usize;
        let mut bytes = 0usize;
        let mut truncated = false;
        let children = tree_children(dir, &base, &mut nodes, &mut bytes, &mut truncated);
        let root = json!({
            "path": format!("/{base}"),
            "name": base.rsplit('/').next().unwrap_or(""),
            "nodes": nodes,
            "truncated": truncated,
            "children": children,
        });
        Ok(root)
    }

    /// Reads an entry through [`read_entry`].
    pub fn read(
        &self,
        io: &(impl ReadAt + ?Sized),
        archive: &crate::zip::Archive,
        path: &str,
        offset: u64,
        len: u64,
        budget: &mut crate::zip::Budget,
    ) -> ScodeResult<(String, EntryRead)> {
        let idx = self.entry_at(&archive.entries, path)?;
        let entry = &archive.entries[idx];
        let key = canonical(&entry.name);
        let read = read_entry(io, archive.len, entry, offset, len, budget)?;
        Ok((format!("/{key}"), read))
    }
}

fn tree_children(
    dir: &Dir,
    base: &str,
    nodes: &mut usize,
    bytes: &mut usize,
    truncated: &mut bool,
) -> Vec<Value> {
    let mut out = Vec::new();
    for (name, node) in &dir.dirs {
        let path = if base.is_empty() {
            format!("/{name}")
        } else {
            format!("/{base}/{name}")
        };
        let cost = path.len() + name.len() + 48;
        if *nodes >= caps::MAX_TREE_NODES || *bytes + cost > caps::HEADER_BUDGET {
            *truncated = true;
            break;
        }
        *nodes += 1;
        *bytes += cost;
        let children = tree_children(
            node,
            format!("{base}/{name}").trim_start_matches('/'),
            nodes,
            bytes,
            truncated,
        );
        *bytes += 2;
        out.push(json!({"path": path, "name": name, "children": children}));
    }
    out
}
