> **Post-audit correction (2026-12-14):** `async-lsp 0.2.4` has no `tokio` feature; use `omni-trait,tracing` and depend on `tokio` separately. See `research/dependency-pin-check.md`.

# Track K — Rust runtime audit: LSP client, rust-analyzer patterns, wasmtime/extism, salsa

| | |
|---|---|
| Status | Research input (not a spec); read-only audit of local clones |
| Date | 2026-12-14 |
| Depends on | `docs/prd/060-lsp.md`, `docs/prd/070-extensions.md`, `docs/prd/100-performance.md`, `docs/adr/0004-lsp.md`, `docs/adr/0005-extension-runtime.md` |
| Brief | `research/briefs/K-rust-runtime.md` |
| Evidence labels | `[verified]` = read in cited file:line · `[claim]` = upstream/docs claim, not independently run · `[proposed]` = scode decision/budget to adopt · `[no measurement]` = no run in this audit (brief forbids long runs) |

## 0. Verdict in one page

| Question | Answer |
|---|---|
| LSP client framework for `scode-lsp` | `[proposed]` Depend on `async-lsp =0.2.4` (client mode) + `lsp-types` (the 0.95 line its lock resolves) + `tokio`; implement supervisor, routing, doc-sync, positions, timeout and *outgoing* cancellation in scode. Do not use `tower-lsp-server` (server-only trait) or RA `lsp-server` (sync server scaffold) as the client. Spike gates in §1.5 can still force an in-house transport. |
| rust-analyzer patterns to copy | Snapshot+revision on every request, single-threaded event loop with newest-wins op queues, 50 ms coalescing turns and 100 ms workspace-fetch debounce, cooperative cancellation + `ContentModified` retry, GC-at-quiescence, `Connection::memory()` slow-test harness. RA is a *server*; it has no supervisor/backoff to copy (§2). |
| Extension runtime for `scode-ext` | `[proposed]` Wasmtime **directly** (component model, sync `Store`), pin the stable line extism proves (`50.0.4`) and re-verify APIs against that pin. Borrow extism's *design* (compile-once/instantiate-many, epoch timer thread, fuel-per-call, memory limiter) but not the `extism` crate: it forces a core-module PDK ABI and ships HTTP/file registration we must disable (§3). |
| Salsa | `[proposed]` Not in MVP `scode-doc`/`scode-lsp`/`scode-search`. It solves pure derived-query graphs (RA's analysis), not a linear mirror + push diagnostics + streaming search. Revisit only behind the numeric gates in §4.3. |
| Biggest risks found | (a) `async-lsp` internal channel is unbounded and its `Content-Length` read allocates the claimed length unchecked (§1.4) — needs a spike test and possibly a fork/own transport. (b) Version skew: audited `lsp-types` clone is 0.94.0/`2023-07-22`, `async-lsp` resolves 0.95.1; audited `wasmtime` is `53.0.0-dev`, extism pins `50.0.4` (§5, §6). |

Local clones inspected (all `[verified]` `git rev-parse --short HEAD` + committer date):

| Repo (dir) | HEAD | Crate / version evidence | License evidence |
|---|---|---|---|
| `references/rust-analyzer` | `ff27387` | workspace `references/rust-analyzer/Cargo.toml:9` (`MIT OR Apache-2.0`) | same line |
| `references/async-lsp` | `e3d479d` | `references/async-lsp/Cargo.toml:2-3` (`async-lsp 0.2.4`) | `references/async-lsp/Cargo.toml:8` |
| `references/lsp-types` | `5d5f59f` (2023-07-22) | `references/lsp-types/Cargo.toml:2-3` (`0.94.0`) | `references/lsp-types/Cargo.toml:15` (MIT) |
| `references/tower-lsp` | `a6ab04d` | `references/tower-lsp/Cargo.toml:2-3` (`tower-lsp-server 0.24.0-rc.1`) | `references/tower-lsp/Cargo.toml:6` |
| `references/wasmtime` | `5c78a79` | `references/wasmtime/Cargo.toml:228` (`53.0.0-dev`, unreleased) | `references/wasmtime/Cargo.toml:6` (`Apache-2.0 WITH LLVM-exception`) |
| `references/extism` | `1a5bde1` | version replaced by CI: `references/extism/Cargo.toml:12` | `references/extism/Cargo.toml:9` (BSD-3-Clause) |
| `references/salsa` | `acefe3f` | `references/salsa/Cargo.toml:2-3` (`0.28.7`, "experimental" `:9`) | workspace package (see §4) |

## 1. LSP client architecture: async-lsp vs tower-lsp vs rust-analyzer's own

### 1.1 Comparison table

| Dimension | `async-lsp` 0.2.4 (client-capable) | `tower-lsp-server` 0.24.0-rc.1 (server-only) | RA `lsp-server` (sync server scaffold) |
|---|---|---|---|
| Role | Both sides: `MainLoop::new_client` / `new_server` `[verified]` `references/async-lsp/src/lib.rs:488-500` | Server trait only: `LanguageServer` with `async fn(&self,…)` `[verified]` `references/tower-lsp/src/server.rs:138`, `references/tower-lsp/README.md:41-47` | Server only: “synchronous crossbeam-channel based API” `[verified]` `references/rust-analyzer/lib/lsp-server/src/lib.rs:1-3` |
| Transport | Generic `AsyncBufRead/AsyncWrite`; `run` or `run_buffered` `[verified]` `references/async-lsp/src/lib.rs:515-545`. Child pipes = `tokio::process` (example) `[verified]` `references/async-lsp/examples/client_builder.rs:79-92` | Framed stdio or TCP via `Server::serve` `[verified]` `references/tower-lsp/src/transport.rs:104-128`, `references/tower-lsp/src/codec.rs:100-113` | `Connection::stdio/connect/listen/memory` over crossbeam channels `[verified]` `references/rust-analyzer/lib/lsp-server/src/lib.rs:36-73`; stdio threads use rendezvous `bounded(0)` channels `[verified]` `references/rust-analyzer/lib/lsp-server/src/stdio.rs:13-15,32` |
| Framing | Strict `Content-Length: N\r\n\r\n`, header split on `": "` `[verified]` `references/async-lsp/src/lib.rs:418-449`; write at `:453-463` | `httparse`-based codec, `ParseError::{Body,Headers,MissingContentLength,…}` `[verified]` `references/tower-lsp/src/codec.rs:21-38,170-189` | `Message::read/write` with `Content-Length` `[verified]` `references/rust-analyzer/lib/lsp-server/src/msg.rs:172-200,265-299` |
| Request correlation (outgoing) | `HashMap<RequestId,oneshot>` + `i32` counter assigned in-loop `[verified]` `references/async-lsp/src/lib.rs:466-472,618-622`; response dispatch removes entry `:603-608`. No timeout API seen in `MainLoop` `[verified by reading :466-631]` | Server→client requests tracked in `Pending(DashMap<Id,Vec<oneshot>>)` FIFO, ids *must be unique* `[verified]` `references/tower-lsp/src/service/client/pending.rs:12-63` — this is the half hostile to a *client* reuse | `ReqQueue::{Incoming,Outgoing}` with `next_id: i32` `[verified]` `references/rust-analyzer/lib/lsp-server/src/req_queue.rs:27-36,66-81` |
| Cancellation | Incoming-side only: `Concurrency` middleware aborts the *hosted service's* handler on `$/cancelRequest` `[verified]` `references/async-lsp/src/concurrency.rs:1-8,150-164`. Dropping an outgoing future does **not** emit `$/cancelRequest` (no such code in `PeerSocketRequestFuture`) `[verified]` `references/async-lsp/src/lib.rs:768-785` | Incoming-side only: `Pending::execute/cancel` aborts handler futures `[verified]` `references/tower-lsp/src/service/pending.rs:23-67`; wired at `references/tower-lsp/src/server.rs:72-74` | Incoming-side: `Incoming::cancel` completes entry + returns `RequestCanceled` `[verified]` `references/rust-analyzer/lib/lsp-server/src/req_queue.rs:43-51`; RA then relies on salsa cooperative cancellation (§2.3) |
| Concurrency / ordering | Requests: `FuturesUnordered` tasks `[verified]` `references/async-lsp/src/lib.rs:472,599-601`. Notifications: synchronous, in-order, `&mut self` `[verified]` `references/async-lsp/src/lib.rs:169-191`, `references/async-lsp/README.md:18-20` | `buffer_unordered(max_concurrency=4)`, queue `100` `[verified]` `references/tower-lsp/src/transport.rs:24-25,119-123`; trait methods are `async fn(&self)` so notifications share the async path `[verified]` `references/tower-lsp/src/server.rs:138,198` | Single main-loop thread `select!` over channels `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/main_loop.rs:274-313`; reads on threadpool snapshots (§2) |
| Lifecycle gate | Optional `Lifecycle` layer for *servers* `[verified]` `references/async-lsp/src/server.rs:36-43,58-104` — as client we do **not** layer it; not needed because we only send | Built-in `ServerState` atomic `Uninitialized→Initialized→ShutDown→Exited` `[verified]` `references/tower-lsp/src/service/state.rs:9-20`; `poll_ready` pends while `Initializing` `[verified]` `references/tower-lsp/src/service.rs:132-138` | `initialize_start/_finish` handshake helpers `[verified]` `references/rust-analyzer/lib/lsp-server/src/lib.rs:116-208`; RA sequence in `references/rust-analyzer/crates/rust-analyzer/src/session.rs:44-142` |
| Position encoding | None — types only from `lsp-types` `[verified]` §1.3. Example client never sets `positionEncodings` `[verified]` `references/async-lsp/examples/client_builder.rs:96-109` (⇒ utf-16 default) | None — types only from `gen-lsp-types 0.11` `[verified]` `references/tower-lsp/Cargo.toml:32` | Server negotiates utf-8 > utf-32 > utf-16 `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/lsp/capabilities.rs:292-308`; conversion via wide-char line index (see §1.3) |
| Document sync | None — typed `DidOpen/DidChange` notify wrappers only (omni-trait) `[verified]` `references/async-lsp/src/omni_trait.rs:130-134,236-325` | None — `did_change(&self,…)` default no-op `[verified]` `references/tower-lsp/src/server.rs:198` | Server-side apply only: `apply_document_changes(negotiated_encoding,…)` `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/handlers/notification.rs:105-135` |
| Testing | Mock client+server over `tokio::io::duplex(64KiB)` `[verified]` `references/async-lsp/tests/unit_test.rs:19,29-110`; real-RA example is `#[ignore]`d `[verified]` `references/async-lsp/examples/client_builder.rs:173-177` | Unit tests incl. `cancels_pending_requests` `[verified]` `references/tower-lsp/src/service.rs:405-430` | `Connection::memory()` + fixture projects in slow tests `[verified]` `references/rust-analyzer/crates/rust-analyzer/tests/slow-tests/support.rs:310-323` (§2.5) |

Reading guide: `async-lsp` is the only candidate that is *both* a client and async/tokio-native.
`tower-lsp-server`'s `Client` struct is the server→client callback half (e.g. `log_message`,
`show_message` in `references/tower-lsp/README.md:65-88`), not a supervisor for external servers.
RA `lsp-server` is blocking/sync: adopting it as client means a dedicated blocking thread pumping
crossbeam channels into tokio (extra hop, `bounded(0)` rendezvous in its stdio transport
`references/rust-analyzer/lib/lsp-server/src/stdio.rs:14-32`) for no client features.

