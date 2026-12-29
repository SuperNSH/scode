//! Audit v3 follow-up (`research/notes/audit-v3-fix-ext-scope.md`): the `scope` of a consent
//! receipt is enforced — `roots:` patterns against the document uri at `editor.read`,
//! `workspace:` ids on `install` / `document` / `call` / `event` — invalid scopes are refused at
//! install, the `event` reply says why each extension was skipped, and a guest error string is
//! capped before it reaches the host.

mod common;

use common::*;
use scode_proto::{ErrorCode, ScodeError, ScodeResult};
use scode_service::ipc::{Delivered, Op};
use scode_service::supervisor::{ServiceHandle, Supervisor};

const GRANTED: &str = "editor.read outside the granted scope";

fn install_scoped(
    supervisor: &Supervisor,
    handle: &ServiceHandle,
    id: &str,
    grants: &[&str],
    scope: &str,
    workspace_id: Option<&str>,
) -> ScodeResult<Delivered> {
    let mut params = serde_json::json!({
        "id": id,
        "grants": grants,
        "scope": scope,
        "source": "policy",
    });
    if let Some(workspace_id) = workspace_id {
        params["workspaceId"] = serde_json::json!(workspace_id);
    }
    req(supervisor, handle, custom("install"), params)
}

fn push(
    supervisor: &Supervisor,
    handle: &ServiceHandle,
    uri: &str,
    text: &str,
    workspace_id: Option<&str>,
) -> ScodeResult<Delivered> {
    let mut params = serde_json::json!({
        "doc": {"uri": uri, "language-id": "rust", "revision": 1},
        "text": text,
    });
    if let Some(workspace_id) = workspace_id {
        params["workspaceId"] = serde_json::json!(workspace_id);
    }
    req(supervisor, handle, custom("document"), params)
}

fn read(
    supervisor: &Supervisor,
    handle: &ServiceHandle,
    id: &str,
    workspace_id: Option<&str>,
) -> ScodeResult<Delivered> {
    let mut params = serde_json::json!({"id": id, "op": "editor.read", "params": {}});
    if let Some(workspace_id) = workspace_id {
        params["workspaceId"] = serde_json::json!(workspace_id);
    }
    req(supervisor, handle, custom("call"), params)
}

fn event(
    supervisor: &Supervisor,
    handle: &ServiceHandle,
    id: &str,
    workspace_id: Option<&str>,
) -> ScodeResult<Delivered> {
    let mut params = serde_json::json!({"id": id, "event": {"kind": "command", "fields": {}}});
    if let Some(workspace_id) = workspace_id {
        params["workspaceId"] = serde_json::json!(workspace_id);
    }
    req(supervisor, handle, custom("event"), params)
}

fn served(delivered: &Delivered, expected: &str) {
    let text = ok(delivered)["result"].as_str().unwrap().to_owned();
    assert!(text.contains(expected), "{text:?}");
}

fn scope_refusal(delivered: &Delivered) -> ScodeError {
    let error = expect_err(delivered, ErrorCode::Permission);
    assert_eq!(error.message, GRANTED, "{error:?}");
    let detail = error.detail.as_deref().unwrap_or_default();
    assert!(detail.contains("denied: scope "), "{error:?}");
    error
}

fn install_readers(supervisor: &Supervisor, handle: &ServiceHandle, scopes: &[(&str, &str)]) {
    for (id, scope) in scopes {
        ok(&install_scoped(supervisor, handle, id, &["editor.read"], scope, None).unwrap());
        ok(&activate(supervisor, handle, id).unwrap());
    }
}

#[test]
fn global_scope_reads_any_document_without_a_workspace() {
    let dir = scratch("scope-global");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(
        &supervisor,
        packages_fd(&[scx(EDITOR_READ, &["editor.read"])]),
        true,
    )
    .unwrap();
    ok(&install_scoped(&supervisor, &handle, "g", &["editor.read"], "global", None).unwrap());
    ok(&activate(&supervisor, &handle, "g").unwrap());
    for (uri, workspace_id) in [
        ("file:///proj/a.rs", None),
        ("untitled:Untitled-1", None),
        ("file:///elsewhere/b.rs", Some("w9")),
    ] {
        ok(&push(&supervisor, &handle, uri, "first\nx", workspace_id).unwrap());
        served(
            &read(&supervisor, &handle, "g", workspace_id).unwrap(),
            "first\n",
        );
    }
    supervisor.close(&handle).unwrap();
}

