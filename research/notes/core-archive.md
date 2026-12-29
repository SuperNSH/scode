# core-archive — `services/scode-archive` (WS4a, C3 ZIP browsing service, id `archive`)

| | |
|---|---|
| Status | done (residuals in §Residuals) |
| Owner | subagent `archive` (pi `zai/glm-5.4`, terminal `t1d7` orchestrator) |
| Last updated | 2026-12-22 |
| Depends on | `docs/ARCHITECTURE-EXTENSIONS.md` §1, §2 row C3, §3, §5.2, §6 (§6.3), §8, §9 row 71; ADR-0006; `research/notes/core-service.md`; `research/notes/ext-survey/OwlCommander.md` row 9; `/home/thragg/cache/scode-brief-archive.md` |
| Branch / worktree | `core/archive` @ `/home/thragg/nsh/scode-wt-archive` (cut from `master` `0d58062`) |

Verified = read/run on this box; assumed = not measured. Numbers come from the commands below with
`CARGO_TARGET_DIR=$HOME/cache/archive-target`, `CARGO_BUILD_JOBS=2`, `CARGO_PROFILE_DEV_DEBUG=0`,
`TMPDIR=$HOME/cache/tmp`, `bash ~/cache/scode-build-guard.sh` before every cargo invocation. The root
`Cargo.lock` is untouched (`git status` clean apart from the new `services/` dir and the notice rows).

## What landed (exact paths)

| Path | Content |
|---|---|
| `services/scode-archive/Cargo.toml`, `Cargo.lock` | separate workspace (`members = ["."]`), `[profile.release] opt-level = 3, lto = "thin"`; deps `scode-service` (path, `default-features = false, features = ["sandbox"]`), `scode-proto`, `serde`, `serde_json`, `miniz_oxide = "=0.8.9"` (inflate only); dev `zip = "=9.9.0"` (`deflate-flate2-zlib-rs`, fixtures only), `divan`, `tempfile`, `rustix`; lints `unsafe_code = forbid`, `missing_docs = deny` |
| `services/scode-archive/.gitignore` | `target/` |
| `src/lib.rs` | `#![forbid(unsafe_code)] #![deny(missing_docs)]`; modules `caps`, `zip`, `listing`, `service` |
| `src/caps.rs` | every limit as a named constant + `unsupported` / `parse` / `permission` builders that put the number in `detail` |
| `src/zip.rs` | `ReadAt` (sparse `read_exact_at` over `File` or `&[u8]`), `read_directory` (EOCD in the last 66 KiB + 22 B, central directory through one ranged read, 46-byte records), `Entry`/`Archive`, `read_entry` (methods 0/8, streamed inflate via `miniz_oxide::inflate::stream` with input/output accounting, CRC-32 + exact-size verification when the whole entry was produced), `Budget` (bytes produced since `open`) — adapted from OwlCommander, attribution in the module doc |
| `src/listing.rs` | `canonical` (backslashes → `/`, empty and `.` segments dropped), `is_safe` (absolute / drive letter / `..`), `Listing::build` (folder synthesis + path index), `list` (sorted dirs-first page, header budget), `tree` (nested dirs-only skeleton, budget + 100 k node cap, `truncated`), `read` (zip-slip policy: listed, `E_PERMISSION` on read) |
| `src/service.rs` | `ArchiveService` (`Dispatch`): `open`, `list`, `tree` (`{"custom":"tree"}`), `read` (`{"custom":"read"}`, bytes in the frame payload, no `pixels`), `status`, `close`; typed `E_PARSE` for bad params |
| `src/main.rs` | `scode-archive [--sandbox [policy.json]]`: sandbox applied **before byte 0** (`LinuxSandbox`, empty font dirs unless a policy is passed; exit 2 if it cannot be applied; exit 2 on non-Linux) → `child::run(ArchiveService::new())`; document = fd 0 only (`child::document()`), never a path, never a write |
| `tests/common/mod.rs` | fixture builders: hand-built ZIP bytes (`RawEntry`: flags, method, data descriptor, extra field, comment), `zip`-crate archives, raw-deflate extraction, supervisor helpers (`scratch`/`spawn` with `sandbox = true`/`req`), `/proc` readers (threads, PSS, ticks, voluntary switches) |
| `tests/zip_reader.rs` | 19 tests on the reader/listing in memory |
| `tests/fault_suite.rs` | 8 tests through the real `Supervisor` + real binary, sandbox on |
| `tests/lifecycle.rs` | 4 tests + 1 `#[ignore]`d 60 s variant |
| `benches/archive_bench.rs` | divan `open_10k_entries`, `list_page_500`, `read_64k_deflated` |
| `THIRD_PARTY_NOTICES.md` | rows for the OwlCommander ZIP reader (code) and `miniz_oxide` (dependency) |