### 1.2 What async-lsp gives us for free (client mode)

- Typed request/notification surface via `LanguageClient` omni-trait on `ServerSocket`
  (`initialize`, `did_open`, `hover`, …) `[verified]` `references/async-lsp/src/lib.rs:714-722`,
  `references/async-lsp/src/omni_trait.rs:236-325`; builder form uses `Router` + optional layers
  `[verified]` `references/async-lsp/examples/client_builder.rs:39-71` (layers: `Tracing`,
  `CatchUnwind`, `Concurrency` — the last is for *incoming* requests, ignore for pure client use).
- Backpressure preference in the loop: outgoing > internal events > incoming, so a flooding
  server cannot starve our sends `[verified]` `references/async-lsp/src/lib.rs:544-568`.
- `Error::Response(ResponseError)` distinguishable from transport errors, incl. `CONTENT_MODIFIED`
  retry pattern against real rust-analyzer `[verified]` `references/async-lsp/examples/client_builder.rs:134-154`.
- Server-initiated requests (e.g. `workspace/configuration`, `window/workDoneProgress/create`)
  arrive as incoming requests to our `Router`; unhandled request ⇒ `METHOD_NOT_FOUND`, unhandled
  non-`$/` notification ⇒ loop-breaking `Error::Routing` `[verified]`
  `references/async-lsp/src/router.rs:48-80`. We must register handlers for every server→client
  method we advertise support for, or deliberately not advertise it.

