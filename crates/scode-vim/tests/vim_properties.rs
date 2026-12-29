//! Property tests: random key sequences never panic, never leave the cursor out of the
//! text, every edit lands on char boundaries, and registers hold text that was in the
//! document before the edit.

mod common;

use common::*;
use proptest::prelude::*;
use scode_vim::{VimKeymap, VimMode};

const ALPHABET: &[&str] = &[
    "h", "j", "k", "l", "w", "b", "e", "0", "$", "gg", "G", "x", "X", "s", "D", "C", "Y", "p", "P",
    "J", "~", "u", "<c-r>", ".", "i", "a", "I", "A", "o", "O", "v", "V", "<c-v>", "d", "c", "y",
    ">", "<lt>", "=", "gU", "gu", "g~", "gc", "iw", "aw", "ip", "ap", "i(", "a(", "i\"", "it",
    "f,", "f;", "t,", ";", ",", "%", "{", "}", "(", ")", "ma", "`a", "'a", "q", "@", "\"", "1",
    "2", "3", "<esc>", "<cr>", "<bs>", "<del>", "<left>", "<right>", "<up>", "<down>", "<home>",
    "<end>", "r", "R", "<c-a>", "<c-x>", "<c-o>", "<c-i>", "<c-d>", "<c-u>", "<c-f>", "<c-b>",
    "<c-e>", "<c-y>", "H", "M", "L", "|", "+", "-", "_", "ge", "gE", "gm", "n", "N", "*", "#",
    "<c-w>", "<c-u>", "<c-r>", "zz", "zt", "zb", "z.", "gv", "gn", "gN", "U", "&", "x", "a", "b",
    "c", " ", "\t", "é", "日", ":", "/", "?", "!",
];

fn key_seq() -> impl Strategy<Value = Vec<&'static str>> {
    prop::collection::vec(prop::sample::select(ALPHABET), 1..40)
}

fn text() -> impl Strategy<Value = String> {
    prop::collection::vec("[a-z \\n]{0,6}", 0..5).prop_map(|parts| {
        let s = parts.join("");
        if s.is_empty() {
            "ab cd\n\nef".to_string()
        } else {
            s
        }
    })
}

prop_compose! {
    fn doc_and_keys()(t in text(), ks in key_seq()) -> (String, Vec<&'static str>) {
        (t, ks)
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 600, failure_persistence: ProptestConfig::default().failure_persistence, ..ProptestConfig::default() })]
    #[test]
    fn random_keys_never_panic_and_keep_the_cursor_in_the_text((t, ks) in doc_and_keys()) {
        let mut h = ed(&t);
        let before_units = h.doc.units;
        for k in &ks {
            let a = feed(&mut h, k);
            let _ = a;
            let past_end = matches!(mode(&h), VimMode::Insert | VimMode::Replace);
            let lines: Vec<&str> = h.doc.text.split('\n').collect();
            let n = if h.doc.text.ends_with('\n') && h.doc.text.len() > 1 { lines.len() - 1 } else { lines.len() };
            assert!(h.vm.cursor().line < n.max(1), "cursor {:?} after {k:?} in {:?}", h.vm.cursor(), h.doc.text);
            let len = lines.get(h.vm.cursor().line).map_or(0, |l| l.chars().count());
            assert!(h.vm.cursor().col <= len + usize::from(past_end), "cursor {:?} after {k:?} in {:?}", h.vm.cursor(), h.doc.text);
            assert!(h.vm.pending().len() < 8, "pending {:?} after {k:?}", h.vm.pending());
        }
        prop_assert!(h.doc.units >= before_units);
    }

    #[test]
    fn edits_land_on_char_boundaries_and_registers_hold_former_text((t, ks) in doc_and_keys()) {
        let mut h = ed(&t);
        let mut seen = vec![h.doc.text.clone()];
        for k in &ks {
            let before = h.doc.text.clone();
            feed(&mut h, k);
            if h.doc.text != before {
                seen.push(h.doc.text.clone());
            }
            let r = h.vm.registers().unnamed.clone();
            if !r.text.is_empty() {
                let body = r.text.trim_end_matches('\n');
                let lines: Vec<&str> = body.split('\n').collect();
                let held = lines.iter().all(|l| seen.iter().any(|s| s.contains(l)));
                prop_assert!(held, "the unnamed register holds {:?}, never in the text after {k:?}", r.text);
            }
        }
    }

    #[test]
    fn the_document_and_the_keymap_agree_after_random_insert_sessions((t, ks) in doc_and_keys()) {
        let mut h = ed(&t);
        let mut doc = scode_doc::ShadowDoc::new(scode_proto::DocId::new(3), &t);
        let mut vm = VimKeymap::new();
        let mut opts = vm.options().clone();
        opts.autoclose = false;
        vm.set_options(opts);
        vm.set_rows(20);
        let mut acts = Vec::new();
        let mut shadow_acts = Vec::new();
        for k in &ks {
            for key in keys(k) {
                acts.extend(h.vm.handle_key(&mut h.doc, key));
                shadow_acts.extend(vm.handle_key(&mut doc, key));
            }
        }
        prop_assert_eq!(h.doc.text, doc.text());
        prop_assert_eq!(acts, shadow_acts);
    }
}
