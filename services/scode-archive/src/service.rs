//! The `scode-ipc/v1` operations of the service over one optional open archive.
//!
//! | op | params | result |
//! |---|---|---|
//! | `open` | `{}` | `{ entries, comment?, truncated: false, open_bytes_read }` |
//! | `list` | `{ path?: "/", offset?: 0, limit?: 500 (≤ 5 000) }` | `{ path, total, offset, len, eof, entries: [{ path, isDir, size, compressed, method, mtime?, crc32 }] }` |
//! | `tree` | `{}` (wire form `{"custom":"tree"}`) | `{ path, name, nodes, truncated, children: [{ path, name, children }] }` |
//! | `read` | `{ path, offset?: 0, len?: 64 KiB (≤ 16 MiB) }` (`{"custom":"read"}`) | `{ path, total, offset, len, eof }`, bytes in the frame payload (no `pixels`) |
//! | `status` | `{}` | `{ entries, open_bytes_read, threads }` |
//! | `close` | `{}` | `{}` |
//!
//! Every fault is a structured error reply (`E_PARSE`, `E_UNSUPPORTED`, `E_PERMISSION`) with the
//! measured number in `detail`; the process keeps serving and exits 0 on socket EOF.

use std::fs::File;

use scode_proto::{ScodeError, ScodeResult};
use scode_service::child::{self, Answer, Dispatch};
use scode_service::ipc::{Op, Request};
use serde_json::{Value, json};

use crate::caps;
use crate::listing::Listing;
use crate::zip::{Archive, Budget, read_directory};

/// One opened archive: the fd 0 handle, the parsed directory and the per-open budget.
pub struct Opened {
    /// The read-only document (fd 0), never a path.
    pub file: File,
    /// Parsed central directory.
    pub archive: Archive,
    /// Folder view.
    pub listing: Listing,
    /// Inflation budget since this open.
    pub budget: Budget,
}

/// State of the service: at most one archive open at a time.
#[derive(Default)]
pub struct ArchiveService {
    /// The open archive, if any.
    pub opened: Option<Opened>,
}

impl ArchiveService {
    /// A service with nothing open.
    #[must_use]
    pub const fn new() -> Self {
        Self { opened: None }
    }

    /// Parses fd 0 (replacing any archive opened before).
    pub fn open(&mut self) -> ScodeResult<Value> {
        let file = child::document()?;
        let archive = read_directory(&file)?;
        let comment = archive.comment.clone();
        let open_bytes_read = archive.open_bytes_read;
        let entries = archive.entries.len();
        let listing = Listing::build(&archive.entries);
        self.opened = Some(Opened {
            file,
            archive,
            listing,
            budget: Budget::default(),
        });
        let (comment, comment_truncated) = match comment {
            Some(text) if text.len() > caps::HEADER_BUDGET / 2 => {
                let mut cut = caps::HEADER_BUDGET / 2;
                while !text.is_char_boundary(cut) {
                    cut -= 1;
                }
                (Some(text[..cut].to_owned()), true)
            }
            other => (other, false),
        };
        Ok(json!({
            "entries": entries,
            "comment": comment,
            "commentTruncated": comment_truncated,
            "truncated": false,
            "open_bytes_read": open_bytes_read,
        }))
    }

    fn opened(&self) -> ScodeResult<&Opened> {
        self.opened.as_ref().ok_or_else(no_open)
    }

    /// One page of a directory.
    pub fn list(&self, params: &Value) -> ScodeResult<Value> {
        let opened = self.opened()?;
        let path = param_str(params, "path").unwrap_or("/");
        let offset = param_u64(params, "offset")?.unwrap_or(0);
        let limit = param_u64(params, "limit")?.unwrap_or(caps::DEFAULT_LIST_LIMIT as u64);
        let offset = usize::try_from(offset)
            .map_err(|_| caps::parse("offset out of range", format!("{offset} > usize")))?;
        if limit > caps::MAX_LIST_LIMIT as u64 {
            return Err(caps::parse(
                "limit too large",
                format!("{limit} > {}", caps::MAX_LIST_LIMIT),
            ));
        }
        opened
            .listing
            .list(&opened.archive.entries, path, offset, limit as usize)
    }