### 1.3 Position encoding and document sync (implement ourselves)

Neither framework converts positions. The type layer says: offset meaning is the negotiated
`PositionEncodingKind`; utf-16 is the mandatory default `[verified]`
`references/lsp-types/src/lib.rs:228-246,298-320,1858-1868` (clone is 0.94.0; same concepts in the
0.95 line async-lsp resolves — re-verify at pin time, §6). Negotiated kinds exist:
`TextDocumentSyncKind::{NONE=0,FULL=1,INCREMENTAL=2}` `[verified]`
`references/lsp-types/src/lib.rs:1708-1724`; change params carry the *post-change* version and a
`Vec<TextDocumentContentChangeEvent{range?,range_length?,text}>` `[verified]`
`references/lsp-types/src/lib.rs:2188-2216`.

Pattern worth copying from RA (server side, inverted for us): a per-line index that stores only
non-ASCII “wide chars” and converts utf-8↔utf-16/32 by adjusting with their widths `[verified]`
`references/rust-analyzer/lib/line-index/src/lib.rs:21-38,83-103,146-178`. In scode this belongs in
`scode-doc` (PRD 030 already assigns line index + UTF-16 there), *not* a new `line-index` dependency:
`scode-lsp::positions` converts at the boundary only, per negotiated encoding cached at `initialize`.

Document sync decision `[proposed]`, extending PRD 060 §5: `scode-lsp::sync` owns
`didOpen/didChange/didClose` versioning and debounce (75 ms typing / flush-on-save / full-text
fallback >200 changes or `FULL` servers). No candidate crate does this; RA validates little on
receive (it overwrites stored version unconditionally `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/handlers/notification.rs:116-125`) — as client we
must be stricter: never send a change for a closed doc, versions strictly monotonic per doc.

### 1.4 Gaps / risks in async-lsp that the spike must close

| # | Gap `[verified]` | Impact on scode | Spike gate / mitigation `[proposed]` |
|---|---|---|---|
| G1 | Internal channel is `mpsc::unbounded()` (`PeerSocket.tx`) `[verified]` `references/async-lsp/src/lib.rs:502-513,724-737` | PRD 060 wants bounded notification queue (512) + coalescing; a typing burst or diagnostics flood grows memory until the loop drains | Bound *before* `ServerSocket::notify` in supervisor (tokio mpsc 512 + didChange coalescer). Test: mock server that stalls reads; assert queue length cap + drop-oldest diagnostics. |
| G2 | Frame read does `vec![0u8; content_len]` from the peer header with no cap `[verified]` `references/async-lsp/src/lib.rs:436-446` | Buggy/hostile language server can force huge allocation in the editor process (PRD 110 threat model) | Test: scripted server sends `Content-Length: 2000000000` then stalls. If RSS spikes, shipping requires either a patched fork or our own `MainLoop` framing (design = RA `ReqQueue` semantics, §1.1). No silent ship. |
| G3 | No outgoing timeout; dropping the request future leaves the `outgoing` map entry until a response arrives `[verified]` `references/async-lsp/src/lib.rs:603-608,768-785` | Slow servers leak entries; PRD 060 timeouts (10 s request / 2 s shutdown) unenforceable inside the crate | Supervisor owns `(request_id → token, rev, deadline)`; on timeout/cancel: send `$/cancelRequest`, drop result, mark rev stale. Entries still accumulate in-crate until reply — test with a never-replying mock server ×10k requests; if growth unbounded, own transport. |
| G4 | `Concurrency` cancellation is incoming-only `[verified]` `references/async-lsp/src/concurrency.rs:150-164` | Easy to believe cancellation is “handled” — it is not, for our outgoing hover/completion | Implement send-cancel in supervisor (see G3). Retry once on `-32801 ContentModified` with fresh rev, mirroring the RA example loop `[verified]` `references/async-lsp/examples/client_builder.rs:148-154`. |
| G5 | `stdio` feature is unix-only own-stdin/stdout pipes (`#[cfg(all(feature="stdio", unix))]`) `[verified]` `references/async-lsp/src/lib.rs:122-124`, `references/async-lsp/src/stdio.rs:70-97` | Useless for spawning children on Windows; pulls `rustix` | Use `tokio::process::Command` piped stdio (example pattern `:79-92`); disable `stdio` + `client-monitor` features (§5). |
| G6 | Outgoing ids are plain `i32` counter `[verified]` `references/async-lsp/src/lib.rs:470,619-621` | Overflow after 2³¹ requests — unrealistic, but debug-build overflow panics | Accept; note in code. Reset by restarting the server connection (supervisor already restarts). |

RA/tower framing has analogous uncapped-length reads (RA `read_msg_text` `[verified]`
`references/rust-analyzer/lib/lsp-server/src/msg.rs:265-299`; tower codec waits for `content_len`
bytes `[verified]` `references/tower-lsp/src/codec.rs:170-189`) — “everybody does it” is not a
mitigation for an editor hosting arbitrary servers; hence gate G2 applies whichever transport wins.

### 1.5 Recommendation for `scode-lsp`: depend vs implement

| Depend on | Implement in scode |
|---|---|
| `async-lsp` client `MainLoop`+`Router`+omni-trait (framing/correlation/dispatch) `[proposed]` | `server` supervisor: spawn (no shell), stderr ring buffer, `initialize` timeout 10 s, shutdown 2 s→kill, restart backoff 250 ms→4 s ×5 (PRD 060 §4) |
| `lsp-types` 0.95 line (one type crate workspace-wide) `[proposed]` | `sync`: mirror versions, debounce/coalesce, incremental-vs-full by negotiated `TextDocumentSyncKind` + change budget |
| `tokio` process/time/sync `[proposed]` | `positions`: utf-8↔utf-16↔byte via `scode-doc` line index; negotiate `[utf-8, utf-16]` preference, cache result |
|  | `router`: language→server(s), capability cache, per-server circuit breaker (3 failures/60 s ⇒ degraded) |
|  | outgoing cancel/timeout/stale-drop (`(editor_request_id, doc_rev)` checked before `present*`) |
|  | server→client handlers we advertise: `workspace/configuration` (scoped, read-only), `window/workDoneProgress/*`, `client/registerCapability` (reject or minimal), `workspace/applyEdit` → plan-only, never direct apply |

