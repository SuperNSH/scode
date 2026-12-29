#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! The C4 extension-host foundation (`docs/ARCHITECTURE-EXTENSIONS.md` §2 row C4,
//! `docs/adr/0005-extension-runtime.md`): the pure core that `services/scode-ext-host` (WS6b)
//! will run. Nothing here owns a thread, a timer, a clock, a static or a socket — the host
//! process owns all of those — and nothing depends on `nsh-*`. The `wasm` feature adds the
//! wasmtime component host; the root workspace builds and tests everything else without it.
//!
//! Layout: [`capability`] (the darkline capability algebra: exact-match grants, implications,
//! inbound redaction), [`manifest`] (`scode.json` and the bounded-JSON validators), [`receipt`]
//! (VeloFiles-style consent receipts, the `.scx` container and the verifier slot), [`scope`]
//! (what a receipt's scope allows: `global`, `workspace:<id>`, `roots:<pattern>,…`), [`runner`]
//! (one call in flight, latest-wins pending, poll-driven watchdog, sticky fault, live cap),
//! [`mcp`] (the darkline MCP protocol core, step-wise, thread-free), and `wasm` (feature
//! `wasm`: [`wasm::Host`], [`wasm::Instance`], [`wasm::Limits`], the `scode:host` WIT world).

pub mod capability;
pub mod manifest;
pub mod mcp;
pub mod receipt;
pub mod runner;
pub mod scope;

#[cfg(feature = "wasm")]
pub mod wasm;

pub use capability::{Capability, Event, EventKind, authorize, has, redact_event};
pub use manifest::{Contribution, Manifest, parse_manifest, serialize_manifest};
pub use receipt::{
    ConsentReceipt, Ed25519Verifier, NoVerifier, Package, ReceiptLog, Source, Verifier,
};
pub use runner::{Backend, Cap, Counters, Fault, Poll, Runner, State};
pub use scope::{RootPattern, Scope, local_path, normalise_path, valid_workspace_id};
