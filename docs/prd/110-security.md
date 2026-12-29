# 110 — Security and privacy

| | |
|---|---|
| Status | Draft |
| Depends on | [070](070-extensions.md), [090](090-workspace-io.md) |
| Owns | Trust boundaries, sandbox, supply chain, updates, privacy, disclosure |
| Last updated | 2026-12-14 |

## 1. Assets

1. **User source code and documents** — confidentiality, integrity, availability.
2. **User credentials reachable from the environment** (tokens in env, SSH keys, cloud CLIs).
3. **The editor process** — must not be crashable or wedged by third-party code.
4. **Release integrity** — users must run the code we signed, not a tampered update.
5. **User attention** — no unexpected prompts, no telemetry, no dark patterns.

## 2. Trust boundaries

```text
[ Trusted ]  scode core (our Rust), NSH runtime, bundled language packs,
              first-party signed .nshpkg packages (same VM, full host trust)
[ Semi ]     NSH built-in Editor/hosts (Apache-2.0, pinned version),
              sandboxed C3 first-party services (FD-only read-only self-sandbox)
[ Untrusted ] workspace contents (incl. PDFs/images/archives), LSP servers,
              C4 third-party WASM extensions, git hooks/tasks, file names, clipboard data
```

- **Workspace = untrusted by default.** Opening a folder does not grant code execution. LSP spawn,
  extensions, tasks and workspace settings that execute are gated by trust.
- **LSP servers are trusted local binaries only after explicit trust**, but still run as child
  processes with the user's privileges; they can read/write files. We mitigate with: spawn only
  known recipes, show the command, canonicalize response paths, and never auto-install.
- **Extensions are untrusted code.** WASM sandbox + capability grants; separate host process.
- **The Editor's text is data.** File names, diagnostics, hover markdown, git output and extension
  text are never interpreted as commands or HTML (markdown rendered by a restricted renderer).

## 3. Threats and mitigations

| Threat | Vector | Mitigation |
|---|---|---|
| Malicious workspace runs code on open | workspace settings, tasks, LSP recipe, git hooks | Trust gate; explicit prompts; no auto-run; tasks P2 |
| Extension escapes sandbox | wasm host bug, host ABI | Separate process, no ambient fs/net, capability checks, wasmtime latest, fuzzing |
| Extension exfiltrates code | read + network | No network in v1 ABI; FS reads scoped and logged; user-visible capability list |
| Path traversal | `../` in file ops, extension URIs, LSP edits | Canonicalize + root check; reject escapes; symlink policy |
| TOCTOU on save/rename | watcher races | Atomic write, version/hash check, lock per path |
| Symlink swap | workspace tree | Resolve symlinks for security checks; do not follow by default in index/search |
| Secret leakage in logs/crash reports | env, LSP stderr, paths | Scrub env values, redact tokens, opt-in diagnostics copy, never upload |
| Malicious update | update server compromise | Signed update manifest (Ed25519), TLS, build-number monotonic, key offline |
| Malicious extension package | registry/URL | Signature + SHA-256, trusted roots, revocations, capability re-consent |
| Supply-chain crate | dependency compromise | Lockfile, cargo-deny (advisories/licenses/sources), cargo-vet for critical deps, pinned versions, review |
| Malicious grammar/query | pathological parse | Time/visit budgets, cancellation, no unsafe grammar execution outside tree-sitter |
| Clipboard/MIME attacks | paste huge/binary | Size caps, binary detection, never execute |
| UI spoofing | hover markdown, links | Restricted markdown, links open in OS browser after confirm, no remote images by default |

## 4. Extension sandbox (summary)

- wasm32-wasip2, no ambient rights; only host functions, each capability-checked.
- Resource limits: 64 MB memory, fuel, epoch deadlines, 50 ms call default.
- Separate host process at M4: crash/hang kills the host, core survives.
- Capability grants are explicit, per workspace, revocable, re-consented on update.
- No network in v1. Future network grants must be host-scoped (allowlist), not raw sockets.

## 5. LSP security

