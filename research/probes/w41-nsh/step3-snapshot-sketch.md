# W41 step 3 sketch — revisioned snapshot through the mount boundary (not implemented)

Status: design only. Commits 1-3 of W41 landed in the fork (see patches/).
This is brief step 3 (supercode-optimizations-brief.md §3): let a platform
consume an immutable, revisioned text snapshot instead of a fresh full
string per accepted revision, without breaking the accessibility
full-value fallback. No code in the fork yet; first patch sketch below.

## Design

- Core stays editor-, Ropey- and JS-free: nsh-core defines an object-safe
  trait, not a rope type.

````rust
// crates/nsh-core/src/element/value.rs (sketch)
pub trait TextSnapshot: Send + Sync {
    fn revision(&self) -> u64;
    fn len_utf8(&self) -> usize;
    fn len_utf16(&self) -> usize;
    fn slice_utf8(&self, range: std::ops::Range<usize>) -> String; // char-boundary clipped
    fn full(&self) -> std::sync::Arc<str>; // explicit fallback, may flatten
}
````

- AccessibilityValue.text becomes an enum so unconverted platforms keep
  today's behavior bit-for-bit:

````rust
// crates/nsh-core/src/props.rs (sketch)
pub enum AccessibilityText {
    Full(Arc<str>),                       // today, unchanged fallback
    Snapshot(Arc<dyn TextSnapshot>),     // converted platforms only
}
pub struct AccessibilityValue { /* ... */ pub text: Option<AccessibilityText> }
````

- The mount boundary carries the Arc<dyn TextSnapshot> (Send+Sync); the
  main thread never asks the engine for text synchronously. The snapshot
  is immutable, so platform reads on any thread see one revision,
  consistent with the selection/rects sent beside it.
- nsh-base implements it over a cloned ropey Rope (assumption to verify
  in the first patch: Rope clone must be structural sharing, O(1)-ish;
  Buffer::snapshot() already relies on this). utf16_len via ropey's
  UTF-16 length; range lookup via byte_slice; full() flattens (the
  commit-3 cache can serve it when the revision matches).
- macOS SinkText (nsh-platform-macos/src/access.rs) keeps Full until it
  is converted to read UTF-16 ranges from the snapshot;
  never disable accessibility for a benchmark.

## First patch (sketch order)

1. nsh-core: TextSnapshot trait + AccessibilityText enum; AccessibilityValue
   gains a constructor from each; existing Full path untouched. Tests:
   enum round-trips through mount items; default remains Full.
2. nsh-base: struct RopeSnapshot { rope: Rope, revision: u64 } impl
   TextSnapshot; editor sink binding offers Snapshot when the platform
   feature gate is on, else Full(text_shared()) (commit 3 makes Full free
   of extra flattening beyond the one per version). Tests: UTF-16 length
   and range slices on mixed Arabic/English + grapheme clusters, offscreen
   ranges, one 10 MiB single line, CRLF-normalized text.
3. One platform (macOS) converts SinkText to snapshot reads; others stay
   Full. Measure: flatten calls/bytes per revision go to zero for that
   platform in the W41 replay (acc_bytes_per_edit -> 0, acc_items stays).

## Risks / open questions

- ropey UTF-16 length is O(log n)-ish per call but a full UTF-16 count may
  walk chunks; cache utf16_len in RopeSnapshot at construction if the
  platform asks repeatedly (construction is on the engine thread, once
  per revision, not per read).
- Snapshot lifetime: holding a Rope root pins one rope version's chunks;
  bounded by dropping the Arc on the next revision (same rule as the
  commit-3 Arc<str> cache).
- Selection rects need UTF-16-range geometry the editor already computes
  in UTF-8 offsets; conversion belongs in nsh-base when building the
  snapshot-adjacent values, not on the platform thread.
