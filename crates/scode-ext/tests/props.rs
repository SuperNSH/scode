//! Property tests over untrusted input: the manifest validator never panics, `authorize` is
//! symmetric (a grant set that authorizes one way authorizes the other way, and an over-grant
//! never does), and `redact_event` never emits a key the grants do not cover.

use std::collections::BTreeMap;

use proptest::prelude::*;
use scode_ext::capability::{
    Capability, Event, EventKind, authorize, field_capability, has, is_public_field, redact_event,
};
use scode_ext::manifest::{MAX_MANIFEST_BYTES, parse_manifest};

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
}
