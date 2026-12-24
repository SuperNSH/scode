//! The wasmtime component host (feature `wasm`): components only, an empty WASI context,
//! fuel + epoch + memory limits, and `scode:*` as the only imports a guest may have.
//!
//! Threads: this module starts none and owns no timer. Epoch deadlines are counted in engine
//! epoch ticks, and **the embedder bumps the epoch**: the `scode-ext-host` process runs one
//! ticker that calls [`Host::bump_epoch`] every `EPOCH_TICK_MS` while any call is in flight
//! and sleeps otherwise. Compilation is single-threaded (`parallel-compilation` is off).
//! Everything else in the crate stays 0 threads / 0 statics / 0 timers.

use std::time::{Duration, Instant};

use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use wasmtime::component::{HasSelf, Linker, ResourceTable};
use wasmtime::{Config, Engine, ResourceLimiter, Store, Trap};
use wasmtime_wasi::p2::add_to_linker_sync;
use wasmtime_wasi::{WasiCtx, WasiCtxBuilder, WasiCtxView, WasiView};

use crate::capability::{Capability, has};
use crate::runner::Fault;

#[allow(missing_docs)]
mod bindings {
    wasmtime::component::bindgen!({ world: "extension", path: "wit" });
}

use bindings::scode::host::host;
use bindings::{Extension, ExtensionPre};

/// The host's clock granularity: one epoch tick per millisecond, driven by the embedder.
pub const EPOCH_TICK_MS: u64 = 1;
/// Default linear memory cap in pages (64 MiB).
pub const DEFAULT_MEMORY_PAGES: u32 = 1024;
/// Maximum linear memory cap in pages (256 MiB).
pub const MAX_MEMORY_PAGES: u32 = 4096;
/// Page size in bytes.
pub const PAGE_BYTES: usize = 64 * 1024;
/// The only import namespace a guest may use.
pub const IMPORT_NAMESPACE: &str = "scode:";
/// The WASI namespace, resolved to the empty context only when [`Limits::empty_wasi`] is set.
pub const WASI_NAMESPACE: &str = "wasi:";
/// Fuel granted to instantiation (the data-segment initialisers run as guest code).
pub const INSTANTIATION_FUEL: u64 = 50_000_000;
/// Memories (one per core instance) one extension may hold; a further one is a `memory` fault.
pub const MAX_MEMORIES_PER_INSTANCE: usize = 64;
/// The `editor.read` operation name, which gets the longer deadline.
pub const OP_EDITOR_READ: &str = "editor.read";
/// Guest error text a refusal keeps, in bytes: a longer string is cut here and its real length
/// named, so a guest cannot make the host copy its whole linear memory into one error.
pub const MAX_GUEST_ERROR_BYTES: usize = 16 * 1024;

/// Limits for every instance of a host (PRD 070 §8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Fuel per call and per activation.
    pub fuel_per_call: u64,
    /// Wall budget of one call, in milliseconds (default [`Limits::CALL_DEADLINE_MS`]).
    pub epoch_deadline_ms: u64,
    /// Wall budget of `editor.read`.
    pub editor_read_deadline_ms: u64,
    /// Linear memory cap in pages (≤ [`MAX_MEMORY_PAGES`]).
    pub memory_pages: u32,
    /// Activation budget; past it the activation is refused.
    pub activation_budget_ms: u64,
    /// Hard kill for an activation still running.
    pub activation_kill_ms: u64,
    /// Also accept `wasi:*` imports, bound to the empty context (no preopens, env, args, network).
    pub empty_wasi: bool,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            fuel_per_call: 50_000_000,
            epoch_deadline_ms: Limits::CALL_DEADLINE_MS,
            editor_read_deadline_ms: 200,
            memory_pages: DEFAULT_MEMORY_PAGES,
            activation_budget_ms: 500,
            activation_kill_ms: 2_000,
            empty_wasi: false,
        }
    }
}

