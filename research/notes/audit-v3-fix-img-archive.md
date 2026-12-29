# Audit v3 fix pass — `services/scode-archive` + `services/scode-img` (`fix/img-archive`)

| | |
|---|---|
| Status | **partial** — archive: H10, M21–M23, H3, Improvement #6 and two LOWs fixed red-first (41/0/1). img: **H11 and the H3 img side fixed** (35/0/1); M24, M25 and the img LOWs **not done** (the subagent terminated mid-work; see §img below) |
| Owner | subagent fix-img-archive (pi `zai/glm-5.4` thinking low, terminal `t1g5`, archive side) and the orchestrator `t1fs` (img salvage, H10 test hardening) |
| Last updated | 2026-12-24 |
| Depends on | `/home/thragg/cache/audit-opus.md` (H10, H11, H3 img/archive, M21–M25, Improvement #6, img/archive LOWs), `/home/thragg/cache/audit-fix-orch-prompt.md` §0/§2, `research/notes/audit-v3-fix-service.md` (H3 payload API) |

Branch `fix/img-archive` @ `/home/thragg/nsh/scode-wt-fix-img-archive`, cut from `master` `b33cab9`, with `e1f086b`
(`scode-service` raw-payload fix) cherry-picked as `5267caa`. Owned and touched: `services/scode-archive/**`,
`services/scode-img/**`, this note. Nothing under `docs/`, `specs/`, `references/`, no UI files;
`#![forbid(unsafe_code)]`/`#![deny(missing_docs)]` untouched; `services/scode-img/vendor/memtag.rs` is verbatim again
(the subagent's bare `cargo fmt` had reformatted it; reverted — the gate form for this workspace is `cargo fmt -p scode-img`).
New direct dependency: `miniz_oxide 0.8` was added as an img dev-dependency by the subagent and **removed again** with the
discarded work (the kept tests use only `tests/common` helpers). No lock change remains.

Verified = run on this box (Linux 6.12, git of the lock: `zip 0.6`, `png`/`image` as pinned). Gates (orchestrator, agent's warm target
dir, kache on, `CARGO_BUILD_JOBS=2`): archive `cargo fmt --all -- --check` clean · `cargo clippy --all-targets -- -D warnings`
clean · `cargo test --no-fail-fast` **41 passed / 0 failed / 1 ignored** (the pre-existing 60 s idle variant);
img `cargo fmt -p scode-img -- --check` clean · `cargo clippy -p scode-img --all-targets -- -D warnings` clean ·
`cargo test -p scode-img --no-fail-fast` **35 / 0 / 1** (60 s variant).

## Archive (subagent; red run `~/cache/tmp/img-archive-red-archive.log`: 9 tests FAILED on the pre-fix tree)

| id | fix (`src/`) | test (`tests/audit_v3.rs`) | red → green |
|---|---|---|---|
| **H10** | `listing.rs`: `Listing` is a flat sorted index (`order: Vec<u32>`, `folders: Vec<Folder>`, `names: String`, `files: Vec<u32>`), built in one pass with no per-segment tree; `tree` stops at `caps::MAX_TREE_NODES` / `REPLY_BUDGET` while building (`truncated: true`) | `h10_wide_deep_zip_trees_index_in_memory_linear_in_the_directory` (100 entries × 2 001 folders, 200 001 nodes), `h10_deep_and_wide_trees_are_refused_or_listed_quickly_through_the_service` | red: both FAILED (per-segment allocation, no cap) → green: build < 5 s, index **≤ 32 MiB for 0.8 MiB of names** (asserted on `Listing::heap_bytes()`), `/e0` tree `nodes 2000`, root `truncated` within budget. Orchestrator follow-up: the first green run asserted the bound on `/proc/self/statm` RSS, which a parallel test binary inflates (`grown 32 MiB+` → red in the gate); `heap_bytes()` (the four containers, exactly) replaces it — a process-wide counter is not a per-test measurement |
| **M21** | nesting no longer goes through a recursive JSON tree; a flat list / capped tree | `m21_a_tree_nested_past_the_json_depth_limit_answers` | red: FAILED (serde_json depth limit → quarantine) → green |
| **H3** archive | `tree`/`list` replies travel in the payload (fix-service); comments are no longer cut to `HEADER_BUDGET / 2`; `caps::HEADER_BUDGET` paging gone | `h3_tree_with_escaped_names_and_a_control_character_comment_arrives_whole` | red: FAILED → green |
| **M22** | `zip.rs`: the inflate position is kept across sequential reads of an entry (no restart per read) | `m22_sequential_reads_of_a_deflated_entry_keep_the_inflate_position` | red: FAILED (reads beyond 11.25 MiB / 160 MiB failed) → green |
| **M23** | `zip.rs`: the running-ratio "zip bomb" refusal is gone; the size caps bound the output | `m23_a_file_starting_with_megabytes_of_zeros_reads` | red: FAILED → green |
| Improvement #6 | `list` pages slice the sorted index (skip/take) | `improvement6_list_pages_skip_without_building_the_whole_directory` | red: FAILED → green |
| LOW truncated deflate | a truncated deflate stream is `E_PARSE`, not short data | `low_truncated_deflate_is_a_parse_error_not_short_data` | red → green |
| LOW file beside folder | a file `a` next to a folder `a/` is readable | `low_a_file_next_to_a_folder_of_the_same_name_is_readable` | red → green |

Also: `tests/lifecycle.rs` reads replies with `Channel::recv_reply()` (the `started` notice), `tests/zip_reader.rs` and
`tests/fault_suite.rs` adapted to the M22/M23 behaviour (fault suite 17/0/1 with scode-service).

## img (H11 + H3 by the orchestrator from the subagent's tree; the rest **not done**)

| id | fix (`src/`) | test (`tests/audit_v3.rs`) | red → green |
|---|---|---|---|
| **H11** | `tiles.rs`: `plan(width, height, scale, viewport) -> Plan { tiles, truncated }` iterates the viewport's tile range only and stops at `MAX_TILES = 16_384` (no counter that can wrap at widths near 2^32); `header.rs`: `inspect` refuses a dimension above `MAX_DIMENSION = 2^31-1` with `E_PARSE "dimensions beyond 2^31-1"` | `h11_a_header_claiming_a_width_near_u32_max_answers_quickly` (PNG header 4 294 967 280×1) | red (`~/cache/tmp/img-red4.log`, subagent): FAILED — `open` exhausted the plan / hung on the claimed size → green: `open` → `E_PARSE` in **2.8 ms**, `tiles` answers at once, service `Active`, nothing quarantined |
| **H3** img | `main.rs` `tiles` replies with `truncated`; the plan rides the payload | `h3_a_full_tile_plan_of_a_60000_pixel_image_arrives_whole` (60 000×60 000 at scale 1) | red (`img-red4`): FAILED at the old ~1 770-tile header budget → green: **13 924 tiles** (118×118), 523 KB reply, `truncated false`, one frame |
| H3 regression (fix-service follow-up) | `tests/lifecycle.rs` `unsandboxed_status_reports_a_measured_thread_count` read the first frame as the status reply; it is now the `started` notice | the test loops past `started` frames | red on `master` `9bb2283` (untouched img): `panicked at lifecycle.rs:227` → green. **Missed by `audit-v3-fix-service.md` follow-up 1**, which lists git/archive/ext-host only |

**Not done (img):** M24 (16-bit PNG counts twice the decode cap), M25 (JPEG trailing data refused), and the img LOWs
(interlaced PNG over the cap, grey+alpha transparency, XMP hiding EXIF rotation, big-endian TIFF rotation,
alpha-premultiplied downscaling, truncated deflate without EOF). The subagent's partial `decode.rs`/`header.rs`/`memory.rs`
work broke three existing tests (`b_truncated_fixtures_answer_structured_errors_and_exit`,
`unsandboxed_status_reports_a_measured_thread_count`, `twenty_cycles_have_no_pss_slope`) and its M24 test decoded a
72 Mpx 16-bit PNG at opt-level 0 (minutes per run); it was discarded (`git checkout`), and only the self-contained
`tiles.rs` change and the two green tests were kept. Red evidence for the img LOWs exists in the subagent's logs
(`~/cache/tmp/img-red4.log`: `low_big_endian_tiff_orientation_is_read`, `low_downscaling_is_alpha_premultiplied`,
`low_grey_alpha_keeps_transparency_in_a_reduced_decode`, `low_interlaced_png_over_the_cap_is_refused_with_a_reason_not_an_empty_overview`,
`m25_a_jpeg_with_trailing_data_after_eoi_decodes`, `m24_*` all FAILED pre-fix), so they reproduce; they need a fresh
workstream (see Follow-ups).

## Not reproduced / disproved

None of the archive findings; every img LOW listed above reproduced in the subagent's red run and is simply unfixed.

## Follow-ups (outside this scope, or needing a decision)

1. **New workstream for img M24, M25 and the six img LOWs** (HIGH-priority: M24 is a ~1.5 GiB peak). Red tests exist in the
   subagent's logs; write them against the current tree, keep every M24 test cheap (a cap parameter or a tiny image; never a
   72 Mpx decode at opt-level 0).
2. **`scode-service` follow-up 1 is incomplete**: any service test that reads the socket itself must use
   `Channel::recv_reply()` or skip `started` frames. Found and fixed for img here; re-grep `services/*/tests` for
   `read_exact(&mut prefix)` / `Reply::from_header(&…header)` after every protocol change.
3. **Process (for the next orchestrator):** `git stash` is shared across worktrees (`refs/stash` lives in the common git
   dir) — a subagent's `stash pop` landed in another worktree (see `audit-v3-fix-pdf.md` follow-up 1). Tell subagents never
   to `git stash`. A subagent must never kill processes by a pattern that matches its own command line (the img subagent
   terminated itself with `ps … | grep fix-img-archive-target | xargs kill`, its brief text contained that string).
   Fixtures must never inherit the build-slot fd (`flock -o`).
4. `docs/ARCHITECTURE-EXTENSIONS.md` §5 (archive `tree`/`list` shapes: `truncated`, flat index; img `tiles`:
   `truncated`, `MAX_TILES`, the 2^31-1 dimension refusal) — doc owner.