- Recipes are shipped by us; user-added servers require explicit config.
- Display the exact command + args before first spawn; no shell interpolation; args as array.
- Environment: inherit only allowlisted vars + user-specified; never inject secrets from files.
- Paths returned by servers: canonicalize; allow inside workspace or explicit dependency roots;
  otherwise show a warning and require confirmation before opening.
- Workspace edits: version-checked; never write outside workspace without confirmation.
- Server output is untrusted text: render as plain/markdown with sanitization; terminal escapes
  stripped in logs.

## 6. Supply chain

- `Cargo.lock` committed; CI builds with `--locked`; release builds reproducible where possible.
- `cargo-deny`: advisory DB, license allowlist (Apache-2.0, Apache-2.0 WITH LLVM-exception for
  wasmtime, MIT, BSD-2/3, ISC, Unlicense/MIT for ripgrep crates, MPL-2.0 reviewed — currently only
  `nucleo-matcher` at M2, Unicode-3.0), ban unknown registries/git sources except pinned.
- `cargo-vet` for crates touching parsing, networking, wasm, crypto; audit notes in `supply-chain/`.
- Zed crates are mostly GPL-3.0; research A counted 211 GPL / 20 Apache-2.0, but the Apache list is
  unrecorded. Treat all Zed crates as **reference only** until an explicit license audit lands.
- fff (MIT), ast-grep (MIT), ropey (MIT), tree-sitter (MIT) are candidates; pin exact versions.
- NSH version pinned; `nsh.lock` committed; review nshm additions like code (build scripts run at
  build time).
- CI: build provenance (SLSA-style attestation) for release artifacts; SHA-256 sums published.

## 7. Updates

- Update manifest signed with an offline Ed25519 key; app embeds the public key. Full pipeline: [140-release.md](140-release.md).
- Manifest includes version, build number, channel, per-platform URL + SHA-256, minimum OS.
- Monotonic build numbers prevent rollback; revocations list can block a bad release.
- **Updates are off by default in v1.** The user enables checks in Settings; when enabled, the app
  checks after first paint, downloads in the background, and installs on quit. No update check before
  first paint, ever. This matches G7 (offline-first) and the socket-audit acceptance test.
- macOS notarization + hardened runtime; Windows Authenticode; Linux signed packages (minisign).

## 8. Privacy

- **No telemetry, no analytics, no crash upload, no identifiers.**
- Network access at runtime: update check (only when the user enables it), user-configured
  LSP/extension activity, and explicit user actions (open link). Nothing else.
- Local logs only; "Copy diagnostics" is user-initiated and reviewable before sharing.
- Index and frecency data stay local; a clear command deletes them.
- Settings sync/accounts: none.

## 9. Filesystem safety

- Never write outside the workspace without explicit user action (save-as, extension grant).
- Atomic writes; backups before first dirty save; no truncate-then-write.
- Preserve permissions and ownership; refuse to follow symlinks on write unless the target is
  inside the workspace.
- Handle case-insensitive filesystems and Unicode normalization collisions; refuse ambiguous renames.
- Huge/binary files: detect and refuse to open as text, never rewrite.

## 10. Disclosure and response

- `SECURITY.md` with a private contact; 90-day disclosure window.
- Severity policy: sandbox escape / RCE = critical; data loss = critical; DoS = high.
- Patch releases for critical issues within 7 days; advisory + credit after fix.
- Incident checklist: reproduce, scope, patch, sign, publish, revoke if needed, post-mortem.

## 11. Acceptance criteria

1. Untrusted workspace opens with zero code execution (test: hooks/LSP/extensions).
2. Extension sandbox tests: fs/net/process refusals, fuel/epoch kill, crash isolation.
3. Path traversal suite passes (file ops, LSP edits, extension URIs, index).
4. Signed update/package verification rejects tampering and rollback.
5. Socket audit at startup: no connections except opt-in update check.
6. `cargo-deny` and `cargo-vet` clean on release; license report generated.
7. No secrets in logs/crash files (redaction tests).