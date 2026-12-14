#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Workspace I/O: local file service with atomic writes, debounced watcher, encoding and EOL detection, the save/conflict state machine (SaveWatch), backups, JSONC settings, session state and workspace trust.
