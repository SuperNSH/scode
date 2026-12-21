#![allow(dead_code)]
//! W87 — the W86 rows of package A through the seam, deterministically: the three deliveries
//! the real watcher produced for a folder swap followed by a file moved out of it (the stale
//! pre-swap source, the temp folder beside its removal, the bare `Created`), the halves of a
//! swap arriving in two emissions (the poll path, not the chunk boundary), and the two shapes of
//! the W86-01 capture.
use super::*;
use scode_workspace::FsEventKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn relp(p: &Path, root: &Path) -> String {
    p.strip_prefix(root).unwrap_or(p).display().to_string()
}

fn write(root: &Path, rel: &str, text: &str) -> PathBuf {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, text).unwrap();
    path
}

fn mv(root: &Path, from: &str, to: &str) {
    let target = root.join(to);
    std::fs::create_dir_all(target.parent().unwrap()).unwrap();
    std::fs::rename(root.join(from), &target).unwrap();
}

fn ev(kind: FsEventKind, path: &Path, old: Option<&Path>) -> scode_workspace::FsEvent {
    scode_workspace::FsEvent {
        kind,
        path: path.to_path_buf(),
        old_path: old.map(Path::to_path_buf),
        cookie: None,
    }
}

fn renamed(from: &Path, to: &Path) -> scode_workspace::FsEvent {
    ev(FsEventKind::Renamed, to, Some(from))
}

fn removed(path: &Path) -> scode_workspace::FsEvent {
    ev(FsEventKind::Removed, path, None)
}

fn created(path: &Path) -> scode_workspace::FsEvent {
    ev(FsEventKind::Created, path, None)
}

fn modified(path: &Path) -> scode_workspace::FsEvent {
    ev(FsEventKind::Modified, path, None)
}

struct Fix {
    root: PathBuf,
    base: PathBuf,
    app: Arc<App>,
    p: ProjectHandle,
}

fn open_fix(label: &str, files: &[(&str, &str)]) -> Fix {
    let fx = fixture(&format!("w87-{label}"));
    for (rel, text) in files {
        write(&fx.root, rel, text);
    }
    let app = Arc::new(new_app(&fx.storage));
    let p = open_untrusted(&app, &fx.root);
    super::w66::wait_watcher_installed(&app, p);
    seam86::take_watcher(&app, p);
    Fix {
        root: fx.root,
        base: fx.base,
        app,
        p,
    }
}

impl Fix {
    fn open(&self, rel: &str) -> DocHandle {
        self.app
            .open_document(self.p, &self.root.join(rel))
            .expect("open doc")
    }

    fn at(&self, rel: &str) -> PathBuf {
        self.root.join(rel)
    }

    fn emission(&self, events: &[scode_workspace::FsEvent]) -> Vec<AppEvent> {
        seam76::queue_events(&self.app, self.p, events.to_vec());
        let mut out = Vec::new();
        while seam::pending_len(&self.app, self.p) > 0 {
            out.extend(self.app.poll_events(Duration::from_millis(20)));
        }
        out
    }

