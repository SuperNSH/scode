//! Property tests over untrusted input: the manifest validator never panics, `authorize` is
//! symmetric (a grant set that authorizes one way authorizes the other way, and an over-grant
//! never does), and `redact_event` never emits a key the grants do not cover.

use std::collections::BTreeMap;

use proptest::prelude::*;
use scode_ext::capability::{
    Capability, Event, EventKind, authorize, field_capability, has, is_public_field, redact_event,
};
use scode_ext::manifest::{MAX_MANIFEST_BYTES, parse_manifest};
use scode_ext::scope::{RootPattern, Scope, local_path};

#[test]
fn adversarial_scope_patterns_stay_inside_the_caps() {
    let path = format!("/{}", "a/".repeat(1500));
    let worst = RootPattern::parse(&format!("/{}", "**/a/".repeat(200))).unwrap();
    let near = RootPattern::parse(&format!("/{}", vec!["*a*b"; 200].join("/"))).unwrap();
    let long = format!("/p/{}", "a".repeat(4000));
    let stars = RootPattern::parse(&format!("/p/{}", "*aaaaab".repeat(145))).unwrap();
    for pattern in [&worst, &near, &stars] {
        assert!(pattern.text().len() <= scode_ext::scope::MAX_SCOPE_BYTES);
    }
    let started = std::time::Instant::now();
    let rounds = 100;
    for _ in 0..rounds {
        assert!(worst.matches(&path));
        assert!(!near.matches(&path));
        assert!(!stars.matches(&long));
    }
    let each = started.elapsed() / rounds;
    eprintln!(
        "measured: 3 adversarial patterns (≤ 1024 B) over 4 KiB paths, {each:?} per round (debug build)"
    );
    assert!(each < std::time::Duration::from_millis(20), "{each:?}");
}

fn reference(pattern: &str, path: &str) -> bool {
    if pattern == "/" {
        return path.starts_with('/');
    }
    if !pattern.contains(['*', '?']) {
        return path == pattern
            || path
                .strip_prefix(pattern)
                .is_some_and(|rest| rest.starts_with('/'));
    }
    let pattern: Vec<&str> = pattern.split('/').collect();
    let path: Vec<&str> = path.split('/').collect();
    segments(&pattern, &path)
}

fn segments(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.first(), path.first()) {
        (None, None) => true,
        (Some(&"**"), _) => {
            segments(&pattern[1..], path) || (!path.is_empty() && segments(pattern, &path[1..]))
        }
        (Some(&glob), Some(&text)) if brute_segment(glob, text) => {
            segments(&pattern[1..], &path[1..])
        }
        _ => false,
    }
}

fn brute_segment(glob: &str, text: &str) -> bool {
    let (glob_head, glob_tail) = glob
        .chars()
        .next()
        .map_or((None, ""), |c| (Some(c), &glob[c.len_utf8()..]));
    let (text_head, text_tail) = text
        .chars()
        .next()
        .map_or((None, ""), |c| (Some(c), &text[c.len_utf8()..]));
    match (glob_head, text_head) {
        (None, None) => true,
        (Some('*'), _) => {
            brute_segment(glob_tail, text)
                || (text_head.is_some() && brute_segment(glob, text_tail))
        }
        (Some('?'), Some(_)) => brute_segment(glob_tail, text_tail),
        (Some(g), Some(t)) if g == t => brute_segment(glob_tail, text_tail),
        _ => false,
    }
}

fn capability() -> impl Strategy<Value = Capability> {
    prop_oneof![
        Just(Capability::EditorRead),
        Just(Capability::EditorDecorations),
        Just(Capability::EditorDiagnostics),
        Just(Capability::FsRead),
        Just(Capability::ConfigRead),
        Just(Capability::UiStatus),
        Just(Capability::UiOutput),
        Just(Capability::LegacyEditorRead),
    ]
}