impl Limits {
    /// Default wall budget of one call: about 2× the time 50 M fuel takes on a tight loop
    /// (46–58 ms measured, `research/notes/core-ext-host.md`), so a runaway loop faults
    /// `fuel` deterministically and `epoch` stays the guest-blocked-on-a-host-call fault
    /// (owner decision D11).
    pub const CALL_DEADLINE_MS: u64 = 120;

    /// Refuses a memory cap over [`MAX_MEMORY_PAGES`], a zero budget, or an `editor.read`
    /// budget shorter than the call deadline.
    pub fn validate(&self) -> ScodeResult<()> {
        if self.memory_pages == 0 || self.memory_pages > MAX_MEMORY_PAGES {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "memory_pages must be 1..=4096",
            ));
        }
        if self.fuel_per_call == 0
            || self.epoch_deadline_ms == 0
            || self.editor_read_deadline_ms == 0
            || self.activation_budget_ms == 0
            || self.activation_kill_ms == 0
        {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "budgets must be non-zero",
            ));
        }
        if self.editor_read_deadline_ms < self.epoch_deadline_ms {
            return Err(ScodeError::new(
                ErrorCode::Parse,
                "editor_read_deadline_ms must be >= epoch_deadline_ms",
            ));
        }
        Ok(())
    }
}

/// What the embedder provides behind `editor-read`. Called on the host thread, inside the
/// guest's call; it must return before the `editor.read` deadline or the guest is trapped.
pub trait HostBackend: Send {
    /// Reads `range` from the active document. `Err` is delivered to the guest as the result's
    /// error string (a refusal is a normal answer, not a fault).
    fn editor_read(
        &mut self,
        start_line: u32,
        start_col: u32,
        end_line: u32,
        end_col: u32,
    ) -> Result<String, String>;
}

/// The per-instance store: the embedder's backend, the grants, the empty WASI context and the
/// memory limiter.
pub struct StoreData {
    backend: Box<dyn HostBackend>,
    grants: Vec<Capability>,
    wasi: WasiCtx,
    table: ResourceTable,
    limiter: MemoryLimiter,
    editor_reads: u64,
}

impl WasiView for StoreData {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl host::Host for StoreData {
    fn editor_read(
        &mut self,
        start_line: u32,
        start_col: u32,
        end_line: u32,
        end_col: u32,
    ) -> Result<String, String> {
        if !has(&self.grants, Capability::EditorRead) {
            return Err("denied: editor.read not granted".to_owned());
        }
        self.editor_reads += 1;
        self.backend
            .editor_read(start_line, start_col, end_line, end_col)
    }
}

/// Linear memory cap for the whole store (every memory of the instance together), the number of
/// memories, and the table cap; records a refusal so a later trap can be attributed.
#[derive(Debug)]
pub struct MemoryLimiter {
    max_bytes: usize,
    granted_bytes: usize,
    memories: usize,
    refused: bool,
}

impl ResourceLimiter for MemoryLimiter {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        let fresh = current == 0 && desired > 0;
        let allowed = desired >= current
            && self.granted_bytes + (desired - current) <= self.max_bytes
            && !(fresh && self.memories >= MAX_MEMORIES_PER_INSTANCE);
        if allowed {
            self.granted_bytes += desired - current;
            if fresh {
                self.memories += 1;
            }
        } else {
            self.refused = true;
        }
        Ok(allowed)
    }

    fn table_growing(
        &mut self,
        _current: usize,
        desired: usize,
        _maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        Ok(desired <= 4096)
    }
}

/// One host: an engine and a linker shared by every instance. Cloning is cheap.
#[derive(Clone)]
pub struct Host {
    engine: Engine,
    linker: Linker<StoreData>,
    limits: Limits,
}

