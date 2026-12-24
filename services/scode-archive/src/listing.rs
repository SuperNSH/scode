//! Folder view over the flat central directory: one sorted index (entries by canonical
//! path) and one list of folders (explicit `folder/` entries and the folders synthesised for
//! every `/` in an entry name, OwlCommander `list_archive_dir` idea), each folder holding
//! the range of its children. Nothing is nested, so memory is linear in the size of the
//! central directory whatever its width or depth, `list` pages skip without building the
//! directory, and `tree` answers a flat, pre-order list of directory paths.
//!
//! Zip-slip policy: a name that is absolute (`/x`, `\server\share`), has a drive letter
//! (`C:\x`) or contains a `..` segment stays in the listing and is refused on `read` with
//! `E_PERMISSION`. Nested archives (`.zip` inside) are listed like any other entry and read
//! verbatim; nothing is ever opened recursively.

use std::ops::Range;

use scode_proto::ScodeResult;
use serde_json::{Value, json};

use crate::caps::{self, permission};
use crate::zip::{Cache, Entry, EntryRead, ReadAt, read_entry_with};

/// Index of the root folder in the folder list.
const ROOT: u32 = 0;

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

/// One folder of the synthesised list, sorted by (parent, name).
#[derive(Debug, Default)]
struct Folder {
    /// Name in [`Listing::names`].
    name: Range<usize>,
    /// Parent folder (`ROOT` for the root itself and for its children).
    parent: u32,
    /// Explicit `folder/` entry backing this folder, if the archive has one.
    entry: Option<u32>,
    /// Folders whose parent is this one, by name.
    children: Range<usize>,
    /// Positions in [`Listing::files`] of the files directly in this folder, by name.
    files: Range<usize>,
}

/// The whole archive indexed for `list`, `tree` and `read`.
#[derive(Debug, Default)]
pub struct Listing {
    /// Entry indices sorted by [`Entry::name`] (canonic, non-empty).
    order: Vec<u32>,
    /// Folders sorted by (parent, name); `ROOT` first.
    folders: Vec<Folder>,
    /// Folder names, concatenated.
    names: String,
    /// Positions in `order` of the file entries, grouped by folder, then by name.
    files: Vec<u32>,
}

impl Listing {
    /// Builds the index from parsed entries (names already canonical, see [`Entry::name`]).
    /// `E_UNSUPPORTED` past [`caps::MAX_FOLDERS`].
    pub fn build(entries: &[Entry]) -> ScodeResult<Self> {
        let mut listing = Self::default();
        let mut order: Vec<u32> = (0..entries.len() as u32)
            .filter(|&i| !entries[i as usize].name.is_empty())
            .collect();
        order.sort_by(|&a, &b| entries[a as usize].name.cmp(&entries[b as usize].name));
        listing.folders.push(Folder::default());
        let mut parents: Vec<u32> = Vec::with_capacity(order.len());
        let mut stack: Vec<u32> = vec![ROOT];
        for &idx in &order {
            let entry = &entries[idx as usize];
            let segments: Vec<&str> = entry.name.split('/').collect();
            let depth = if entry.is_dir {
                segments.len()
            } else {
                segments.len() - 1
            };

            let mut shared = 1;
            while shared < stack.len()
                && shared <= depth
                && listing.name(&listing.folders[stack[shared] as usize]) == segments[shared - 1]
            {
                shared += 1;
            }
            stack.truncate(shared);
            while stack.len() <= depth {
                let parent = *stack.last().unwrap_or(&ROOT);
                let segment = segments[stack.len() - 1];
                if listing.folders.len() >= caps::MAX_FOLDERS {
                    return Err(caps::unsupported(
                        "too many folders in archive",
                        format!("{} > {}", listing.folders.len() + 1, caps::MAX_FOLDERS),
                    ));
                }
                let name = listing.push_name(segment);
                listing.folders.push(Folder {
                    name,
                    parent,
                    ..Folder::default()
                });
                stack.push(listing.folders.len() as u32 - 1);
            }
            let folder = *stack.last().unwrap_or(&ROOT);
            if entry.is_dir {
                listing.folders[folder as usize].entry = Some(idx);
            }
            parents.push(folder);
        }
        listing.order = order;
        listing.place_folders(&mut parents);
        listing.group_files(entries, &parents);
        Ok(listing)
    }

    fn push_name(&mut self, name: &str) -> Range<usize> {
        let start = self.names.len();
        self.names.push_str(name);
        start..self.names.len()
    }

    fn name(&self, folder: &Folder) -> &str {
        self.names.get(folder.name.clone()).unwrap_or("")
    }