### Wire shapes (as implemented)

| op | params | result |
|---|---|---|
| `open` | `{}` | `{ entries, comment, commentTruncated, truncated: false, open_bytes_read }` |
| `list` | `{ path?: "/", offset?: 0, limit?: 500 }` (`limit ≤ 5 000`) | `{ path, total, offset, len, eof, entries: [{ path, isDir, size, compressed, method, mtime, crc32 }] }` |
| `tree` | `{}` | `{ path, name, nodes, truncated, children: [{ path, name, children }] }` |
| `read` | `{ path, offset?: 0, len?: 65536 }` (`len ≤ 16 MiB`) | `{ path, total, offset, len, eof }` + bytes in the payload (`payload.len() == len`, no `pixels`) |
| `status` | `{}` | `{ entries, open_bytes_read, decompressed, threads, threadsSource }` |
| `close` | `{}` | `{}` |

`tree` and `read` travel as `Op::Custom` (`{"custom":"tree"}` / `{"custom":"read"}`), the form `scode-ipc/v1`'s `Op` enum reserves for service-specific operations.

### Design facts worth knowing

- **Header budget.** `scode-ipc/v1` caps the header at 64 KiB (`MAX_HEADER`). A `list` page of 500 entries is ~62 KiB of JSON, so `list` and `tree` stop filling the page when the serialized result would pass 60 KiB (`caps::HEADER_BUDGET`) and report `len` / `truncated`; the host pages with `offset += len`. `limit` is still validated against 5 000 (`f5`), and `open` keeps the comment to 30 KiB (`commentTruncated`). Without this, a 5 000-entry page would be rejected by the codec on write and the host would see a timeout — measured in `f8` (3 040 entries paged in > 1 reply, all under 65 536 B).
- **EOCD window.** The tail searched is `66 KiB + 22 B`; since the comment field is `u16`, every conforming EOCD (comment ≤ 65 535 B) is found. `E_PARSE "signature not found"` only for an EOCD pushed further back by trailing junk (`zip_reader::eocd_found_up_to_66_kib_from_the_end`: 66 KiB of junk ok, 66 KiB + 1 refused).
- **Caps** (all typed, number in `detail`): entries 100 000 (the EOCD count is `u16`, so the cap is reached only when the directory holds more records than announced — `f2` builds 150 000 records with a lying EOCD); name 4 096 B; archive 16 GiB (`fstat` length, test with a `ReadAt` that reports 17 GiB); one entry 256 MiB declared; 1 GiB produced per `open`; ratio 1 000:1 declared **and** measured during inflate (consumed vs produced); comment 64 KiB; `read` len ≤ 16 MiB.
- **Zip bomb.** 16 MiB of zeros deflates to 16 310 B (1 028:1) — refused from the declared sizes before any inflate (`f1`, 228 µs after the request). Deflate's ceiling is ~1 032:1, so the 1 000:1 cap catches only near-zero-entropy streams; the 256 MiB per-entry and 1 GiB per-`open` caps are the ones that bound real archives. The measured-ratio check in `inflate_range` is the backstop for lying headers (declared ratio < 1 000:1 but the stream produces more): `produced > consumed * 1000` → `E_UNSUPPORTED`, and `produced > declared` → `E_PARSE "entry larger than declared"` before that.
- **Size/CRC verification.** Whenever the inflater reaches `StreamEnd`, `produced == declared` (`E_PARSE "entry size mismatch"`) and CRC-32 == declared (`E_PARSE "entry CRC-32 mismatch"`); stored entries are verified when read whole. Partial reads (`offset+len < size`) inflate from the start and stop at `offset+len` output bytes, so no verification is possible for the unread tail — bounded by the caps.
- **Zip slip.** Names are normalised (backslashes → `/`, empty and `.` segments dropped) for lookup; a name that is absolute, starts with a drive letter or has a `..` segment is listed (`/..`, `/etc/passwd`, `/C:/x`) and refused on `read` with `E_PERMISSION` (`f4`). Nested `.zip` entries are listed and read verbatim (`f6`: `status.entries` stays 2 after reading the inner archive).
- **Sandbox before byte 0.** `main` applies `LinuxSandbox` (seccomp + Landlock, empty rules) before `child::run`; `open` reads fd 0 only. Consequence: `/proc/self/task` is unreadable inside the service, so `status.threads` is `null` and `threadsSource` says why; the host measures `Threads:` in `/proc/<pid>/status` (the lifecycle tests do exactly that: 1).
- **Library + binary.** The reader is a lib target (`src/lib.rs`) so the integration tests exercise the real code; the brief's file list is complete plus `src/lib.rs` and `src/service.rs` (the `Dispatch` impl, kept out of `main.rs` for the same reason).

## Adaptation list (OwlCommander `app/crates/owl-bridge/src/archive.rs`, MIT, HEAD `a1101d4`)