#[test]
fn roots_scope_reads_inside_and_refuses_outside_without_refusing_the_push() {
    let dir = scratch("scope-roots");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(EDITOR_READ, &["editor.read"]),
        scx(EDITOR_READ, &["editor.read"]),
    ];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install_scoped(
        &supervisor,
        &handle,
        "r",
        &["editor.read"],
        "roots:/proj/**",
        None,
    )
    .unwrap());
    ok(&install_scoped(&supervisor, &handle, "g", &["editor.read"], "global", None).unwrap());
    ok(&activate(&supervisor, &handle, "r").unwrap());
    ok(&activate(&supervisor, &handle, "g").unwrap());
    ok(&push(&supervisor, &handle, "file:///proj/a.rs", "inside\nx", None).unwrap());
    served(&read(&supervisor, &handle, "r", None).unwrap(), "inside\n");
    ok(&push(
        &supervisor,
        &handle,
        "file:///elsewhere/b.rs",
        "outside\nx",
        None,
    )
    .unwrap());
    let error = scope_refusal(&read(&supervisor, &handle, "r", None).unwrap());
    assert!(
        error.detail.as_deref().unwrap().contains("roots:/proj/**"),
        "{error:?}"
    );
    served(&read(&supervisor, &handle, "g", None).unwrap(), "outside\n");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(
        status["extensions"][0]["scope"], "roots:/proj/**",
        "{status}"
    );
    assert_eq!(status["extensions"][0]["fault"], serde_json::Value::Null);
    assert_eq!(status["active"], 2, "{status}");
    supervisor.close(&handle).unwrap();
}

#[test]
fn roots_scope_denies_lexical_escapes_and_foreign_uris() {
    let dir = scratch("scope-escapes");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(
        &supervisor,
        packages_fd(&[scx(EDITOR_READ, &["editor.read"])]),
        true,
    )
    .unwrap();
    ok(&install_scoped(
        &supervisor,
        &handle,
        "r",
        &["editor.read"],
        "roots:/proj/**",
        None,
    )
    .unwrap());
    ok(&activate(&supervisor, &handle, "r").unwrap());
    for uri in [
        "file:///proj/../etc/passwd",
        "file:///proj/%2e%2e/etc/passwd",
        "file:///project/x.rs",
        "file:///projx",
        "file://server/share/a.rs",
        "untitled:Untitled-1",
        "/proj/a.rs",
    ] {
        ok(&push(&supervisor, &handle, uri, "secret\nx", None).unwrap());
        let error = scope_refusal(&read(&supervisor, &handle, "r", None).unwrap());
        assert!(
            error.detail.as_deref().unwrap().contains(uri),
            "{uri}: {error:?}"
        );
    }
    for uri in [
        "file:///proj/./src/../a.rs",
        "file://localhost/proj/a.rs",
        "file:///proj//a.rs",
        "file:///proj/a%20b.rs",
        "file:///proj/src/deep/x.rs",
        "file:///proj",
    ] {
        ok(&push(&supervisor, &handle, uri, "first\nx", None).unwrap());
        served(&read(&supervisor, &handle, "r", None).unwrap(), "first\n");
    }
    supervisor.close(&handle).unwrap();
}

#[test]
fn roots_patterns_star_star_question_and_directory_prefix() {
    let dir = scratch("scope-patterns");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(
        &supervisor,
        packages_fd(&vec![scx(EDITOR_READ, &["editor.read"]); 4]),
        true,
    )
    .unwrap();
    install_readers(
        &supervisor,
        &handle,
        &[
            ("dir", "roots:/proj"),
            ("src", "roots:/p*/src/*.rs"),
            ("q", "roots:/proj/a?.rs"),
            ("all", "roots:/proj/**"),
        ],
    );
    let cases: [(&str, &[&str], &[&str]); 9] = [
        ("file:///proj/a.rs", &["dir", "all"], &["src", "q"]),
        ("file:///proj/ab.rs", &["dir", "q", "all"], &["src"]),
        ("file:///proj/src/main.rs", &["dir", "src", "all"], &["q"]),
        (
            "file:///proj/src/nested/main.rs",
            &["dir", "all"],
            &["src", "q"],
        ),
        (
            "file:///project/src/main.rs",
            &["src"],
            &["dir", "q", "all"],
        ),
        ("file:///projx", &[], &["dir", "src", "q", "all"]),
        ("file:///proj", &["dir", "all"], &["src", "q"]),
        ("file:///proj/a/b/c.rs", &["dir", "all"], &["src", "q"]),
        ("file:///proj/abc.rs", &["dir", "all"], &["src", "q"]),
    ];
    for (uri, allowed, refused) in cases {
        ok(&push(&supervisor, &handle, uri, "text\nx", None).unwrap());
        for id in allowed {
            served(&read(&supervisor, &handle, id, None).unwrap(), "text\n");
        }
        for id in refused {
            scope_refusal(&read(&supervisor, &handle, id, None).unwrap());
        }
    }
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][0]["scope"], "roots:/proj", "{status}");
    assert_eq!(
        status["extensions"][2]["scope"], "roots:/proj/a?.rs",
        "{status}"
    );
    supervisor.close(&handle).unwrap();
}