Fallback trigger (own transport, ~the `MainLoop`+`ReqQueue` shape): fail any of G1–G3 spike gates.
Design references if triggered: RA `ReqQueue` `[verified]`
`references/rust-analyzer/lib/lsp-server/src/req_queue.rs:5-25` + async-lsp biased loop
`references/async-lsp/src/lib.rs:544-568`, plus a hard frame cap (proposed 64 MiB; above ⇒ kill server).

## 2. rust-analyzer: lifecycle, debounce, cancellation, supervision, memory, fixtures

RA is the most instructive *server* we will talk to, and a poor client template. License is not a
barrier `[verified]` MIT-or-Apache-2.0 `references/rust-analyzer/Cargo.toml:9` (brief's “no GPL”
note confirmed).

### 2.1 Lifecycle (copy the shape, invert the roles)

`bin/main`: server runs on a dedicated latency-sensitive thread with enlarged stack, global rayon
pool `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/bin/main.rs:61-69,184-198`.
`session::run_session`: `initialize_start` → build `Config` → `initialize_finish` (waits for
`initialized`) → `main_loop`, joining IO threads to surface transport errors `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/session.rs:37-52,125-142,162-169`.
Inverted for scode supervisor: spawn → send `initialize` (10 s timeout) → cache
`serverCapabilities`+negotiated encoding+sync kind → send `initialized` → `Ready`; any EOF/error ⇒
`Degraded` → backoff restart. RA has **no** supervisor/backoff for itself — that is the client's
job; do not look for it here.

### 2.2 Main loop, coalescing and debounce (copy these numbers as starting points)

- One thread `select!`s inbox + task pools + vfs + flycheck + test + discover + fetch channels
  `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/main_loop.rs:274-313`.
- Same-channel bursts are coalesced for up to **50 ms** per turn (tasks, vfs, flycheck, deferred)
  `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/main_loop.rs:331-351,443-494`.
- Workspace fetch is a single-item op queue debounced by resetting a **100 ms** timer
  `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/global_state.rs:729-739`.
- Flycheck restart debounce: wait 50 ms windows, keep only the *last* restart params `[verified]`
  `references/rust-analyzer/crates/rust-analyzer/src/flycheck.rs:596-620`.
- `OpQueue`: `request_op` replaces pending; `should_start_op` refuses while one is in progress
  `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/op_queue.rs:26-76` — exactly the
  newest-wins primitive for scode diagnostics-refresh and `didChange` flush.

`[proposed]` transfer: diagnostics batch coalesce 50 ms, `didChange` debounce 75 ms (PRD 060 §5
keeps its numbers; RA's 50/100 ms validate the order of magnitude — `[claim]` as tuning guidance,
not as our budget evidence).

### 2.3 Cancellation and snapshots (the core pattern)

Requests run against an immutable `GlobalStateSnapshot` (`Arc`s + `Analysis` handle) `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/global_state.rs:211-228,566-580`.
Dispatch splits: `on_sync` (latency-sensitive, main thread, `catch_unwind`), `on` (threadpool on
snapshot), `on_sync_mut` (state-changing) `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/handlers/dispatch.rs:22-35,72-128`.
Cancellation is cooperative via salsa: `process_changes` triggers cancellation on a 1-thread pool
*in parallel* with preparing changes `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/global_state.rs:249,354-361`; cancelled handlers
unwind (`Cancelled`) and either return `ContentModified` or `Task::Retry` if not completed `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/handlers/dispatch.rs:255-273,321-381`,
`references/rust-analyzer/crates/rust-analyzer/src/main_loop.rs:863-868`.

`[proposed]` client inversion: capture `(doc_rev, snapshot_range)` at send; on response, drop if
rev moved or request was cancelled/superseded (hover/completion coalescing); on `-32801`, retry
once with fresh rev. RA's `handle_cancel` → `req_queue.incoming.cancel` `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/handlers/notification.rs:32-39` is the *receiving*
end of the `$/cancelRequest` our supervisor must send.

### 2.4 Memory and quiescence

GC is triggered when cache priming ends and at quiescence `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/main_loop.rs:394-396` (and `:586` region);
there is an explicit `memoryUsage` request + per-query memory accounting `[verified]`
`references/rust-analyzer/crates/rust-analyzer/src/handlers/request.rs:128-129`,
`references/rust-analyzer/crates/ide-db/src/apply_change.rs:23-57`. Diagnostics are cleared per-file
on delete/close `[verified]` `references/rust-analyzer/crates/rust-analyzer/src/global_state.rs:408-411`,
`references/rust-analyzer/crates/rust-analyzer/src/handlers/notification.rs:137-160`.
`[proposed]` scode copy: clear a server's diagnostics + semantic-token-adjacent caches on restart
and on `didClose`; expose `scode-lsp` client RSS (own structures only — server RSS is the OS's
business) in the server-details sheet. Never clone a document to read a line (PRD 100 §7).

### 2.5 Fixtures / slow tests (copy the harness idea)

Slow tests build a temp project from inline fixtures (sysroot/proc-macro/cargo-check disabled by
default to keep tests fast) `[verified]`
`references/rust-analyzer/crates/rust-analyzer/tests/slow-tests/support.rs:38-60,181-203`, wire
client/server with `Connection::memory()` on a worker thread `[verified]`
`references/rust-analyzer/crates/rust-analyzer/tests/slow-tests/support.rs:304-323`, and assert on
JSON responses (`send_request`/`find_mismatch`) `[verified]` `:340-356`. Full suite is opt-in via
`RUN_SLOW_TESTS=1 cargo test` `[verified]`
`references/rust-analyzer/docs/book/src/contributing/README.md:67`.
`[proposed]` scode equivalent: scriptable mock server (async-lsp `Router` over tokio duplex, cf.
`references/async-lsp/tests/unit_test.rs:91-110`) for PR-gating tests; real RA/tsserver fixtures
nightly only (PRD 060 §11 already says this).

