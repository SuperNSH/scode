//! Hard caps of the archive service. Every violation is a typed `E_UNSUPPORTED` or
//! `E_PARSE` whose `detail` carries the measured number and the cap.

use scode_proto::{ErrorCode, ScodeError};

/// Maximum number of central-directory entries (ZIP's own `u16` field caps at 65 535; the
/// excess is only reachable with a wrong count, which is `E_PARSE`).
pub const MAX_ENTRIES: usize = 100_000;
/// Maximum entry-name length in bytes.
pub const MAX_NAME: usize = 4 * 1024;
/// Maximum archive size in bytes (`fstat` on fd 0).
pub const MAX_ARCHIVE: u64 = 16 << 30;
/// Maximum declared decompressed size of one entry.
pub const MAX_ENTRY_SIZE: u64 = 256 << 20;
/// Maximum bytes produced by inflation for one `open` (across all `read`s).
pub const MAX_TOTAL_DECOMPRESSED: u64 = 1 << 30;
/// Maximum archive comment length.
pub const MAX_COMMENT: usize = 64 * 1024;
/// Default bytes per `read`.
pub const DEFAULT_READ_LEN: u64 = 64 * 1024;
/// Maximum bytes per `read`.
pub const MAX_READ_LEN: u64 = 16 << 20;
/// Default entries per `list` page.
pub const DEFAULT_LIST_LIMIT: usize = 500;
/// Maximum requested entries per `list` page (the reply budget cuts it further).
pub const MAX_LIST_LIMIT: usize = 5_000;
/// Maximum directories in one `tree` reply.
pub const MAX_TREE_NODES: usize = 100_000;
/// Maximum directories (explicit and synthesised) in one archive, refused at `open`.
pub const MAX_FOLDERS: usize = 2_000_000;
/// Bytes of the tail searched for the End of Central Directory record (66 KiB + the record).
pub const EOCD_WINDOW: u64 = 66 * 1024 + EOCD_LEN;
/// Length of the EOCD record without its comment.
pub const EOCD_LEN: u64 = 22;
/// Serialized-result budget of one `list` page or `tree` reply. The result travels in the
/// frame payload, so this only keeps a reply proportional to what a host can show.
pub const REPLY_BUDGET: usize = 8 << 20;
/// Chunk size for streamed reads of compressed data and for inflater output.
pub const CHUNK: usize = 64 * 1024;

/// `E_UNSUPPORTED` with the numbers in `detail`.
pub fn unsupported(message: impl Into<String>, detail: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Unsupported, message).with_detail(detail)
}

/// `E_PARSE` with the numbers in `detail`.
pub fn parse(message: impl Into<String>, detail: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Parse, message).with_detail(detail)
}

/// `E_PERMISSION` with the reason in `detail`.
pub fn permission(message: impl Into<String>, detail: impl Into<String>) -> ScodeError {
    ScodeError::new(ErrorCode::Permission, message).with_detail(detail)
}