    /// Reorders the folders by (parent, name) (a parent always sorts before its children),
    /// merges two folders with the same parent and name (an explicit `x/` entry read before
    /// the first key under it), and sets every folder's range of children.
    fn place_folders(&mut self, parents: &mut [u32]) {
        let len = self.folders.len();
        let mut sorted: Vec<u32> = (1..len as u32).collect();
        sorted.sort_unstable_by(|&a, &b| {
            let (fa, fb) = (&self.folders[a as usize], &self.folders[b as usize]);
            fa.parent
                .cmp(&fb.parent)
                .then_with(|| self.name(fa).cmp(self.name(fb)))
        });
        let mut folders: Vec<Folder> = Vec::with_capacity(len);
        let mut remap: Vec<u32> = vec![0; len];
        folders.push(Folder::default());
        for old in sorted {
            let mut folder = std::mem::take(&mut self.folders[old as usize]);
            let twin = folders.len() > 1
                && folders.last().is_some_and(|last| {
                    last.parent == remap[folder.parent as usize]
                        && self.name(last) == self.name(&folder)
                });
            if twin {
                let last = folders.last_mut().unwrap();
                last.entry = last.entry.or(folder.entry);
                remap[old as usize] = (folders.len() - 1) as u32;
                continue;
            }
            folder.parent = remap[folder.parent as usize];
            folders.push(folder);
            remap[old as usize] = (folders.len() - 1) as u32;
        }
        self.folders = folders;
        let len = self.folders.len();
        for parent in parents.iter_mut() {
            *parent = remap[*parent as usize];
        }
        let mut start = 1usize;
        for i in 1..len {
            if self.folders[i].parent != self.folders[i - 1].parent {
                let parent = self.folders[i - 1].parent as usize;
                self.folders[parent].children = start..i;
                start = i;
            }
        }
        if len > 1 {
            let parent = self.folders[len - 1].parent as usize;
            self.folders[parent].children = start..len;
        }
    }

    /// Groups the file positions by folder; inside a folder they keep the order of `order`,
    /// which is by name.
    fn group_files(&mut self, entries: &[Entry], parents: &[u32]) {
        let len = self.folders.len();
        let mut cursor: Vec<usize> = vec![0; len + 1];
        for (pos, &parent) in parents.iter().enumerate() {
            if !entries[self.order[pos] as usize].is_dir {
                cursor[parent as usize + 1] += 1;
            }
        }
        for i in 1..cursor.len() {
            cursor[i] += cursor[i - 1];
        }
        let mut fill = cursor.clone();
        self.files = vec![0; cursor[len]];
        for (pos, &parent) in parents.iter().enumerate() {
            if !entries[self.order[pos] as usize].is_dir {
                self.files[fill[parent as usize]] = pos as u32;
                fill[parent as usize] += 1;
            }
        }
        for (folder, window) in self.folders.iter_mut().zip(cursor.windows(2)) {
            folder.files = window[0]..window[1];
        }
    }

    fn children(&self, folder: u32) -> Range<usize> {
        self.folders[folder as usize].children.clone()
    }

    fn child(&self, folder: u32, name: &str) -> Option<u32> {
        let range = self.children(folder);
        self.folders[range.clone()]
            .binary_search_by(|folder| self.name(folder).cmp(name))
            .ok()
            .map(|i| (range.start + i) as u32)
    }