### 2.6 What *not* to copy

Sync crossbeam design (blocking `initialize_start` recv loops `[verified]`
`references/rust-analyzer/lib/lsp-server/src/lib.rs:149-191`), salsa-coupled cancellation
(§4), and server-internal concerns (project loading, flycheck, proc-macros) — none exist in a client.

## 3. wasmtime vs extism for `scode-ext`

### 3.1 Head-to-head

| Dimension | wasmtime (direct) | extism (crate on wasmtime) |
|---|---|---|
| Engine version evidence | Local clone `53.0.0-dev` `[verified]` `references/wasmtime/Cargo.toml:228` — **dev, not a pin candidate** | Pins `wasmtime =50.0.4` curated features, `wasmtime-wasi 50.0.4 ["p1"]` `[verified]` `references/extism/runtime/Cargo.toml:12-24` |
| Component model | First-class: `Component::new` `[verified]` `references/wasmtime/crates/wasmtime/src/runtime/component/component.rs:61,190`; `bindgen!` host traits `[verified]` `references/wasmtime/examples/component/main.rs:2-20,47-53`; WASI p2 needs `component-model+async` `[verified]` `references/wasmtime/crates/wasi/Cargo.toml:69-77` | **Core modules only**: `BTreeMap<String,Module>`, `Module::new` per manifest entry `[verified]` `references/extism/runtime/src/plugin.rs:43-49,80-85`, `references/extism/runtime/src/manifest.rs:28-110` (no `Component` in runtime sources `[verified by grep]`) |
| Guest ABI | WIT/component (our choice, PRD 070 §4) or core module — embedder decides | Fixed PDK: `extism:host/env` + `extism:host/user`, i64 memory-offset handles `[verified]` `references/extism/runtime/src/plugin.rs:13-14`, `references/extism/runtime/src/pdk.rs:20-56`, `references/extism/runtime/src/current_plugin.rs:80-114` |
| Fuel | `Config::consume_fuel` `[verified]` `references/wasmtime/crates/wasmtime/src/config.rs:662-665`; `Store::set_fuel` `[verified]` `references/wasmtime/crates/wasmtime/src/runtime/store.rs:1118-1119`; examples `[verified]` `references/wasmtime/examples/fuel.rs:8-14` | `with_fuel_limit` / `with_initialization_fuel_limit` `[verified]` `references/extism/runtime/src/plugin_builder.rs:175-192`; applied per call `[verified]` `references/extism/runtime/src/plugin.rs:1229-1237` |
| Epoch / wall-clock kill | `Config::epoch_interruption` `[verified]` `references/wasmtime/crates/wasmtime/src/config.rs:807-810`; `Store::set_epoch_deadline` `[verified]` `references/wasmtime/crates/wasmtime/src/runtime/store.rs:1193-1194`; guide notes epoch ≫ fuel speed (2–3× `[claim]`) and bulk-op caveat `[verified]` `references/wasmtime/crates/wasmtime/src/config.rs:746-810` | Always-on epoch `[verified]` `references/extism/runtime/src/plugin.rs:58-66`; global timer thread `increment_epoch` on timeout/cancel `[verified]` `references/extism/runtime/src/timer.rs:49-79,101-130`; per-call `epoch_deadline_trap()+set_epoch_deadline(1)` `[verified]` `references/extism/runtime/src/plugin.rs:950-951` |
| Memory limits | `ResourceLimiter` trait `[verified]` `references/wasmtime/crates/wasmtime/src/runtime/limits.rs:32,69-74`; `StoreLimitsBuilder::memory_size` `:243-254` | Manifest `max_pages` `[verified]` `references/extism/manifest/src/lib.rs:7-23`; own `MemoryLimiter` (bytes_left, `oom` trap) `[verified]` `references/extism/runtime/src/current_plugin.rs:26-57` |
| Cold start | Split compile vs deserialize: `Engine::precompile_module/component`, `detect_precompiled` `[verified]` `references/wasmtime/crates/wasmtime/src/engine.rs:301-324,726-745`. **No numbers in this audit** `[no measurement]` | Split is the product: `CompiledPlugin::new` vs `Plugin::new_from_compiled` `[verified]` `references/extism/runtime/src/plugin.rs:51-93`; benches separate create/compile/instantiate/cache-off `[verified]` `references/extism/runtime/benches/bench.rs:26-75`. **No numbers quoted** `[no measurement]` |
| Embedding API | You own `Engine/Store/Linker`, limiter, epoch ticker, bindgen glue `[verified]` `references/wasmtime/examples/component/main.rs:38-56` | `PluginBuilder` hides Store/Linker `[verified]` `references/extism/runtime/src/plugin_builder.rs:60-226`; cost: raw `*mut Store/Linker` in `CurrentPlugin` `[verified]` `references/extism/runtime/src/current_plugin.rs:13-14` |
| Defaults we must turn off | Default features are a kitchen sink (gc×3, wat, profiling, coredump, threads, pooling, …) `[verified]` `references/wasmtime/crates/wasmtime/Cargo.toml:130-161`; disabling cuts binary size `[claim, same file :130-132]` | Defaults add `http`, `register-http` (download wasm via ureq), `register-filesystem`, `wasmtime-default-features` `[verified]` `references/extism/runtime/Cargo.toml:44-56` — network/file loading must be off for scode (PRD 070 §4) |
| Manifest / ambient authority | None built in — we define `scode.json`→capability checks | Manifest carries `allowed_hosts`, `allowed_paths` (WASI mounts), `timeout_ms` `[verified]` `references/extism/manifest/src/lib.rs:256-287` — broader than PRD 070 v1 (no fs/net) |
| License | Apache-2.0 WITH LLVM-exception `[verified]` `references/wasmtime/Cargo.toml:6` | BSD-3-Clause `[verified]` `references/extism/Cargo.toml:9` |

### 3.2 Decision `[proposed]`

Use **wasmtime directly** in the separate `scode-ext-host` process, component-model guest
(`wasm32-wasip2`, WIT mirroring PRD 070 §4 namespaces), sync stores (no async WASI needed for v1
host calls):