impl std::fmt::Debug for Host {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Host")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl Host {
    /// A host with the `scode:*`-only import policy.
    pub fn new(limits: Limits) -> ScodeResult<Host> {
        limits.validate()?;
        let mut config = Config::new();
        config
            .consume_fuel(true)
            .epoch_interruption(true)
            .wasm_component_model(true)
            .wasm_multi_memory(false)
            .cranelift_opt_level(wasmtime::OptLevel::Speed)
            .debug_info(false);
        let engine = Engine::new(&config)
            .map_err(|e| ScodeError::new(ErrorCode::Internal, format!("wasmtime engine: {e}")))?;
        let mut linker: Linker<StoreData> = Linker::new(&engine);
        host::add_to_linker::<StoreData, HasSelf<StoreData>>(&mut linker, |data| data)
            .map_err(|e| ScodeError::new(ErrorCode::Internal, format!("scode:host linker: {e}")))?;
        if limits.empty_wasi {
            add_to_linker_sync(&mut linker)
                .map_err(|e| ScodeError::new(ErrorCode::Internal, format!("wasi linker: {e}")))?;
        }
        Ok(Host {
            engine,
            linker,
            limits,
        })
    }

    /// The engine, for `precompile_component` / `Component::deserialize` and for the ticker.
    #[must_use]
    pub fn engine(&self) -> &Engine {
        &self.engine
    }

    /// The limits.
    #[must_use]
    pub const fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Advances the engine epoch by `ticks` (the embedder's ticker calls this once per
    /// [`EPOCH_TICK_MS`] while a call is in flight).
    pub fn bump_epoch(&self, ticks: u64) {
        for _ in 0..ticks {
            self.engine.increment_epoch();
        }
    }

    /// Compiles WAT component text into a [`wasmtime::component::Component`]. Imports are
    /// checked at instantiation ([`Instance::new`]) or eagerly via [`Host::check_imports`].
    pub fn compile(&self, wat: &str) -> ScodeResult<wasmtime::component::Component> {
        let bytes = wat::parse_str(wat)
            .map_err(|e| ScodeError::new(ErrorCode::Parse, format!("wat: {e}")))?;
        self.compile_bytes(&bytes)
    }

    /// Compiles component binary bytes (`\0asm`): components only, validated by wasmtime.
    pub fn compile_bytes(&self, bytes: &[u8]) -> ScodeResult<wasmtime::component::Component> {
        wasmtime::component::Component::new(&self.engine, bytes)
            .map_err(|e| ScodeError::new(ErrorCode::Parse, format!("component: {e}")))
    }

    /// Refuses any import outside `scode:*` (and `wasi:*` when the empty context is allowed).
    pub fn check_imports(&self, component: &wasmtime::component::Component) -> ScodeResult<()> {
        for (name, _) in component.component_type().imports(&self.engine) {
            let allowed = name.starts_with(IMPORT_NAMESPACE)
                || (self.limits.empty_wasi && name.starts_with(WASI_NAMESPACE));
            if !allowed {
                return Err(ScodeError::new(
                    ErrorCode::Permission,
                    format!("extension imports {name:?}; only scode:* host interfaces are allowed"),
                ));
            }
        }
        Ok(())
    }

    /// The names a component imports.
    pub fn imports(&self, component: &wasmtime::component::Component) -> Vec<String> {
        component
            .component_type()
            .imports(&self.engine)
            .map(|(name, _)| name.to_owned())
            .collect()
    }

    fn store(&self, backend: Box<dyn HostBackend>, grants: &[Capability]) -> Store<StoreData> {
        let mut store = Store::new(
            &self.engine,
            StoreData {
                backend,
                grants: grants.to_vec(),
                wasi: WasiCtxBuilder::new().build(),
                table: ResourceTable::new(),
                limiter: MemoryLimiter {
                    max_bytes: self.limits.memory_pages as usize * PAGE_BYTES,
                    granted_bytes: 0,
                    memories: 0,
                    refused: false,
                },
                editor_reads: 0,
            },
        );
        store.limiter(|data| &mut data.limiter);
        store
    }
}

/// One extension instance: a store bound to a compiled component and the embedder's backend.
pub struct Instance {
    store: Store<StoreData>,
    extension: Extension,
    limits: Limits,
    fault: Option<Fault>,
    activated: bool,
    calls: u64,
}

impl std::fmt::Debug for Instance {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Instance")
            .field("fault", &self.fault)
            .field("activated", &self.activated)
            .field("calls", &self.calls)
            .finish()
    }
}