#[test]
fn workspace_scope_needs_the_matching_workspace_id_on_every_request() {
    let dir = scratch("scope-workspace");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![
        scx(EDITOR_READ, &["editor.read"]),
        scx(EDITOR_READ, &["editor.read"]),
        scx(EDITOR_READ, &["editor.read"]),
        scx(EDITOR_READ, &["editor.read"]),
        scx(WELL_BEHAVED, &[]),
    ];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    for (workspace_id, what) in [(None, "none"), (Some("w2"), "w2")] {
        let error = expect_err(
            &install_scoped(
                &supervisor,
                &handle,
                "w",
                &["editor.read"],
                "workspace:w1",
                workspace_id,
            )
            .unwrap(),
            ErrorCode::Permission,
        );
        assert!(error.message.contains("workspace:w1"), "{what}: {error:?}");
    }
    ok(&install_scoped(
        &supervisor,
        &handle,
        "w",
        &["editor.read"],
        "workspace:w1",
        Some("w1"),
    )
    .unwrap());
    ok(&install_scoped(&supervisor, &handle, "g", &["editor.read"], "global", None).unwrap());
    ok(&install(&supervisor, &handle, "plain").unwrap());
    ok(&activate(&supervisor, &handle, "w").unwrap());
    ok(&activate(&supervisor, &handle, "g").unwrap());
    ok(&activate(&supervisor, &handle, "plain").unwrap());

    ok(&push(&supervisor, &handle, "file:///proj/a.rs", "first\nx", None).unwrap());
    let error = scope_refusal(&read(&supervisor, &handle, "w", Some("w1")).unwrap());
    assert!(
        error.detail.as_deref().unwrap().contains("workspace:w1"),
        "{error:?}"
    );
    ok(&push(
        &supervisor,
        &handle,
        "file:///proj/a.rs",
        "first\nx",
        Some("w2"),
    )
    .unwrap());
    scope_refusal(&read(&supervisor, &handle, "w", Some("w1")).unwrap());
    ok(&push(
        &supervisor,
        &handle,
        "file:///proj/a.rs",
        "first\nx",
        Some("w1"),
    )
    .unwrap());
    for workspace_id in [None, Some("w2")] {
        let error = expect_err(
            &read(&supervisor, &handle, "w", workspace_id).unwrap(),
            ErrorCode::Permission,
        );
        assert!(error.message.contains("workspace:w1"), "{error:?}");
    }
    served(
        &read(&supervisor, &handle, "w", Some("w1")).unwrap(),
        "first\n",
    );
    served(&read(&supervisor, &handle, "g", None).unwrap(), "first\n");

    let refused = expect_err(
        &event(&supervisor, &handle, "w", None).unwrap(),
        ErrorCode::Permission,
    );
    assert!(refused.message.contains("workspace:w1"), "{refused:?}");
    let one = ok(&event(&supervisor, &handle, "w", Some("w1")).unwrap());
    assert_eq!(one["delivered"][0]["id"], "w", "{one}");
    assert_eq!(one["skipped"], serde_json::json!([]), "{one}");
    let broadcast = ok(&event(&supervisor, &handle, "*", None).unwrap());
    let ids: Vec<&str> = broadcast["delivered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["g", "plain"], "{broadcast}");
    assert_eq!(
        broadcast["skipped"],
        serde_json::json!(["w"]),
        "{broadcast}"
    );
    assert_eq!(
        broadcast["skippedReasons"],
        serde_json::json!({"w": "scope"}),
        "{broadcast}"
    );
    let all = ok(&event(&supervisor, &handle, "*", Some("w1")).unwrap());
    assert_eq!(all["skipped"], serde_json::json!([]), "{all}");
    let ids: Vec<&str> = all["delivered"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["w", "g", "plain"], "{all}");
    assert_eq!(all["skippedReasons"], serde_json::json!({}), "{all}");
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][0]["scope"], "workspace:w1", "{status}");
    assert_eq!(status["extensions"][0]["active"], true);
    assert_eq!(status["extensions"][0]["fault"], serde_json::Value::Null);
    assert_eq!(status["active"], 3, "{status}");
    supervisor.close(&handle).unwrap();
}

