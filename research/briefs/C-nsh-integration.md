# Track C — NSH integration research (worker brief)

You are a research worker. Write exactly one file: `research/nsh-integration.md`. Do not change app code.

## Inputs
- `nsh --help` and subcommand help on this machine (binary in ~/.local/bin/nsh).
- Web docs: https://nsh.dev/llms.txt then the pages it lists (append .md for markdown): goals, project-structure, nshm, rust, platforms, gpui, cli, web, tui, testing.
- Local nshm sources: ~/nsh/skia (Skia canvas; ParagraphBuilder, FontMgr), ~/nsh/webgpu (WebGPU canvas), ~/nsh/widgets (component/export conventions).
- Generate a scratch mixed app in /tmp (`nsh init scratch --template mixed`) and inspect generated .nsh/types, ext crate, nsh.json. Delete it after.

## Questions
1. App composition: TSX + ext/ nshm crates + published nshm; how TSX imports Rust components/classes; type generation; hot reload boundaries.
2. Editor surface options: (a) virtualized TSX Text rows, (b) Skia canvas with ParagraphBuilder, (c) WebGPU canvas, (d) GPUI backend specifics, (e) custom native view hooks. For each: capabilities, input/IME, selection, accessibility, text shaping quality, per-platform support, effort, risk.
3. Input model: key events, text input, IME composition, clipboard, drag/drop, menus/keybindings. Cite the exact APIs.
4. Layout/scrolling: virtualized lists, scroll position control, pixel vs point units, zoom/font scaling.
5. Testing: `nsh test` headless engines, snapshot/screenshot options, CI on Linux without display, TUI/web targets as test surfaces.
6. Packaging/signing/updates; capabilities/permissions model; sandbox for runtime-loaded TSX (nshpkg) as an extension mechanism.
7. Performance limits: per-node overhead, redraw granularity (signals), canvas frame model, known numbers from nsh.dev/comparison.
8. Gaps: what an IDE needs that NSH does not expose today, with the smallest upstream change that would unblock it.

## Output structure (aim 400–700 lines)
1. Verified capability matrix per platform.
2. Recommended editor surface architecture with a primary + fallback, and a spike plan with exit criteria.
3. TSX/nshm module layout (files, exports) for the IDE UI.
4. Risks and unknowns, each with a test that resolves it.
5. API appendix: exact signatures/snippets read from docs or source.