fn json_value() -> impl Strategy<Value = serde_json::Value> {
    let leaf = prop_oneof![
        any::<bool>().prop_map(serde_json::Value::Bool),
        any::<i64>().prop_map(serde_json::Value::from),
        any::<f64>().prop_map(|f| serde_json::Number::from_f64(f)
            .map(serde_json::Value::Number)
            .unwrap_or(serde_json::Value::Null)),
        "[a-z]{0,16}".prop_map(serde_json::Value::String),
        Just(serde_json::Value::Null),
    ];
    leaf.prop_recursive(6, 8, 12, |inner: BoxedStrategy<serde_json::Value>| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..4).prop_map(serde_json::Value::Array),
            prop::collection::btree_map("[a-z-]{0,8}", inner, 0..4).prop_map(
                |map: BTreeMap<String, serde_json::Value>| serde_json::Value::Object(
                    map.into_iter().collect()
                )
            ),
        ]
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn validator_never_panics(value in json_value()) {
        let text = value.to_string();
        let _ = parse_manifest(text.as_bytes());
        let mut bytes = text.into_bytes();
        bytes.extend_from_slice(b"\n");
        let _ = parse_manifest(&bytes);
    }

    #[test]
    fn validator_never_panics_on_noise(bytes in prop::collection::vec(any::<u8>(), 0..4096)) {
        let _ = parse_manifest(&bytes);
        let _ = parse_manifest(&vec![b'{'; MAX_MANIFEST_BYTES + 1]);
    }

    #[test]
    fn authorize_is_symmetric_and_over_grant_never_authorizes(a in prop::collection::vec(capability(), 0..3), b in prop::collection::vec(capability(), 0..3)) {
        let forward = authorize(&a, &b);
        let backward = authorize(&b, &a);
        prop_assert_eq!(forward.is_ok(), backward.is_ok(), "a={:?} b={:?}", a, b);
        let mut extra = b.clone();
        extra.push(Capability::UiOutput);
        if forward.is_ok() {
            prop_assert!(authorize(&a, &extra).is_err(), "over-grant authorized: a={:?} b={:?}", a, b);
        }
    }

    #[test]
    fn redaction_never_emits_an_uncovered_key(grants in prop::collection::vec(capability(), 0..4), keys in prop::collection::vec("[a-z-]{0,8}", 0..6), kind_index in 0usize..8) {
        let mut fields = BTreeMap::new();
        for key in &keys {
            fields.insert(key.clone(), serde_json::json!("x"));
        }
        let mut event = Event { kind: EventKind::ALL[kind_index], fields };
        redact_event(&mut event, &grants);
        for key in event.fields.keys() {
            let covered = match field_capability(key) {
                Some(capability) => has(&grants, capability),
                None => is_public_field(key),
            };
            prop_assert!(covered, "key {key} emitted without a grant: {grants:?}");
        }
    }

    #[test]
    fn scope_matcher_agrees_with_a_brute_force_reference(pattern in "[/ab*?]{0,8}", path in "[/ab]{0,8}", workspace in "[a-z]{0,4}") {
        let Ok(root) = RootPattern::parse(&pattern) else {
            return Ok(());
        };
        let Some(local) = local_path(&format!("file://{path}")) else {
            return Ok(());
        };
        prop_assert_eq!(
            root.matches(&local),
            reference(root.text(), &local),
            "pattern {:?} ({:?}) vs path {:?} ({:?})",
            pattern,
            root.text(),
            path,
            local
        );
        let scope = Scope::parse(&format!("roots:{pattern},/zz")).unwrap();
        let expected = reference(root.text(), &local) || reference("/zz", &local);
        prop_assert_eq!(
            scope.allows(&format!("file://{path}"), Some(&workspace)),
            expected,
            "pattern {:?} vs path {:?}",
            pattern,
            path
        );
        let workspace_scope = Scope::parse(&format!("workspace:{workspace}")).ok();
        if let Some(scope) = workspace_scope {
            prop_assert_eq!(scope.allows(&format!("file://{path}"), Some(&workspace)), true);
            prop_assert_eq!(scope.allows(&format!("file://{path}"), None), false);
        }
    }
}