    /// Number of indexed entries.
    #[must_use]
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether nothing is indexed.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// Heap bytes the index holds: its four flat containers, nothing per path segment.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        self.order.len() * std::mem::size_of::<u32>()
            + self.folders.len() * std::mem::size_of::<Folder>()
            + self.names.len()
            + self.files.len() * std::mem::size_of::<u32>()
    }

    /// Full path of a folder, built from its parents.
    fn path_of(&self, folder: u32) -> String {
        let mut names = Vec::new();
        let mut current = folder;
        while current != ROOT {
            names.push(self.name(&self.folders[current as usize]));
            current = self.folders[current as usize].parent;
        }
        let mut path = String::new();
        for name in names.iter().rev() {
            path.push('/');
            path.push_str(name);
        }
        path
    }

    /// Resolves a folder path to its index in the folder list.
    fn folder(&self, path: &str) -> ScodeResult<u32> {
        let mut folder = ROOT;
        for segment in canonical(path).split('/').filter(|s| !s.is_empty()) {
            folder = self.child(folder, segment).ok_or_else(|| {
                caps::parse(
                    "no such directory in archive",
                    format!("{path:?} → /{segment}"),
                )
            })?;
        }
        Ok(folder)
    }

    /// Resolves a `read` path to a file entry, enforcing the zip-slip policy. When a file
    /// and a folder share a path, the file is the entry.
    pub fn entry_at(&self, entries: &[Entry], path: &str) -> ScodeResult<usize> {
        let key = canonical(path);
        let start = self
            .order
            .partition_point(|&i| entries[i as usize].name.as_str() < key.as_str());
        let found = self.order[start..]
            .iter()
            .map(|&i| i as usize)
            .take_while(|&i| entries[i].name == key)
            .find(|&i| !entries[i].is_dir);
        let Some(idx) = found else {
            return Err(if self.folder(&key).is_ok() {
                caps::parse("entry is a directory", format!("/{key}"))
            } else {
                caps::parse("no such entry in archive", format!("{path:?} → /{key}"))
            });
        };
        if !is_safe(&String::from_utf8_lossy(&entries[idx].raw_name)) {
            return Err(permission(
                "entry name escapes the archive root",
                format!(
                    "{:?} (absolute, drive letter or .. segment); listed, never read",
                    entries[idx].raw_name
                ),
            ));
        }
        Ok(idx)
    }

    /// One page of a directory (folders first, then files, each lexicographic by name).
    /// Stops early when [`caps::REPLY_BUDGET`] serialized bytes would be exceeded; the
    /// result's `len` and `eof` tell the host where the next page starts.
    pub fn list(
        &self,
        entries: &[Entry],
        path: &str,
        offset: usize,
        limit: usize,
    ) -> ScodeResult<Value> {
        let folder = self.folder(path)?;
        let base = canonical(path);
        let dirs = self.children(folder);
        let files = self.folders[folder as usize].files.clone();
        let total = dirs.len() + files.len();
        let skipped = offset.min(dirs.len() + files.len());
        let dir_from = skipped.min(dirs.len());
        let file_from = skipped.saturating_sub(dirs.len());
        let mut out: Vec<Value> = Vec::new();
        let mut bytes = 0usize;
        let mut cut = false;
        for i in dirs.skip(dir_from).take(limit) {
            let child = &self.folders[i];
            let value = entry_value(&base, self.name(child), entries, child.entry, true);
            if !fits(&mut bytes, &value, &out) {
                cut = true;
                break;
            }
            out.push(value);
        }
        if !cut {
            for pos in self.files[files]
                .iter()
                .copied()
                .skip(file_from)
                .take(limit.saturating_sub(out.len()))
            {
                let idx = self.order[pos as usize] as usize;
                let name = entries[idx].name.rsplit('/').next().unwrap_or("");
                let value = entry_value(&base, name, entries, Some(idx as u32), false);
                if !fits(&mut bytes, &value, &out) {
                    break;
                }
                out.push(value);
            }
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

    /// The directories under `path`, depth-first, as a flat list cut when the node cap or
    /// the reply budget is reached (`truncated` tells the host).
    pub fn tree(&self, path: &str) -> ScodeResult<Value> {
        let folder = self.folder(path)?;
        let base = canonical(path);
        let mut nodes = 0usize;
        let mut bytes = 0usize;
        let mut truncated = false;
        let mut directories: Vec<String> = Vec::new();
        let start = self.path_of(folder);
        let mut stack: Vec<(u32, usize)> = self
            .children(folder)
            .rev()
            .map(|c| (c as u32, start.len() + 1))
            .collect();
        let mut path = start;
        while let Some((current, base_len)) = stack.pop() {
            path.truncate(base_len - 1);
            path.push('/');
            path.push_str(self.name(&self.folders[current as usize]));
            let cost = path.len() + 8;
            if nodes >= caps::MAX_TREE_NODES || bytes + cost > caps::REPLY_BUDGET {
                truncated = true;
                break;
            }
            nodes += 1;
            bytes += cost;
            directories.push(path.clone());
            let base_len = path.len() + 1;
            path.push('/');
            for child in self.children(current).rev() {
                stack.push((child as u32, base_len));
            }
        }
        Ok(json!({
            "path": format!("/{base}"),
            "name": base.rsplit('/').next().unwrap_or(""),
            "nodes": nodes,
            "truncated": truncated,
            "directories": directories,
        }))
    }

    /// Reads an entry through [`read_entry_with`], keeping the inflate position in `cache`.
    #[allow(clippy::too_many_arguments)]
    pub fn read(
        &self,
        io: &(impl ReadAt + ?Sized),
        archive: &crate::zip::Archive,
        path: &str,
        offset: u64,
        len: u64,
        budget: &mut crate::zip::Budget,
        cache: &mut Cache,
    ) -> ScodeResult<(String, EntryRead)> {
        let idx = self.entry_at(&archive.entries, path)?;
        let entry = &archive.entries[idx];
        let key = &entry.name;
        let read = read_entry_with(io, archive.len, entry, offset, len, budget, cache)?;
        Ok((format!("/{key}"), read))
    }
}

fn entry_value(base: &str, name: &str, entries: &[Entry], idx: Option<u32>, is_dir: bool) -> Value {
    let full = if base.is_empty() {
        format!("/{name}")
    } else {
        format!("/{base}/{name}")
    };
    let entry = idx.and_then(|i| entries.get(i as usize));
    json!({
        "path": full,
        "isDir": is_dir,
        "size": entry.map_or(0, |e| e.size),
        "compressed": entry.map_or(0, |e| e.compressed),
        "method": entry.map_or(0, |e| e.method),
        "mtime": entry.and_then(|e| e.mtime),
        "crc32": entry.map_or(0, |e| e.crc32),
    })
}

/// Charges `value` against the page budget; `false` once the page is over it.
fn fits(bytes: &mut usize, value: &Value, out: &[Value]) -> bool {
    *bytes += value.to_string().len() + 1;
    *bytes <= caps::REPLY_BUDGET || out.is_empty()
}