impl Instance {
    /// Instantiates `component` (import-checked) with `backend` behind `editor-read` and
    /// `grants` deciding what the host answers. The activation budget bounds the start
    /// function: `epoch` once the embedder has advanced the engine that far, `epoch` again when
    /// the wall time passes it without a ticker; a further core instance memory than
    /// [`MAX_MEMORIES_PER_INSTANCE`], or a grow past the store-wide cap, is `memory`.
    pub fn new(
        host: &Host,
        component: &wasmtime::component::Component,
        backend: Box<dyn HostBackend>,
        grants: &[Capability],
    ) -> ScodeResult<Instance> {
        host.check_imports(component)?;
        let mut store = host.store(backend, grants);
        store.set_fuel(INSTANTIATION_FUEL).map_err(internal)?;
        store.epoch_deadline_trap();
        store.set_epoch_deadline(host.limits.activation_budget_ms / EPOCH_TICK_MS);
        let started = Instant::now();
        let pre = ExtensionPre::new(
            host.linker
                .instantiate_pre(component)
                .map_err(|e| Instance::classify(&mut store, e, &host.limits).to_error())?,
        )
        .map_err(|e| Instance::classify(&mut store, e, &host.limits).to_error())?;
        let extension = pre
            .instantiate(&mut store)
            .map_err(|e| Instance::classify(&mut store, e, &host.limits).to_error())?;
        let elapsed = started.elapsed();
        if elapsed > Duration::from_millis(host.limits.activation_budget_ms) {
            return Err(
                ScodeError::new(ErrorCode::Timeout, "extension fault: epoch")
                    .with_detail(format!("instantiation took {} ms", elapsed.as_millis())),
            );
        }
        Ok(Instance {
            store,
            extension,
            limits: host.limits,
            fault: None,
            activated: false,
            calls: 0,
        })
    }

    /// Calls the guest's `activate`; over budget → `Err` with the fault, and the instance is
    /// quarantined.
    pub fn activate(&mut self) -> ScodeResult<()> {
        if let Some(fault) = &self.fault {
            return Err(fault.clone().to_error());
        }
        self.store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(internal)?;
        self.store.epoch_deadline_trap();
        self.store
            .set_epoch_deadline(self.limits.activation_budget_ms / EPOCH_TICK_MS);
        let started = Instant::now();
        let result = self.extension.call_activate(&mut self.store);
        let result = result.map_err(|e| self.fail(e));
        match result {
            Ok(Ok(())) => {
                let elapsed = started.elapsed();
                if elapsed > Duration::from_millis(self.limits.activation_budget_ms) {
                    return Err(self.fail_with(
                        Fault::new("epoch")
                            .with_detail(format!("activation took {} ms", elapsed.as_millis())),
                    ));
                }
                self.activated = true;
                Ok(())
            }
            Ok(Err(message)) => {
                let (kept, note) = kept_guest_error(&message);
                let mut detail = format!("activate refused: {kept}");
                if let Some(note) = note {
                    detail.push_str(&format!(" ({note})"));
                }
                Err(self.fail_with(Fault::new("protocol").with_detail(detail)))
            }
            Err(error) => Err(error),
        }
    }

    /// Calls `deactivate`; faults are sticky, so this is a no-op when quarantined.
    pub fn deactivate(&mut self) {
        if self.fault.is_none() && self.activated {
            self.activated = false;
            let _ = self.extension.call_deactivate(&mut self.store);
        }
    }

    /// One RPC: `call(op, json) -> json`, only while activated. Fuel is refilled, the epoch
    /// deadline is set from the op (`editor.read` gets the longer one), and any trap is sticky.
    /// A guest error string is kept up to [`MAX_GUEST_ERROR_BYTES`]; the detail names the cut.
    pub fn call(&mut self, op: &str, json: &str) -> ScodeResult<String> {
        self.enter()?;
        self.calls += 1;
        self.store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(internal)?;
        let deadline_ms = if op == OP_EDITOR_READ {
            self.limits.editor_read_deadline_ms
        } else {
            self.limits.epoch_deadline_ms
        };
        self.store.epoch_deadline_trap();
        self.store.set_epoch_deadline(deadline_ms / EPOCH_TICK_MS);
        match self.extension.call_call(&mut self.store, op, json) {
            Ok(Ok(reply)) => Ok(reply),
            Ok(Err(message)) => {
                let (kept, note) = kept_guest_error(&message);
                let error =
                    ScodeError::new(ErrorCode::Parse, format!("extension refused {op}: {kept}"));
                Err(match note {
                    Some(note) => error.with_detail(note),
                    None => error,
                })
            }
            Err(error) => Err(self.fail(error)),
        }
    }