- one `Engine` per host process; `Engine::precompile_component` at install time, deserialize on
  activation (cold path never JIT-compiles untrusted bytes in the editor session);
- per-extension `Store` + `StoreLimitsBuilder::memory_size(64 MiB).instances(1).memories(1).tables(1)`;
- `consume_fuel(true)` + `set_fuel(50_000_000)` per host call **and** epoch deadline as wall-clock
  belt-and-braces on a ticker thread borrowed from extism's timer design `[verified]`
  `references/extism/runtime/src/timer.rs:49-130` (fuel alone doesn't bound a blocked host call;
  epoch alone is non-deterministic — `references/wasmtime/crates/wasmtime/src/config.rs:782-810`);
- no `wat` feature (binary components only), no HTTP anywhere, WASI p2 context with **no preopens,
  no inherited stdio/env** (guests that import only `scode:*` need no WASI at all).

Copy from extism, don't depend on it: compile-once/instantiate-many split, fuel-per-call +
separate initialization fuel, limiter reset per call. Revisit extism-the-crate only if the M4
component-bindgen spike (PRD 070 §13) fails its gate: guest builds in <1 command, host glue
<500 lines/namespace, cold activation inside S8 budget.

### 3.3 How to measure S8 (PRD 100 §2 extension rows are all `[proposed]` today)

Protocol `[proposed]` (each row: ≥30 runs, p50/p95/p99, machine+build recorded per PRD 100 §4
schema; fixture = `todo-highlight` acceptance extension, PRD 070 §9):

1. `ls -l` + `cargo bloat` (or equivalent size report) on `scode-ext-host` for feature sets:
   default vs proposed-minimal (§5). Budget gate: host binary reported, no silent creep >10%.
2. Cold host start: process spawn → first `activate` returns, split into
   engine-new / component-deserialize / instantiate / first-host-call timings
   (upstream bench shapes: wasmtime `benches/instantiation.rs`, `benches/call.rs`;
   extism `create_plugin*` benches §6).
3. RPC round-trip: in-process loopback host-call latency p95 (target ≤2 ms, PRD 070 §8).
4. Limits: infinite-loop fixture stopped by fuel and by epoch (stop latency ≤50 ms);
   memory-grow fixture trapped at 64 MiB; 10 extensions/5 active RSS delta ≤64 MB.
5. Kill/restart: kill host mid-call ⇒ core re-activates extensions ≤1 s, decorations restored.

`[no measurement]` — none of these numbers exist yet; upstream bench *files* prove measurability,
not values.

## 4. Salsa: worth it for mirror / search / diagnostics?

### 4.1 What it is `[verified]`

On-demand memoized pure queries over inputs/tracked/interned structs + accumulators for auxiliary
outputs like diagnostics `[verified]` `references/salsa/src/lib.rs:3-12,192-206`;
`references/salsa/README.md:20-31`. Backdating (equal re-execution result ⇒ dependents not
invalidated) `[verified]` `references/salsa/src/lib.rs:156-160`. Cancellation: starting a write
cancels running queries; `trigger_cancellation` may **block/deadlock if a snapshot is held by the
calling thread** `[verified]` `references/salsa/src/database.rs:59-83`.

### 4.2 Cost `[verified]`

- Surface: ~15k lines in `references/salsa/src/` (wc) + proc-macros; mandatory deps include
  boxcar/crossbeam/hashbrown/hashlink/intrusive-collections/parking_lot/portable-atomic/rustc-hash/
  smallvec/thin-vec `[verified]` `references/salsa/Cargo.toml:20-36`.
- Defaults pull `salsa_unstable, rayon, macros, inventory, accumulator` `[verified]`
  `references/salsa/Cargo.toml:56-57`; `salsa_unstable` is marked “remove before 1.0” `:72-73` —
  pre-1.0 churn is explicit. RA nonetheless pins `0.28.6` with `default-features=false` +
  `rayon,salsa_unstable,macros,inventory,triomphe` `[verified]`
  `references/rust-analyzer/Cargo.toml:127-133` — i.e. even RA strips it, and still eats unstable.
- Lifetime tax: getters borrow `&Db`; setters need `&mut Db` new revision — results cannot overlap
  a write `[verified]` `references/salsa/src/lib.rs:49-58`. Memos retain one result per key until
  eviction/GC `[verified]` `references/salsa/src/lib.rs:162-167` (RA needs explicit GC calls, §2.4).

### 4.3 Fit for scode's three jobs

| Job (PRD) | Shape | Salsa fit |
|---|---|---|
| Document mirror (`scode-doc`, PRD 030 §4) | Linear authoritative revision stream; invariant mirror==Editor after every drain | Poor: no derived graph to memoize; revision counter + dirty flags already exact. Extra `Db` borrow discipline fights the tokio/engine handoff. |
| Diagnostics (`scode-lsp`, PRD 060 §6) | Push notifications, latest-per-(doc,server), version-filtered | Poor: diagnostics are *inputs* from servers, not pure recomputation; merge/coalesce is a queue problem (§2.2), salsa accumulators `[verified]` `references/salsa/src/lib.rs:194-206` solve a different (producer-side) problem. |
| Workspace search (`scode-search`) | Streaming, cancellable, file-boundary checks | Poor: results are consumed incrementally and discarded; memo reuse ≈0 across queries. |
| (Future) syntax-derived symbols/folding (`scode-syntax`) | Potentially pure tree→symbols→folds layers | The only plausible home — see gates below. |

Adopt gates `[proposed]` — all must hold, measured on the 10k-line fixture (PRD 100 §2):
(a) a derived layer recomputes ≥3× per keystroke burst in profiling;
(b) recompute p95 >20 ms after a 1-char edit with tree-sitter incremental parse already on;
(c) a hand-rolled revision cache prototype still misses >50%;
(d) we accept `default-features=false` + `salsa_unstable` churn and pin macros+runtime together
(`=0.28.x` interlock `[verified]` `references/salsa/Cargo.toml:75-80`).
Until then: manual `Revision` + per-derivation dirty flags. RA's success with salsa `[claim]`
(everything in §2) is evidence for a language-analysis server, not for an editor client mirror.

## 5. Exact crates / versions / features; avoid list

### 5.1 `scode-lsp` `[proposed]` (pin exact; commit lockfile)

