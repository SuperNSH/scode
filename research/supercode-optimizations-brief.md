# Supercode · Rust document engine inside Native Shell

**Recommendation. Extend the upstream Rust editor in `nsh-base` with a shared document model. Keep NSH's input, virtualized rows, text stack and platform backends. Use QuickJS for the surrounding application.** Give the editor an efficient way to work without sending or rebuilding the entire document on each edit.

This is a coding-agent brief for the Supercode repository. The source review uses [longbridge/nsh at 21a7884](https://github.com/longbridge/nsh/tree/21a7884d1f075f9a9abaf73d5942155cb0077bad). First resolve Supercode's actual version, features, runner, generated types, local overrides and editor import. Check each finding against that revision. Record any differences. No Supercode performance numbers are assumed here.

## How an ordinary keystroke reaches the display

| Stage | Upstream behavior | Implication for Supercode |
|---|---|---|
| TSX and Rust | [Compiled TSX](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-js/src/dom.rs) uses native operations. [Editor](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/mod.rs) is a Rust component that creates its controller and renders its view. | Mount one editor view per visible pane. Do not build an editor out of TSX line or token components. |
| Input | The [macOS text input](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-platform-macos/src/text_input.rs) reports changes. [The engine](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-engine/src/lib.rs) updates input state and routes events on Rust component nodes through [Core::component_event](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-core/src/core/components.rs). | Keep the existing native keyboard and IME sink at the caret. Its short input context is separate from the document. |
| Edit | [The controller](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/controller.rs) runs `sink_changed`, `sink_edited`, `type_text` and `after_typing` for ordinary inserted text. [State::changed](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/state.rs) updates display, highlighting, marks, folds and Find. | Instrument this Rust work directly. An NSH commit timer can miss work done during input handling. |
| Notifications | Rust component events go to the Rust parent or the JS event queue. [JS delivery](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-js/src/components.rs) checks the event name and live handler before `event.data_js`. | Removing a JS listener can avoid JS conversion. Rust may have constructed the full payload already. |
| Rendering | [Visible row slots](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/view.rs) are reused. [The core](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-core/src/core/mod.rs) applies operations, resolves bindings, measures text, lays out and produces mount items. The engine can merge commits into a batch. | Measure row recomputation separately from native mount operations. A dirty binding can run even when the resulting view stays unchanged. |
| Presentation | On macOS, [CoreText](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-platform-macos/src/text.rs) prepares text. [Surface submission](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-platform-macos/src/surface.rs) also runs a text prerender pass before sending the batch to the main thread. | Distinguish engine work, prerender, batch wait, AppKit application and actual presentation. Check the selected platform backend before generalizing. |

Rust component handlers and QuickJS can both occupy the same engine thread in the mixed host. Moving a synchronous workspace scan from JS into a Rust export still blocks that thread. Move expensive work to bounded workers and apply only current results on the engine thread.

## Implementation order

### 1. Establish a baseline and remove redundant full-text work

Inspect these independent consumers before touching the renderer.

- **Change notification.** `Ed::report_text` builds a `SharedString` via [Buffer::text](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/buffer.rs), which calls `rope.to_string()`. The inspected revision can also hash the previous full string for pending controlled-value echoes. Count flatten calls, bytes and hashing time at the source. Preserve the behavior of existing `value` and `onChange` clients.
- **Accessibility.** In [view::sink](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/view.rs), the computed `document_text` subscribes to `text_rev` and creates an `Arc<str>` via `ed.text()`. The controller also bumps `text_rev` on changes to wrap width, font or tab size. Reproduce by resizing a large file without editing. Count whether it rebuilds identical text.
- **First small patch.** Share one lazily materialized `Arc<str>` per actual document content version between compatible consumers. [SharedString](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-core/src/element/value.rs) accepts an `Arc<str>` directly and [AccessibilityValue.text](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-core/src/props.rs) takes that same type. Keep only the current cached version, release it on edits and avoid adding a second owner that pins obsolete full strings. Separate content revision from layout, selection, highlights and decorations. Test for at most one full materialization per required revision and zero on layout-only changes. This is an intermediate improvement.
- **Listener accounting.** [Scope::has_listeners](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-core/src/element/once.rs) reports whether *any* component event has a handler. Selection or focus listeners count. A general listener check cannot decide whether a full text report is needed. Use an explicit document-backed mode or a correctly maintained per-event subscription. Test Rust and TSX parents separately.

### 2. Give Supercode a Rust-owned document path

Propose a shared `EditorDocument` handle in `nsh-base`. The name and interface below are design proposals. Keep existing public APIs usable. If an upstream API takes time, develop the same change in a pinned local NSH checkout. Keep the integration in a Rust component exported through the app's UI set. An outer TSX wrapper alone cannot eliminate work already performed inside the controller.

| Ownership | Contents |
|---|---|
| One document per open file | Rope, stable ID, revision, undo and redo transactions, dirty state, saved revision and shared syntax or diagnostic data where appropriate. |
| One view per visible pane | Selection, scroll, folds, wrap width, IME composition, row slots, caret and other presentation state. |
| Supercode Rust services | Document registry, save and recovery, language servers, search, Git, indexing, PTY and AI context. |
| TSX in QuickJS | Tabs, menus, commands, panels and small subscribed values such as document ID, dirty flag, status, diagnostics count and cursor position. |

Apply edits once in Rust. Publish ordered deltas to native consumers that need them. Send only requested summaries to QuickJS. Do not create a shadow JS string or duplicate the editor's rope in an app module. Keep `EditorRef.value()` available for explicit full reads.

```text
EditBatch {
  document_id, base_revision, new_revision,
  changes: [{ start_byte, end_byte_exclusive, inserted_utf8 }]
}
```

Capture inserted bytes at the mutation site. The inspected internal `Change` carries a range and replacement length. Apply the batch in order against each preceding result. Preserve multi-cursor undo grouping and only commit accepted IME text. Convert offsets using the correct pre-edit state and negotiated LSP encoding. Recover from revision gaps with a snapshot. Only send full LSP updates when required by the protocol or recovery.

### 3. Remove the last mandatory per-edit snapshot without breaking accessibility

The current accessibility contract can still require a full string even after step 2. A generic upstream improvement would let a platform consume an **immutable, revisioned text snapshot** with UTF-16 length, range lookup and an explicit full-value fallback. The editor can back it with a shared rope snapshot. Keep the abstraction in core free of any dependency on the editor, Ropey, JS or a specific platform.

Pass the immutable snapshot through the mount boundary. Never make the main thread synchronously request text from the engine. Keep text, selection and range geometry consistent for the same version. [macOS SinkText](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-platform-macos/src/access.rs) currently holds an entire string and can scan UTF-16 from its start. Test length, range, selection and full-document queries, including offscreen text, long lines and VoiceOver. Keep the current fallback for unconverted platforms. Never turn accessibility off to improve a benchmark.

**After integration**, ordinary typing with no explicit snapshot consumer should require no full-document string creation, whole-text hashing or full text crossing into JS. Measure separately when a full consumer is present.

### 4. Eliminate position-dependent edits

[DisplayMap::edited](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/display.rs) recalculates changed lines, then adjusts subsequent row records when byte or line counts shift. View virtualization does not bound that metadata work. Test insertion at the beginning, middle and end, followed by a same-length replacement.

- For plain unwrapped, uniform-height text without folds or blocks, use the rope's line index directly for visible rows. Avoid a full absolute-offset row array in this case. Maintain horizontal extent correctly.
- For wrapping, folds and variable heights, test chunk-relative offsets with subtree summaries for bytes, logical lines, display rows and heights. Change the touched leaf and its ancestors. Measure arbitrary scroll jumps and resizes as well as typing.
- Profile [diagnostic and decoration movement](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/diagnostics.rs) and visible-row `row_content` work. Avoid invalidating every visible row on an unrelated decoration update. Keep the existing [row window](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/window.rs) and [background highlighting](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-base/src/editor/highlight.rs) until measurements point to a remaining cost.

### 5. Control resident memory across the whole IDE

Release hidden panes' native rows, shaping caches and timers. Keep their lightweight restoration state and shared dirty documents. Bound snapshots, callback queues, highlights, undo storage and index caches by bytes. Do not silently reduce undo or recovery guarantees. Measure duplicate language servers before spending time on allocator swaps. Keep the default renderer unless profiling after these fixes still puts presentation over budget. If that happens, replace only the drawing layer in one proof of concept using the same document, text input, accessibility, font and workload.

## Upstream boundaries

| Location | First useful contribution |
|---|---|
| Supercode | Shared file identity, service lifetimes, background scheduling and small UI projections. |
| `nsh-base` | Shared snapshots, document-backed editor, delta delivery and localized display updates. |
| `nsh-core` and the platform crates | Generic immutable accessibility snapshot support and, if justified, a reusable exact event subscription query. |
| `nsh-engine` or `nsh-js` | Only change scheduling or conversion if a reduced trace still implicates those paths. |

Prepare independently testable patches with compatibility tests. Preserve unsaved content, IME, multi-cursor editing, mixed Arabic and English, grapheme boundaries, CRLF round trips, accessibility, split-pane undo and stale-result rejection.

## Measurement plan

Use the actual Supercode release and a small NSH host using the same build settings. Compare the current build with each patch in order. Hold the platform, font, window, display rate, features and server versions fixed. Verify that search, indexing and language services finish and that every edit is applied.

- Use [NSH performance monitoring](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-engine/src/perf.rs), including `NSH_FPS=hidden` where supported, `EngineControl::work_counts` and [CommitPhases](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/crates/nsh-core/src/core/phases.rs). Capture JS time, engine busy time, layouts, text prepares, cache misses, mount items, frame time and GC. `PerfSnapshot.latency` measures batch handoff delay. Instrument native input through the first presented frame containing its revision separately.
- Time the input handler itself, full text conversion by call site, echo hashing, JS conversion, row shifts, invalidated rows and pending snapshot bytes. Run without a change listener, with just a selection listener, with a whole-text listener and in controlled mode. Repeat with Find closed, a rare single-line query and a multiline regex.
- Compare the IDE by itself and with child services, including idle CPU, wakeups, CPU time per 1,000 edits, p50/p95/p99 input-to-present, peak and steady RSS, live heap and retained bytes after closing. On macOS the monitor's process memory is physical footprint. Record RSS separately. On Linux include PSS to account for shared pages.
- Run with one, ten, fifty and one hundred tabs. Compare one document in one, two and four splits. Measure reclamation at 5 and 60 seconds after close, plus time to reopen. Repeat during indexing, terminal output and AI streaming. Validate the winning build without instrumentation.
- Return a before/after table with units, repeats, uncertainty, symbols and reproduction commands. Report the highest remaining cost and which project should own its fix. Label all unavailable measurements. Do not invent a speedup.

## Reproducible fixtures and replay

This optional Python 3 snippet generates local inputs and a replay manifest in a new temporary directory. Use the same inputs for every release build. Keep fixture generation outside the timed region. Connect the manifest to the real editor through the app's test driver.

```python
import json
from pathlib import Path
from tempfile import mkdtemp

root = Path(mkdtemp(prefix="supercode-perf-"))
MiB = 1024 * 1024
def fixture(name, size, width):
    assert size % width == 0
    line = b"let value = 1; // ".ljust(width - 1, b"x")
    assert len(line) == width - 1
    with (root / name).open("wb") as out:
        block = (line + b"\n") * min(512, size // width)
        full, extra = divmod(size, len(block))
        for _ in range(full):
            out.write(block)
        out.write(block[:extra])
        out.seek(-1, 2)
        out.write(b" ")
    assert (root / name).stat().st_size == size

cases = []
for size, width in [(128 * 1024, 64), (MiB, 64), (10 * MiB, 64),
                    (10 * MiB, 1024), (10 * MiB, 10 * MiB)]:
    name = f"edit-{size}-{width}.js"
    fixture(name, size, width)
    rows = size // width
    for row in sorted({0, rows // 2, rows - 1}):
        cases.append(dict(file=name, line0=row, utf16_column=7,
                          actions=["insert:x", "backspace"], pairs=500))
(root / "tabs").mkdir()
for n in range(100):
    name = f"tabs/tab-{n:03}.js"
    fixture(name, MiB, 64)
    with (root / name).open("r+b") as out:
        out.seek(20)
        out.write(f"{n:03}".encode("ascii"))
(root / "replay.json").write_text(json.dumps(cases, indent=2))
print(root)
```

- Measure a steady typing pace separately from burst input. Schedule independently of UI completion so stalls remain visible. Record event arrival and the revision actually presented. Account for coalesced or skipped frames and verify the final text hash, selections and accepted input count. Measure paste separately.
- Use unwrapped plain text first to separate buffer and display costs. Repeat with the same language configuration and real Rust and TypeScript source. Compare one-byte insertion, same-length replacement, newline insertion, a 1 MiB paste, 1,000 cursors and edits that legitimately invalidate later syntax.
- The 10 MiB, 64-byte fixture has 163,840 rows. With one display row per line, a byte insertion in the first row can shift 163,839 following row records. The last row has zero following rows. Keeping bytes constant while changing line count isolates layout metadata from whole-text copying.
- In 500 insert/backspace pairs, one flatten per accepted revision would produce 10,485,760,500 cumulative bytes, about 9.77 GiB. This counts logical text produced over time. Measure peak and retained memory separately.

## Feature checklist and search terms

| Feature | Terms and APIs to investigate | Test or failure to look for |
|---|---|---|
| Typing and undo | Ropey, structural sharing, copy-on-write snapshots, edit transactions, undo coalescing | Count full text copies after a one-byte edit and a 1 MB paste. |
| Multi-cursor and refactors | `EditorRef.edit(edits)`, ordered deltas, anchor mapping, grouped undo | Validate ranges and ordering. Test 1,000 cursors with one undo. |
| Scrolling and wrapping | Display map, visible rows, overscan, incremental reflow, cached text metrics | Compare a 200,000-line file with a single giant line. Type near the top and bottom with wrap on and off. |
| Caret and status bar | Selection revisions, isolated signal reads, fine-grained invalidation | Move the caret without editing. Count text layouts, tab updates and JS callback payload size. |
| Syntax and folding | Incremental tokenization, visible-first scheduling, `EditorHighlighter`, `register_highlighter`, optional Tree-sitter | Verify the built-in highlighter first. Open a multiline comment near the top and check downstream convergence. |
| Find and replace | Rope cursors, regex-cursor, line-local invalidation, match cache, bounded result sets | Check rare and dense matches, multiline patterns, regex capture replacements and search-in-selection. |
| LSP and diagnostics | Incremental sync when negotiated, versioned diagnostics, semantic token deltas, range mapping | Keep didChange ordered. Discard stale responses. Measure server work separately from client decoding and decoration updates. |
| Completion and hover | `onCompletionRequest`, `presentCompletions`, request IDs, top-k selection, deferred detail resolution | Test a 50,000-item result. Use built-in filtering where supported. Cancel superseded requests. |
| AI inline suggestions | `onInlineCompletionRequest`, `presentInlineCompletion`, ghost text, context windows, token batching | Reject stale suggestions on cursor move, edit or tab switch. Keep transcript and document scans off the input path. |
| Tabs, split views and restore | Stable document identity, shared revision, per-pane selection and scroll, lazy hydration | Verify that changing the active tab preserves undo and switching panes does not duplicate large documents. |
| Project explorer | `Tree`, lazy enumeration, stable keys, watcher coalescing, overflow reconciliation | Switch branches in a disposable checkout while typing. Count changed rows and event queue growth. |
| Command palette and Quick Open | `Command`, native filtering, virtualized rows, fuzzy ranking, result caps | Keep the full workspace candidate set in Rust if sending it to TSX dominates. Measure first useful result. |
| Search and indexing | `ignore`, ripgrep, streaming batches, optional trigram index, demand-driven queries | Compare initial scan, first match, completion, cancellation and index refresh on 100,000 files. Include unsaved buffers. |
| Git and diff | `DiffView` where available, hunk caching, lazy blame, gutter decorations | Avoid launching a new Git process on each keystroke. Compare a branch switch and a large diff. |
| Terminal and build logs | NSH `Terminal`, PTY, ordered buffered writes, backpressure, bounded scrollback | Batch output without losing escape sequences, UTF-8 fragments or keystrokes. Measure editing latency under output load. |
| Debugger and test runner | DAP variable paging, lazy expansion, virtualized `List`, grouped progress updates | Inspect large variable trees and thousands of test failures without rebuilding every row. |
| Saving and recovery | Revisioned snapshots, asynchronous I/O, save ordering, dirty revision, conflict detection | A late save must never mark a newer edit clean. Preserve file encoding and original newline policy across NSH normalization. |
| Extensions and subscriptions | Native module lifetime, callback cleanup, bounded queues, stale work rejection | Close and reopen a project 50 times. Check listeners, tasks, VM memory, Rust heap and retained snapshots. |
| Startup and idle | Lazy service initialization, deferred indexing, first editable document, event-driven wakeups | Separate cold startup, warm restore and tooling readiness. Measure idle CPU with caret focused and unfocused. |

## Measurement commands

Confirm flags with the installed CLI. These are starting points for a TSX entry named `App.tsx` on macOS. Substitute the project's real entry and target. Use the app's own mixed host when custom modules require it.

```sh
nsh check
nsh test App.tsx --trace
nsh run App.tsx --target macos --release --trace
```

A launch by itself measures startup. Add an input replay to the project's NSH test driver. Use trace output to locate expensive turns, list JS work, native operations, mount items and node growth. A headless commit excludes physical display latency. Validate with the packaged native release, tracing disabled for final timings. On macOS use Instruments Time Profiler, Allocations and signposts to correlate input, engine and platform timestamps.

In a matching **NSH source checkout** with the editor and highlight features enabled, these ignored Rust tests isolate editor work. Check that the named tests actually ran.

```sh
cargo test --release -p nsh-base --lib bench_large_text -- --ignored --nocapture
cargo test --release -p nsh-base --lib bench_highlight_200k -- --ignored --nocapture
```

These tests cover isolated state and highlighting. Add a full keystroke replay through the controller and a mounted editor because the state-only loop does not include UI events and accessibility bindings.

[Upstream NSH architecture](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/docs/dev/architecture.md) · [Native pipeline](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/docs/dev/native-pipeline.md) · [Editor internals](https://github.com/longbridge/nsh/blob/21a7884d1f075f9a9abaf73d5942155cb0077bad/docs/dev/editor.md) · [Rust integration](https://nsh.dev/versions/main/docs/rust/)