| Kept | Changed / added |
|---|---|
| EOCD search backwards in the tail (`:59-66`) | tail = `66 KiB + 22 B` (was 66 000 B); the record's `disk`, count, size and offset `0xFFFF/0xFFFFFFFF` markers and a `PK\x06\x07` locator are `E_UNSUPPORTED "ZIP64"` (the original bailed with one message for ZIP64-or-corrupt) |
| Hand-parsed 46-byte central-directory records (`:68-100`) | every field range-checked (`truncated` → `E_PARSE` with position); count must equal the EOCD count (`E_PARSE`); name cap; extra-field scan (ZIP64 `0x0001` → `E_UNSUPPORTED`); UTF-8 flag honoured, else CP437 table (was `from_utf8_lossy` always); mtime decoded; encrypted/method/flags/crc kept per entry |
| Local header check before a read (`:282-294`) | also method and raw name must match the central directory; data range must end inside the file |
| Methods 0 and 8 only (`:296-312`) | deflate through `miniz_oxide::inflate::stream` with 64 KiB chunks (no whole-entry buffering), consumed/produced accounting, declared vs produced size, CRC-32 |
| `take(max_bytes)` bounding (`:290-312`) | `read { offset, len }` semantics: a range, `len ≤ 16 MiB`, bytes in the frame payload |
| Folder view synthesis from name prefixes (`:125-230`) | `Listing` tree + path index; paged, sorted `list`; dirs-only `tree`; header budget |
| Zip-slip guard (`:318-330`, extraction only) | applied to `read`: unsafe names listed, refused with `E_PERMISSION` |
| Not taken | `archive://` URL handling, `extract_zip`, `pack_zip`/`pack_tar_gz` (whole-file reads, `u32` casts — survey row 9), `FsEntryDto` plumbing, `flate2`/`crc32fast`/`walkdir` deps |

## Commands and counts

| Command (inside `services/scode-archive`) | Result |
|---|---|
| `cargo test --workspace --no-fail-fast` | **31 passed / 0 failed / 1 ignored** — `zip_reader` 19, `fault_suite` 8, `lifecycle` 4 (+1 ignored) |
| `cargo test --test lifecycle idle_open_60s -- --ignored` | 1 passed / 0 failed (60.27 s) |
| `cargo clippy --workspace --all-targets -- -D warnings` | clean |
| `cargo fmt --all -- --check` | clean |
| `cargo bench` | see §Bench |
| root: `cargo check --workspace` | ok; `Cargo.lock` unchanged, no root crate touched |

Mutation check (each cap disabled in a copy, tests re-run, original restored byte-identical):

| Disabled | Failing tests |
|---|---|
| declared + measured ratio check | `fault_suite::f1_zip_bomb…`, `zip_reader::zip_bomb_ratio…` |
| `is_safe` refusal | `fault_suite::f4_traversal…`, `zip_reader::zip_slip_names…` |

## Measured

### Fault suite (real binary through `Supervisor`, sandbox on; each ends with `close()` → reaped, `/proc/<pid>` gone, `threads_alive == 0`, no quarantine)

| Fault | Reply | Time |
|---|---|---|
| zip bomb (16 MiB zeros, 1 028:1) | `E_UNSUPPORTED "zip bomb refused"`, detail `declared 16777216 bytes from 16310 compressed (1028:1 > 1000:1)`; `decompressed == 0` after | 228 µs after the `read` request (one run) / 329 µs (another) |
| 150 000 entries (lying EOCD count) | `E_UNSUPPORTED "too many entries"`, detail `100001 > 100000` | 83.9 ms including spawn + sandbox + parse of 100 001 records |
| 64 KiB name (65 535 B, the `u16` maximum) | `E_UNSUPPORTED "entry name too long"`, detail `65535 > 4096` | — |
| `../x`, `/etc/passwd`, `C:\x` | listed; `read` → `E_PERMISSION` for every spelling (`/C:/x`, `..\x` too) | — |
| `read` past EOF (`offset == total`, `offset == u64::MAX`) | `len 0`, `eof true`, empty payload | — |
| `len = 16 MiB + 1`, negative / float / string `len`/`offset`, missing `path`, `limit = 5001` | `E_PARSE` each | — |
| nested `.zip` | listed with its size, read verbatim (`PK\x03\x04…`), inner archive never opened | — |
| non-ZIP document | `status` ok (`entries 0`), `list`/`tree` → `E_PARSE "no archive open"`, `open` → `E_PARSE "signature not found"`, `close` ok; a second document then opens/lists/trees/reads normally | — |
| 3 040 entries, `limit 5000` | paged in several replies by the 60 KiB budget, every reply < 65 536 B; `tree` = 40 nodes, not truncated | — |

Whole `fault_suite`: 1.3 s; `zip_reader`: 1.0 s.