    /// Delivers a redacted event to the guest.
    pub fn on_event(&mut self, json: &str) -> ScodeResult<()> {
        self.enter()?;
        self.store
            .set_fuel(self.limits.fuel_per_call)
            .map_err(internal)?;
        self.store.epoch_deadline_trap();
        self.store
            .set_epoch_deadline(self.limits.epoch_deadline_ms / EPOCH_TICK_MS);
        self.extension
            .call_on_event(&mut self.store, json)
            .map_err(|e| self.fail(e))
            .map(|_| ())
    }

    /// The sticky fault, if quarantined.
    #[must_use]
    pub fn fault(&self) -> Option<&Fault> {
        self.fault.as_ref()
    }

    /// Whether `activate` succeeded and no fault happened since.
    #[must_use]
    pub fn is_activated(&self) -> bool {
        self.activated && self.fault.is_none()
    }

    /// Calls made so far.
    #[must_use]
    pub fn calls(&self) -> u64 {
        self.calls
    }

    /// `editor-read` host calls answered so far.
    #[must_use]
    pub fn editor_reads(&self) -> u64 {
        self.store.data().editor_reads
    }

    /// Fuel left in the store after the last call (0 after exhaustion).
    #[must_use]
    pub fn fuel_left(&self) -> u64 {
        self.store.get_fuel().unwrap_or(0)
    }

    /// Clears the quarantine; the extension must be activated again.
    pub fn re_enable(&mut self) -> Option<Fault> {
        self.activated = false;
        self.fault.take()
    }

    fn enter(&mut self) -> ScodeResult<()> {
        match &self.fault {
            Some(fault) => Err(fault.to_error()),
            None if !self.activated => Err(ScodeError::new(
                ErrorCode::Permission,
                "extension is not activated",
            )),
            None => Ok(()),
        }
    }

    fn fail(&mut self, error: wasmtime::Error) -> ScodeError {
        let fault = Instance::classify(&mut self.store, error, &self.limits);
        self.fail_with(fault)
    }

    fn fail_with(&mut self, fault: Fault) -> ScodeError {
        self.activated = false;
        self.fault = Some(fault.clone());
        fault.to_error()
    }

    fn classify(store: &mut Store<StoreData>, error: wasmtime::Error, limits: &Limits) -> Fault {
        let memory_refused = store.data().limiter.refused;
        match error.downcast_ref::<Trap>() {
            Some(Trap::OutOfFuel) => {
                Fault::new("fuel").with_detail(format!("over {} fuel", limits.fuel_per_call))
            }
            Some(Trap::Interrupt) => Fault::new("epoch"),
            Some(trap)
                if memory_refused
                    || matches!(trap, Trap::MemoryOutOfBounds | Trap::AllocationTooLarge) =>
            {
                Fault::new("memory").with_detail(trap.to_string())
            }
            Some(trap) => Fault::new("script").with_detail(trap.to_string()),
            None if memory_refused => Fault::new("memory").with_detail(error.to_string()),
            None => Fault::new("protocol").with_detail(error.to_string()),
        }
    }
}

fn kept_guest_error(message: &str) -> (&str, Option<String>) {
    let mut end = message.len().min(MAX_GUEST_ERROR_BYTES);
    while !message.is_char_boundary(end) {
        end -= 1;
    }
    let note = (end < message.len())
        .then(|| format!("guest error string cut at {end} of {} bytes", message.len()));
    (&message[..end], note)
}

fn internal(error: wasmtime::Error) -> ScodeError {
    ScodeError::new(ErrorCode::Internal, format!("wasmtime store: {error}"))
}