```toml
async-lsp = { version = "=0.2.4", default-features = false,
              features = ["omni-trait", "tokio", "tracing"] }
lsp-types = "=0.95.1"   # resolved by async-lsp's lock [verified below]; no "proposed" feature
tokio = { version = "1", features = ["rt-multi-thread", "process", "io-util", "sync", "time", "macros"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
tracing = "0.1"
```

Evidence: `async-lsp 0.2.4` + features/defaults `[verified]` `references/async-lsp/Cargo.toml:2-30`;
its `lsp-types = "0.95.0"` requirement `:69` resolves to `0.95.1` in its lock `[verified]`
`references/async-lsp/Cargo.lock:621-624`. **Discrepancy flagged:** the locally cloned
`lsp-types` is `0.94.0` (2023) `[verified]` `references/lsp-types/Cargo.toml:3` — type citations
above are from 0.94; first spike task is diffing the 0.95.1 API used (request/notification traits
`references/lsp-types/src/request.rs:5-10`, `references/lsp-types/src/notification.rs:5-9` in the
clone) before freezing the pin. `tokio` feature list mirrors async-lsp's own dev-deps needs
`references/async-lsp/Cargo.toml:85` plus `process` for spawning (example pattern §1.2).
Deliberately off: `client-monitor` (server-only process monitor `[verified]`
`references/async-lsp/src/client_monitor.rs:1-3`), `stdio` (G5, §1.4), `forward`.

### 5.2 `scode-ext` `[proposed]`

```toml
wasmtime = { version = "=50.0.4", default-features = false, features = [
  "anyhow", "cache", "cranelift", "component-model", "parallel-compilation", "runtime", "std",
] }
wasmtime-wasi = { version = "=50.0.4", default-features = false, features = ["p2"] }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
```

Rationale/evidence: `50.0.4` is the newest wasmtime line *proven resolvable in-tree* by extism's
curated feature list `[verified]` `references/extism/runtime/Cargo.toml:12-24`; the audited
wasmtime source is `53.0.0-dev` `[verified]` `references/wasmtime/Cargo.toml:228`, so **spike task:
re-verify every §3 API line against the pinned 50.x sources/docs before merging** (feature names
`component-model`, `cranelift`, `runtime` exist in the audited tree `[verified]`
`references/wasmtime/crates/wasmtime/Cargo.toml:133-161,169-173`). Runtime MessagePack RPC
(PRD 070 §4) crate (`rmp-serde` or equiv.) is `[proposed]`-to-pin at spike — not audited here,
no version asserted. Guest-side `wit-bindgen` likewise unaudited `[no measurement]`; pin at spike.

### 5.3 Avoid list

| Crate | Why |
|---|---|
| `tower-lsp-server` (`=0.24.0-rc.1`) `[verified]` `references/tower-lsp/Cargo.toml:2-3` | Server trait, not client; rc version; pulls `gen-lsp-types` type universe (`:32`) incompatible with `lsp-types` — mixing both splits every signature. |
| `lsp-server` (RA, crates.io `0.7.9` / in-tree `0.10.0`) `[verified]` `references/rust-analyzer/lib/lsp-server/Cargo.toml:2-3` | Sync blocking scaffold for servers; as client it forces a pump thread + rendezvous channels. Keep as design reference only (§1.5 fallback). |
| `gen-lsp-types` + `lsp-types` together | Two near-duplicate type crates (tower/RA use gen `[verified]` `references/tower-lsp/Cargo.toml:32`, `references/rust-analyzer/crates/rust-analyzer/Cargo.toml:32`; async-lsp uses lsp-types). Pick one line: lsp-types (§5.1). |
| `async-lsp` default features | `client-monitor`/`stdio` are server/unix-stdio-only (G5) and pull `rustix`/`waitpid-any` `[verified]` `references/async-lsp/Cargo.toml:26-28`. |
| `extism` (any version) for v1 | Core-PDK ABI mismatch (§3.1), HTTP/file registration defaults `[verified]` `references/extism/runtime/Cargo.toml:44-56`, global timer singleton + `atexit` `[verified]` `references/extism/runtime/src/timer.rs:23-32,138-141` fights per-window host processes. |
| `wasmtime` default features | Kitchen sink `[verified]` `references/wasmtime/crates/wasmtime/Cargo.toml:134-161`: drop `wat` (text modules), `profiling`, `coredump`, `demangle`, `addr2line`, `debug-builtins`, `gc-*`, `threads`, `stack-switching`, `pooling-allocator`, `component-model-async` until a bench demands them. |
| `salsa` (MVP) | §4 gates unmet; `salsa_unstable` pre-1.0 churn `[verified]` `references/salsa/Cargo.toml:72-73`. |
| `line-index` crate | RA's `references/rust-analyzer/lib/line-index/src/lib.rs:83-103` is a good *pattern*; scode-doc already owns the line index (PRD 030) — avoid a second source of truth. |

## 6. Test / benchmark commands per repo (no long runs performed)

`[verified]` commands exist as cited; `[no measurement]` — nothing below was run in this audit.

