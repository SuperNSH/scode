//! `scode-acp`: the C3 ACP agents panel service — a pure core plus a `scode-ipc/v1` dispatch.
//!
//! * [`wire`] — ACP v1 JSON-RPC framing (strict envelope, typed updates, `redact_secrets`,
//!   the `<think>` splitter), adapted from Lane.
//! * [`permission`] — the deny-by-default permission screen and typed elicitation forms.
//! * [`turn`] — the handshake/permission state machine and the per-turn process lifecycle
//!   (spawn per turn, kill at turn end; **0 warm agents**).
//! * [`catalog`] — the one-shot capability probe (no cache, no prewarm).
//! * [`receipts`] — consent receipts of accepted `open`s.
//! * [`service`] — the `Dispatch` over `scode-ipc/v1`.
//!
//! No self-sandbox (recorded decision): the service execs the user's agent CLI, which needs
//! the network, the home dir and the workspace; `LinuxSandbox` is never called here.
#![forbid(unsafe_code)]
#![deny(missing_docs)]

pub mod catalog;
pub mod permission;
pub mod receipts;
pub mod service;
pub mod turn;
pub mod wire;
