# W56 editor probes — apply-check of W41 patches against v0.10.0

Commands run (read-only checkouts; scratch under this directory):

    cd research/probes/w56-nsh010-editor/apply-check
    git -C /home/thragg/cache/nsh-010 archive v0.10.0 crates/nsh-base/src/editor crates/nsh-base/src/lib.rs crates/nsh-base/tests/base/editor.rs | tar -x
    git init && git add -A && git commit -m base
    git apply --reject -v <patch>   # in order 0001, 0002, 0003

Results at tag 138a434c0:

- 0001 EditBatch: rejects only lib.rs export block (upstream DiffDecoration line added) and tests/base/editor.rs import line (upstream EditorPosition/AccessibilityValue added). buffer.rs, controller.rs (+21 offset), mod.rs apply cleanly.
- 0002 EditorDocument: after partial 0001, rejects same lib.rs/tests import hunks (expanded context); buffer.rs, controller.rs (+21), mod.rs clean; test body hunk #2 applies (+12).
- 0003 shared Arc<str>: after partial 0001+0002, buffer.rs and controller.rs clean (+21/+18); view.rs hunk rejects because 722659d16 replaced the accessibility closure with document_text/selection_accessibility computed bindings (view.rs:1681-1776). Retarget view change to text_shared() inside document_text.

No builds or timing runs were made for this brief; no committed row_content bench exists at v0.10.0 (7bfe3d5a7 changed only state.rs tests; editor/bench.rs has no row_content bench; performance.md has no #6113 entry).