#[test]
fn invalid_scopes_are_refused_at_install() {
    let dir = scratch("scope-invalid");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(EDITOR_READ, &["editor.read"]); 7];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    for scope in [
        "bogus",
        "roots:",
        "workspace:",
        "Global",
        "global:x",
        "roots:,/a",
    ] {
        let error = expect_err(
            &install_scoped(&supervisor, &handle, "x", &["editor.read"], scope, None).unwrap(),
            ErrorCode::Parse,
        );
        assert!(error.message.contains("scope"), "{scope}: {error:?}");
    }
    ok(&install_scoped(&supervisor, &handle, "r", &["editor.read"], "global", None).unwrap());
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["installed"], 1, "{status}");
    assert_eq!(status["extensions"][0]["id"], "r", "{status}");
    let receipts = ok(&req(
        &supervisor,
        &handle,
        custom("receipts"),
        serde_json::json!({}),
    )
    .unwrap());
    assert_eq!(receipts["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(receipts["receipts"][0]["scope"], "global");
    supervisor.close(&handle).unwrap();
}

#[test]
fn event_reply_names_why_each_extension_was_skipped() {
    let dir = scratch("skipped-reasons");
    let supervisor = Supervisor::new(config(&dir));
    let packages = vec![scx(WELL_BEHAVED, &[]), scx(WELL_BEHAVED, &[])];
    let handle = spawn(&supervisor, packages_fd(&packages), true).unwrap();
    ok(&install(&supervisor, &handle, "a").unwrap());
    ok(&install(&supervisor, &handle, "b").unwrap());
    ok(&activate(&supervisor, &handle, "a").unwrap());
    let broadcast = ok(&req(
        &supervisor,
        &handle,
        custom("event"),
        serde_json::json!({"id": "*", "event": {"kind": "command", "fields": {}}}),
    )
    .unwrap());
    assert_eq!(broadcast["delivered"][0]["id"], "a");
    assert_eq!(
        broadcast["skipped"],
        serde_json::json!(["b"]),
        "the array of ids stays"
    );
    assert_eq!(
        broadcast["skippedReasons"],
        serde_json::json!({"b": "inactive"}),
        "{broadcast}"
    );
    let one = ok(&req(
        &supervisor,
        &handle,
        custom("event"),
        serde_json::json!({"id": "b", "event": {"kind": "command", "fields": {}}}),
    )
    .unwrap());
    assert_eq!(one["delivered"], serde_json::json!([]));
    assert_eq!(one["skipped"], serde_json::json!(["b"]));
    assert_eq!(one["skippedReasons"], serde_json::json!({"b": "inactive"}));
    supervisor.close(&handle).unwrap();
}

#[test]
fn followup_3_guest_error_string_is_capped_before_it_reaches_the_host() {
    let dir = scratch("huge-error");
    let supervisor = Supervisor::new(config(&dir));
    let handle = spawn(&supervisor, packages_fd(&[scx(HUGE_ERROR, &[])]), true).unwrap();
    ok(&install(&supervisor, &handle, "h").unwrap());
    ok(&activate(&supervisor, &handle, "h").unwrap());
    let error = expect_err(
        &call(&supervisor, &handle, "h", "boom", serde_json::json!({})).unwrap(),
        ErrorCode::Parse,
    );
    assert!(
        error.message.starts_with("extension refused boom: bbbb"),
        "{}",
        &error.message[..40]
    );
    let detail = error.detail.as_deref().unwrap_or_default();
    assert!(
        detail.contains("16384") && detail.contains("102400"),
        "the detail names the cut and the real length: {error:?}"
    );
    assert!(
        error.message.len() <= 4096 && detail.len() <= 1024,
        "{error:?}"
    );
    assert_eq!(
        ok(&call(&supervisor, &handle, "h", "echo", serde_json::json!("x")).unwrap())["result"],
        "x"
    );
    let status = ok(&req(&supervisor, &handle, Op::Status, serde_json::json!({})).unwrap());
    assert_eq!(status["extensions"][0]["fault"], serde_json::Value::Null);
    assert_eq!(status["active"], 1);
    supervisor.close(&handle).unwrap();
}