    /// The directory skeleton.
    pub fn tree(&self, params: &Value) -> ScodeResult<Value> {
        let opened = self.opened()?;
        let path = param_str(params, "path").unwrap_or("/");
        opened.listing.tree(path)
    }

    /// A bounded byte range of one entry; the bytes travel in the frame payload.
    pub fn read(&mut self, params: &Value) -> ScodeResult<Answer> {
        let path =
            param_str(params, "path").ok_or_else(|| caps::parse("read: path missing", "path"))?;
        let offset = param_u64(params, "offset")?.unwrap_or(0);
        let len = param_u64(params, "len")?.unwrap_or(caps::DEFAULT_READ_LEN);
        if len > caps::MAX_READ_LEN {
            return Err(caps::parse(
                "read len too large",
                format!("{len} > {}", caps::MAX_READ_LEN),
            ));
        }
        let opened = self.opened.as_mut().ok_or_else(no_open)?;
        let (key, read) = opened.listing.read(
            &opened.file,
            &opened.archive,
            path,
            offset,
            len,
            &mut opened.budget,
        )?;
        let bytes = read.bytes.len() as u64;
        Ok(Answer {
            result: json!({
                "path": key,
                "total": read.total,
                "offset": read.offset,
                "len": bytes,
                "eof": read.eof,
            }),
            pixels: None,
            payload: read.bytes,
            fds: Vec::new(),
        })
    }

    /// Process-level counters.
    pub fn status(&self) -> Value {
        let opened = self.opened.as_ref();
        json!({
            "entries": opened.map_or(0, |o| o.archive.entries.len()),
            "open_bytes_read": opened.map_or(0, |o| o.archive.open_bytes_read),
            "decompressed": opened.map_or(0, |o| o.budget.produced),
            "threads": thread_count(),
        })
    }

    /// Drops the open archive.
    pub fn close(&mut self) -> Value {
        self.opened = None;
        json!({})
    }

    /// Answers one request.
    pub fn answer(&mut self, request: &Request) -> ScodeResult<Answer> {
        let params = &request.params;
        match &request.op {
            Op::Open => self.open().map(Answer::from),
            Op::List => self.list(params).map(Answer::from),
            Op::Custom(op) if op == "tree" => self.tree(params).map(Answer::from),
            Op::Custom(op) if op == "read" => self.read(params),
            Op::Status => Ok(Answer::from(self.status())),
            Op::Close => Ok(Answer::from(self.close())),
            other => Err(ScodeError::new(
                scode_proto::ErrorCode::Unsupported,
                format!("scode-archive: unsupported op {other:?}"),
            )),
        }
    }
}

impl Dispatch for ArchiveService {
    fn call(&mut self, request: &Request) -> ScodeResult<Answer> {
        self.answer(request)
    }
}

fn no_open() -> ScodeError {
    ScodeError::new(scode_proto::ErrorCode::Parse, "no archive open").with_detail("send open first")
}

fn param_u64(params: &Value, key: &str) -> ScodeResult<Option<u64>> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_u64().map(Some).ok_or_else(|| {
            caps::parse(format!("{key}: not a non-negative integer"), n.to_string())
        }),
        Some(other) => Err(caps::parse(
            format!("{key}: not an integer"),
            other.to_string(),
        )),
    }
}

fn param_str<'a>(params: &'a Value, key: &str) -> Option<&'a str> {
    params.get(key).and_then(Value::as_str)
}

/// Number of threads of this process from `/proc/self/task` (`None` when unreadable).
pub fn thread_count() -> Option<usize> {
    std::fs::read_dir("/proc/self/task")
        .ok()?
        .map(|entry| entry.ok())
        .collect::<Option<Vec<_>>>()
        .map(|entries| entries.len())
}