    fn close(&self) {
        let _ = self.app.close_project(self.p, DirtyPolicy::Discard);
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

fn show(app: &App, root: &Path, doc: DocHandle) -> String {
    let info = app.document(doc).expect("info");
    let fs = seam::file_state(app, doc).expect("file state");
    format!(
        "path={} view={:?} text={:?} dirty={} deleted={} prompt={:?}",
        relp(&info.path, root),
        info.conflict,
        app.document_text(doc).unwrap_or_default(),
        info.dirty,
        fs.deleted,
        seam::move_prompt(app, doc).unwrap_or_default()
    )
}

struct Opened {
    rel: &'static str,
    text: String,
    disk: String,
    doc: DocHandle,
}

fn open_all(fx: &Fix, files: &[(&'static str, &str)], dirty: &[&str]) -> Vec<Opened> {
    files
        .iter()
        .map(|(rel, text)| {
            let doc = fx.open(rel);
            let buffer = if dirty.contains(rel) {
                let edited = format!("{text}USER\n");
                fx.app.document_edited(doc, &edited).expect("type");
                edited
            } else {
                text.to_string()
            };
            Opened {
                rel,
                text: buffer,
                disk: text.to_string(),
                doc,
            }
        })
        .collect()
}

fn landing(fx: &Fix, docs: &[Opened], truth: &[(&str, &str)]) -> (Vec<String>, String) {
    let mut wrong = Vec::new();
    let mut lines = Vec::new();
    for d in docs {
        let want = truth.iter().find(|(r, _)| *r == d.rel).map(|(_, t)| *t).unwrap_or("");
        let info = fx.app.document(d.doc).expect("info");
        let disk = std::fs::read_to_string(&info.path).unwrap_or_default();
        if relp(&info.path, &fx.root) != want || info.conflict != ConflictView::Clean || disk != d.disk {
            wrong.push(format!("{} => {}", d.rel, show(&fx.app, &fx.root, d.doc)));
        }
        lines.push(format!("{} => {} {:?}", d.rel, relp(&info.path, &fx.root), info.conflict));
    }
    (wrong, lines.join("; "))
}

fn counts(out: &[AppEvent], docs: &[DocHandle]) -> (usize, usize) {
    let offers = out
        .iter()
        .filter(|e| matches!(e, AppEvent::MoveCandidates { doc, .. } if docs.contains(doc)))
        .count();
    let conflicts = out
        .iter()
        .filter(|e| matches!(e, AppEvent::Conflict { doc, .. } if docs.contains(doc)))
        .count();
    (offers, conflicts)
}

const SWAP_FILES: [(&str, &str); 4] = [
    ("sub/f.txt", "F1\n"),
    ("sub/g.txt", "G1\n"),
    ("other/f.txt", "F2\n"),
    ("other/g.txt", "G2\n"),
];
const SWAP_TRUTH: [(&str, &str); 4] = [
    ("sub/f.txt", "other/f.txt"),
    ("sub/g.txt", "h.txt"),
    ("other/f.txt", "sub/f.txt"),
    ("other/g.txt", "sub/g.txt"),
];

fn swap_then_file_out_disk(fx: &Fix) {
    mv(&fx.root, "sub", "T");
    mv(&fx.root, "other", "sub");
    mv(&fx.root, "T", "other");
    mv(&fx.root, "other/g.txt", "h.txt");
}

fn stale_deliveries(failures: &mut Vec<String>) {
    let deliveries: [(&str, fn(&Fix) -> Vec<scode_workspace::FsEvent>); 3] = [
        (
            "the-stale-pre-swap-source",
            |fx: &Fix| {
                vec![
                    renamed(&fx.at("sub"), &fx.at("other")),
                    renamed(&fx.at("other"), &fx.at("sub")),
                    renamed(&fx.at("sub/g.txt"), &fx.at("h.txt")),
                ]
            },
        ),
        (
            "the-temp-folder-beside-its-removal",
            |fx: &Fix| {
                vec![
                    renamed(&fx.at("sub"), &fx.at("other")),
                    renamed(&fx.at("other"), &fx.at("sub")),
                    removed(&fx.at("T")),
                    renamed(&fx.at("T/g.txt"), &fx.at("h.txt")),
                ]
            },
        ),
        (
            "a-bare-created",
            |fx: &Fix| {
                vec![
                    renamed(&fx.at("sub"), &fx.at("other")),
                    renamed(&fx.at("other"), &fx.at("sub")),
                    created(&fx.at("h.txt")),
                ]
            },
        ),
    ];
    for (name, events_of) in deliveries {
        let fx = open_fix(&format!("delivery-{name}"), &SWAP_FILES);
        let docs = open_all(&fx, &SWAP_FILES, &[]);
        swap_then_file_out_disk(&fx);
        let out = fx.emission(&events_of(&fx));
        let handles: Vec<DocHandle> = docs.iter().map(|d| d.doc).collect();
        let (offers, conflicts) = counts(&out, &handles);
        let (wrong, landing_text) = landing(&fx, &docs, &SWAP_TRUTH);
        let g1 = docs[1].doc;
        let g2 = docs[3].doc;
        if name == "a-bare-created" {
            let g1_state = show(&fx.app, &fx.root, g1);
            let g2_state = show(&fx.app, &fx.root, g2);
            let candidates = out
                .iter()
                .filter_map(|e| match e {
                    AppEvent::MoveCandidates { doc, candidates } if *doc == g1 => Some(
                        candidates
                            .iter()
                            .map(|c| relp(&c.path, &fx.root))
                            .collect::<Vec<_>>(),
                    ),
                    _ => None,
                })
                .collect::<Vec<_>>();
            let candidate = g1_state.contains("view=DeletedOnDisk")
                && candidates == vec![vec!["h.txt".to_string()]]
                && g2_state.starts_with("path=sub/g.txt view=Clean text=\"G2\\n\"");
            let followed = fx.app.follow_move(g1, &fx.at("h.txt")).is_ok();
            let echo = {
                let mut all = Vec::new();
                let deadline = std::time::Instant::now() + Duration::from_millis(300);
                while std::time::Instant::now() < deadline {
                    all.extend(fx.app.poll_events(Duration::from_millis(20)));
                }
                all
            };
            let echo_stranded = echo.iter().any(|e| {
                matches!(e, AppEvent::Conflict { doc, view } if *doc == g1 && *view == ConflictView::DeletedOnDisk)
                    || matches!(e, AppEvent::MoveCandidates { doc, .. } if *doc == g1)
            });
            let (wrong_after, landing_after) = landing(&fx, &docs, &SWAP_TRUTH);
            check(
                failures,
                &format!("w87a-a-file-moved-out-of-a-swapped-folder-delivered-as-{name}-is-a-candidate-never-a-carry-and-the-follow-completes-it"),
                candidate && followed && wrong_after.is_empty() && offers == 1 && conflicts == 1 && !echo_stranded,
                format!(
                    "offers={offers} conflicts={conflicts} g1={g1_state} g2={g2_state} candidates={candidates:?} followed={followed} landing={landing_text} after_follow={landing_after} echo={echo:?}"
                ),
            );
        } else {
            check(
                failures,
                &format!("w87a-a-file-moved-out-of-a-swapped-folder-delivered-as-{name}-lands-each-document-on-its-own-file"),
                wrong.is_empty() && offers == 0 && conflicts == 0,
                format!("offers={offers} conflicts={conflicts} landing={landing_text} g1={} g2={}", show(&fx.app, &fx.root, g1), show(&fx.app, &fx.root, g2)),
            );
        }
        fx.close();
    }
}

fn split_swaps(failures: &mut Vec<String>) {
    for dirty in [false, true] {
        let fx = open_fix(&format!("file-swap-split-dirty{dirty}"), &[("a.txt", "A\n"), ("b.txt", "B\n")]);
        let docs = open_all(&fx, &[("a.txt", "A\n"), ("b.txt", "B\n")], if dirty { &["a.txt"] } else { &[] });
        mv(&fx.root, "a.txt", "t");
        mv(&fx.root, "b.txt", "a.txt");
        mv(&fx.root, "t", "b.txt");
        let first = fx.emission(&[renamed(&fx.at("a.txt"), &fx.at("b.txt"))]);
        let between = format!("{} | {}", show(&fx.app, &fx.root, docs[0].doc), show(&fx.app, &fx.root, docs[1].doc));
        let second = fx.emission(&[renamed(&fx.at("b.txt"), &fx.at("a.txt"))]);
        let (wrong, landing) = landing(&fx, &docs, &[("a.txt", "b.txt"), ("b.txt", "a.txt")]);
        let handles: Vec<DocHandle> = docs.iter().map(|d| d.doc).collect();
        let (offers, conflicts) = counts(&first.iter().chain(second.iter()).cloned().collect::<Vec<_>>(), &handles);
        check(
            failures,
            &format!("w87b-the-halves-of-a-file-swap-in-two-emissions-land-each-document-on-its-own-file-dirty{dirty}"),
            wrong.is_empty() && offers == 0 && conflicts == 0,
            format!("between={between} landing={landing} offers={offers} conflicts={conflicts}"),
        );
        fx.close();
    }
    {
        let fx = open_fix("folder-swap-split", &SWAP_FILES);
        let docs = open_all(&fx, &SWAP_FILES, &[]);
        mv(&fx.root, "sub", "T");
        mv(&fx.root, "other", "sub");
        mv(&fx.root, "T", "other");
        let first = fx.emission(&[renamed(&fx.at("sub"), &fx.at("other"))]);
        let between = docs
            .iter()
            .map(|d| show(&fx.app, &fx.root, d.doc))
            .collect::<Vec<_>>()
            .join(" | ");
        let second = fx.emission(&[renamed(&fx.at("other"), &fx.at("sub"))]);
        let (wrong, landing) = landing(
            &fx,
            &docs,
            &[
                ("sub/f.txt", "other/f.txt"),
                ("sub/g.txt", "other/g.txt"),
                ("other/f.txt", "sub/f.txt"),
                ("other/g.txt", "sub/g.txt"),
            ],
        );
        let handles: Vec<DocHandle> = docs.iter().map(|d| d.doc).collect();
        let (offers, conflicts) = counts(&first.iter().chain(second.iter()).cloned().collect::<Vec<_>>(), &handles);
        check(
            failures,
            "w87b-the-halves-of-a-folder-swap-in-two-emissions-land-each-document-on-its-own-file",
            wrong.is_empty() && offers == 0 && conflicts == 0,
            format!("between={between} landing={landing} offers={offers} conflicts={conflicts}"),
        );
        fx.close();
    }
    {
        let fx = open_fix("inner-swap-split", &SWAP_FILES);
        let docs = open_all(&fx, &SWAP_FILES, &[]);
        mv(&fx.root, "sub/f.txt", "sub/t.txt");
        mv(&fx.root, "sub/g.txt", "sub/f.txt");
        mv(&fx.root, "sub/t.txt", "sub/g.txt");
        mv(&fx.root, "sub", "T");
        mv(&fx.root, "other", "sub");
        mv(&fx.root, "T", "other");
        let first = fx.emission(&[renamed(&fx.at("sub/f.txt"), &fx.at("sub/g.txt"))]);
        let between = show(&fx.app, &fx.root, docs[0].doc);
        let second = fx.emission(&[
            renamed(&fx.at("sub/g.txt"), &fx.at("sub/f.txt")),
            renamed(&fx.at("sub"), &fx.at("other")),
            renamed(&fx.at("other"), &fx.at("sub")),
        ]);
        let (wrong, landing) = landing(
            &fx,
            &docs,
            &[
                ("sub/f.txt", "other/g.txt"),
                ("sub/g.txt", "other/f.txt"),
                ("other/f.txt", "sub/f.txt"),
                ("other/g.txt", "sub/g.txt"),
            ],
        );
        check(
            failures,
            "w87b-an-inner-file-swap-split-over-two-emissions-before-a-folder-swap-lands-each-document-on-its-own-file",
            wrong.is_empty(),
            format!("between={between} landing={landing}"),
        );
        fx.close();
    }
    {
        let fx = open_fix("inner-swap-then-folder-half", &SWAP_FILES);
        let docs = open_all(&fx, &SWAP_FILES, &[]);
        mv(&fx.root, "sub/f.txt", "sub/t.txt");
        mv(&fx.root, "sub/g.txt", "sub/f.txt");
        mv(&fx.root, "sub/t.txt", "sub/g.txt");
        mv(&fx.root, "sub", "T");
        mv(&fx.root, "other", "sub");
        mv(&fx.root, "T", "other");
        mv(&fx.root, "other/g.txt", "h.txt");
        let first = fx.emission(&[
            renamed(&fx.at("sub/f.txt"), &fx.at("sub/g.txt")),
            renamed(&fx.at("sub/g.txt"), &fx.at("sub/f.txt")),
            removed(&fx.at("T")),
            renamed(&fx.at("sub"), &fx.at("other")),
        ]);
        let between = show(&fx.app, &fx.root, docs[0].doc);
        let second = fx.emission(&[
            renamed(&fx.at("other"), &fx.at("sub")),
            removed(&fx.at("T")),
            renamed(&fx.at("T/g.txt"), &fx.at("h.txt")),
        ]);
        let (wrong, landing) = landing(
            &fx,
            &docs,
            &[
                ("sub/f.txt", "h.txt"),
                ("sub/g.txt", "other/f.txt"),
                ("other/f.txt", "sub/f.txt"),
                ("other/g.txt", "sub/g.txt"),
            ],
        );
        check(
            failures,
            "w87b-a-folder-swap-whose-second-half-is-the-next-emission-completes-after-the-inner-swap-and-the-stale-file-out",
            wrong.is_empty(),
            format!("between={between} landing={landing}"),
        );
        fx.close();
    }
    {
        let fx = open_fix("half-alone", &[("a.txt", "A\n"), ("b.txt", "B\n"), ("c.txt", "C\n")]);
        let docs = open_all(&fx, &[("a.txt", "A\n"), ("b.txt", "B\n")], &[]);
        mv(&fx.root, "a.txt", "t");
        mv(&fx.root, "b.txt", "a.txt");
        mv(&fx.root, "t", "b.txt");
        let first = fx.emission(&[renamed(&fx.at("a.txt"), &fx.at("b.txt"))]);
        let second = fx.emission(&[modified(&fx.at("c.txt"))]);
        let (a, b) = (&docs[0].doc, &docs[1].doc);
        let sa = show(&fx.app, &fx.root, *a);
        let sb = show(&fx.app, &fx.root, *b);
        let in_progress = seam78::batch_in_progress(&fx.app, fx.p);
        check(
            failures,
            "w87c-an-unpaired-half-never-applies-alone-and-is-dropped-at-the-next-emission",
            sa.contains("path=a.txt") && sb.contains("path=b.txt") && !sa.contains("deleted=true") && !sb.contains("deleted=true") && !in_progress,
            format!("first={first:?} second={second:?} after={sa} | {sb} in_progress={in_progress}"),
        );
        fx.close();
    }
}

fn captures(failures: &mut Vec<String>) {
    {
        let files: [(&str, &str); 4] = [("a.txt", "A\n"), ("b.txt", "B\n"), ("sub/inner/h.txt", "H\n"), ("other/k.txt", "K\n")];
        let opened: [&str; 3] = ["a.txt", "b.txt", "sub/inner/h.txt"];
        let fx = open_fix("capture-file-into-the-swapped-folder", &files);
        let docs: Vec<Opened> = opened
            .iter()
            .map(|rel| {
                let text = files.iter().find(|(r, _)| r == rel).expect("file").1;
                Opened {
                    rel,
                    text: text.to_string(),
                    disk: text.to_string(),
                    doc: fx.open(rel),
                }
            })
            .collect();
        mv(&fx.root, "sub/inner", "T");
        mv(&fx.root, "other", "sub/inner");
        mv(&fx.root, "T", "other");
        mv(&fx.root, "b.txt", "other/n.txt");
        let out = fx.emission(&[
            renamed(&fx.at("sub/inner"), &fx.at("other")),
            renamed(&fx.at("other"), &fx.at("sub/inner")),
            renamed(&fx.at("b.txt"), &fx.at("other/n.txt")),
        ]);
        let (wrong, landing) = landing(
            &fx,
            &docs,
            &[
                ("a.txt", "a.txt"),
                ("b.txt", "other/n.txt"),
                ("sub/inner/h.txt", "other/h.txt"),
                ("other/k.txt", "sub/inner/k.txt"),
            ],
        );
        let handles: Vec<DocHandle> = docs.iter().map(|d| d.doc).collect();
        let (offers, conflicts) = counts(&out, &handles);
        check(
            failures,
            "w87d-a-swap-whose-second-half-selects-nothing-captures-no-document-a-later-rename-moved-into-the-swapped-folder",
            wrong.is_empty() && offers == 0 && conflicts == 0,
            format!("landing={landing} offers={offers} conflicts={conflicts}"),
        );
        fx.close();
    }
}

pub fn run_all(failures: &mut Vec<String>) {
    for (name, body) in [
        ("deliveries", stale_deliveries as fn(&mut Vec<String>)),
        ("splits", split_swaps),
        ("captures", captures),
    ] {
        let before = failures.len();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| body(failures)));
        if result.is_err() && failures.len() == before {
            check(failures, &format!("w87-{name}-probe-panicked"), false, "the probe panicked (see the log)".to_string());
        }
    }
}