| Repo | Test (short) | Bench / run (short) |
|---|---|---|
| async-lsp | `cargo test` (unit_test needs `omni-trait,tokio` `[verified]` `references/async-lsp/Cargo.toml:52-54`; stdio test is `harness=false` `:56-59`) | `cargo bench --bench bench` — benches input/output notification + request throughput `[verified]` `references/async-lsp/benches/bench.rs:22-110`. Real-RA example: `cargo run --example client_builder` (needs `rust-analyzer` on PATH; its test twin is ignored `:173-177`) |
| lsp-types (clone 0.94) | `cargo test` (macro/METHOD checks in `references/lsp-types/src/request.rs` test module) | — (types only) |
| tower-lsp | `cargo test --all` `[verified]` `references/tower-lsp/CONTRIBUTING.md:44` | `cargo run --example stdio` (examples present: `stdio.rs`, `tcp.rs`, `websocket.rs` `[verified by ls]`; CONTRIBUTING's `--example server` `:45` appears stale vs the tree) |
| rust-analyzer | `cargo test -p lsp-server -p line-index` (targeted); full: `cargo test`, slow: `RUN_SLOW_TESTS=1 cargo test` `[verified]` `references/rust-analyzer/docs/book/src/contributing/README.md:64-67` | `cargo xtask` exists `[verified]` `references/rust-analyzer/xtask/src/main.rs:4`; integrated benches file `references/rust-analyzer/crates/rust-analyzer/src/integrated_benchmarks.rs` — do not run wholesale |
| wasmtime | `cargo test -p wasmtime --lib` shape `[verified]` `references/wasmtime/docs/contributing-testing.md:25-59` | `cargo bench --bench compile`, `--bench instantiation`, `--bench call` `[verified]` `references/wasmtime/benches/compile.rs:77-91`, `instantiation.rs:212-237`, `call.rs:11` (Criterion) |
| extism | `cargo test -p extism` (runtime tests `[verified]` `references/extism/runtime/src/tests/runtime.rs:1-20`) | `make bench` → `cargo criterion`‖`cargo bench` `[verified]` `references/extism/Makefile:38`; benches split create/compile/instantiate `[verified]` `references/extism/runtime/benches/bench.rs:26-75` |
| salsa | `just test` = `cargo test --workspace --all-targets --no-fail-fast` `[verified]` `references/salsa/justfile:2` | `cargo bench --bench query_fetch` (divan benches `[verified]` `references/salsa/benches/query_fetch.rs:14`) |

## 7. ADR / PRD changes — exact proposed text (not applied)

### 7.1 ADR-0004 (LSP) — amend Decision bullets

Replace the first bullet with:

```text
- `scode-lsp`: pure Rust, tokio runtime, stdio JSON-RPC via `async-lsp =0.2.4` (client
  `MainLoop`, features `omni-trait,tokio,tracing`) + `lsp-types` 0.95 line; one supervisor per
  server (spawn without shell, capability/encoding/sync cache, restart with backoff); doc sync,
  positions, routing, timeouts and outgoing `$/cancelRequest` are implemented in scode (the
  framework's cancellation is incoming-only). Frame-size cap and bounded-queue spike gates
  (research/rust-runtime-audit.md §1.4) must pass before this dependency is load-bearing;
  fallback is an in-house transport with the same ReqQueue semantics.
```

### 7.2 ADR-0005 (extensions) — amend Decision

Replace the wasmtime sentence in Consequences / add bullet:

```text
- E1 host is wasmtime used directly (component model, sync stores) in the separate
  `scode-ext-host` process; extism-the-crate is not adopted (its core-module PDK ABI and
  HTTP/file registration defaults conflict with capability-gated WIT, PRD 070 §4). Limits are
  enforced by fuel per call + epoch wall-clock deadline + `StoreLimits` memory cap; binary
  components only (no WAT). Design patterns (compile-once/instantiate-many, epoch timer thread)
  follow extism's runtime without depending on it.
```

### 7.3 PRD 060 §3 crate list — insert after the `scode-lsp::*` list

```text
- Framework: `async-lsp` client `MainLoop`/`Router` (framing, correlation, server→client
  dispatch) and `lsp-types`; everything stateful above (supervisor, sync debounce/versioning,
  router, positions, timeout/cancel-send, stale-drop by `(request_id, doc_rev)`) is ours.
  `tower-lsp-server` and RA `lsp-server` are rejected as clients (server-only / sync), see
  research/rust-runtime-audit.md §1.
```

### 7.4 PRD 070 §4 ABI — replace “Provisional ABI” bullet

```text
- ABI: wasmtime component model (WIT) generated with `bindgen!`, JSON payloads for v1
  (CBOR P1); guests target `wasm32-wasip2` but import only `scode:*` host interfaces — no
  filesystem/env/network/clock authority is granted (empty WASI context, no preopens).
  Host limits per store: fuel 50M/call, epoch deadline per call, linear memory 64 MiB
  (256 MiB max), 1 instance/memory/table. Compilation happens at install
  (`precompile_component`); activation deserializes.
```

### 7.5 PRD 100 §2 “Extensions (M4)” — append measurement protocol row text

```text
S8 protocol (research/rust-runtime-audit.md §3.3): report host binary size by feature set;
cold start split engine/deserialize/instantiate/first-call; RPC round-trip p95; fuel, epoch
and memory-limit stop latencies on loop/alloc fixtures; 10-ext/5-active RSS; kill→reactivate
time. All values `[measured]` with machine/build/fixture per §4 schema, ≥30 runs.
```

### 7.6 PRD 030 §3 crate-graph table — amend two Depends-on cells

```text
| `scode-lsp` | … | proto, doc (read-only), async-lsp, lsp-types, tokio | UI |
| `scode-ext` | … | proto, wasmtime, wasmtime-wasi (p2, empty ctx) | doc (snapshots only) |
```

And add to §12 invariants: “No core depends on salsa until the §4.3-style gates in
research/rust-runtime-audit.md pass with measurements.”

## 8. Open questions / disagreements preserved

1. **async-lsp G2 frame cap** decides depend-vs-implement; unresolved until spike (§1.4). Tower/RA
   framing is equally uncapped — disagreement with “just use a framework” is recorded, not averaged.
2. **`lsp-types` 0.94 clone vs 0.95.1 lock** (§5.1): citations from the clone may lag the pinned
   API (e.g. `Uri` vs `Url` churn visible in RA's gen-lsp-types usage `[verified]`
   `references/rust-analyzer/crates/rust-analyzer/tests/slow-tests/support.rs:11-13`).
3. **wasmtime 50.0.4 pin vs 53.0.0-dev audit** (§5.2): feature/API lines must be re-verified at pin.
4. **Component bindgen friction** (PRD 070 §13) remains the extism fallback trigger (§3.2);
   no spike result exists yet `[no measurement]`.
5. **Salsa for `scode-syntax`** is deferred, not rejected forever — gates in §4.3.

## 9. Sources (local, relative to repo root)

All claims cite `references/…` files read 2026-12-14 at the HEADs in §0, plus
`docs/prd/060-lsp.md`, `docs/prd/070-extensions.md`, `docs/prd/100-performance.md`,
`docs/prd/030-architecture.md`, `docs/adr/0003-rust-tsx-split.md`, `docs/adr/0004-lsp.md`,
`docs/adr/0005-extension-runtime.md`. No web sources, no builds, no bench runs:
every number above is either a cited upstream constant or labelled `[proposed]`/`[claim]`/`[no measurement]`.