### Lifecycle

| Measurement | Observed |
|---|---|
| 20 × (open 2 001 entries → `list` 40 → `read` 64 KiB deflated → sample → close → reap) | service PSS before `close()` (KiB): `[2151, 2152, 2151, 2161, 2145, 2151, 2157, 2175, 2173, 2150, 2149, 2185, 2167, 2157, 2166, 2173, 2146, 2157, 2145, 2143]` → least-squares slope **0.0 KiB/cycle** (≤ 64) |
| host PSS after each reap (KiB) | `[6675, 5359, 5379, 5555, 5559, 5563, 5563, 5567, 5567, 5567, 5567, 5567, 5567, 5567, 5567, 5567, 5615, 5615, 5615, 5615]` → slope **−8.5 KiB/cycle** (≤ 64; the first sample carries the libtest start-up, the flat tail is +0 from cycle 8 on) |
| idle-open 5 s (after open + one read) | CPU ticks `0 → 0`, voluntary context switches `3 → 3`, `Threads: 1` before and after |
| idle-open 60 s (`-- --ignored`) | ticks `0 → 0`, voluntary switches `6 → 6`, `Threads: 1` |
| EOF → exit | raw spawn with `--sandbox`, one `open` round trip, `shutdown(Write)`: **exit 0 in 594 µs** (≤ 250 ms) |
| sandbox effective | `status.threads == null` (`/proc` unreadable under Landlock), `entries == 0` before `open`, child `environ` has no `PATH` (`env_clear` by the supervisor) |

### Bench (`cargo bench`, divan 0.1.21, release `lto = "thin"`, 100 samples, in-memory `&[u8]` document)

| Bench | p50 (median) | fastest / slowest | Note |
|---|---|---|---|
| `open_10k_entries` (11 201 entries: 10 000 deflated files in 1 200 dirs; `read_directory` + `Listing::build`) | **6.54 ms** | 6.03 / 9.28 ms | ≈ 0.58 µs per entry |
| `list_page_500` (500 of 1 200 sub-dirs, JSON) | **750 µs** | 654 µs / 5.00 ms | ≈ 1.5 µs per entry incl. `serde_json::Value` + `to_string` for the budget |
| `read_64k_deflated` (1 MiB incompressible entry, first 64 KiB) | **159 µs** | 151 / 207 µs | ≈ 412 MiB/s inflate on a xorshift stream |

p95 is not printed by divan 0.1.21 (it reports fastest/slowest/median/mean); slowest is the only upper-tail number available.

## Dependencies (license verified by reading the crate files in the registry cache)

| Crate | Pin | License (files read) | Used for |
|---|---|---|---|
| `miniz_oxide` | `=0.8.9` | MIT OR Zlib OR Apache-2.0 (`LICENSE-MIT.md`, `LICENSE-APACHE.md`, `LICENSE-ZLIB.md`) | `inflate::stream` only |
| `zip` (dev) | `=9.9.0`, `default-features = false, features = ["deflate-flate2-zlib-rs"]` | MIT (`LICENSE`: (c) 2014 Mathijs van de Nes) | writing fixtures only; pulls `flate2` + `zlib-rs` into the dev graph, never into the binary |
| `divan`, `tempfile`, `rustix`, `serde`, `serde_json`, `scode-proto`, `scode-service` | as root `Cargo.toml` / path | as `research/notes/core-service.md` | — |

## Residuals / assumptions

- `status.threads` is `null` inside the sandbox (Landlock denies `/proc/self/task`); the host measures it from `/proc/<pid>/status` (measured 1 in every lifecycle test). If the host wants the number in-band, the policy would need a read rule for `/proc/self`, which `SandboxPolicy` (font dirs only) does not express.
- `list`/`tree` are cut by the 60 KiB header budget, not by `limit`; a 5 000-entry page is never one reply. The host pages with `offset += len` (`eof` tells when to stop).
- p95 is not emitted by divan 0.1.21; only median/fastest/slowest recorded.
- CRC-32 and exact size are verified only when the whole entry was inflated; partial reads of a deflated entry are bounded by the caps but not checksummed.
- The 1 000:1 cap cannot catch a bomb whose stream stays under 1 000:1 (deflate's ceiling is ~1 032:1); for those the 256 MiB per-entry and 1 GiB per-`open` caps apply. cgroup `memory.max` remains `E_UNSUPPORTED` on this box (see `core-service.md`), so the service relies on these caps, not on the kernel.
- The hand-built fixtures cover EOCD/CD/LFH corruption; the `zip`-crate fixtures cover well-formed archives (UTF-8, dirs, comments). Data descriptors are covered by the hand-built builder only (the `zip` crate refuses a non-seekable sink in 9.9).
- Commit granularity: `src` (lib + bin) → tests → bench → notices + note; each commit builds.
