#!/usr/bin/env bash
# The seam = the audited tree's crates/scode-app/src + this probe's seam files; w82_poll_seam.rs and
# w84_poll_seam.rs are appended to the copy of poll.rs (private access to FsBatch; the W83-only
# helpers of w84_poll_seam.rs sit behind the seam crate's `w83` feature, so the same files compile
# on a pre-W83 base). STRIP=w82 removes the w82 seams (bases where that poll seam does not
# compile); STRIP=w80 also drops the w80 group (bases older than W79: no DocumentClosed).
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
root=${1:-$(cd "$here/../../.." && pwd)}
rm -rf "$here/seam/src"
mkdir -p "$here/seam/src"
cp -r "$root/crates/scode-app/src/." "$here/seam/src/"
python3 - "$here/seam/src/poll.rs" <<'PYEOF'
import sys
p = sys.argv[1]
s = open(p).read()
old = """                        Some(WatchEvent::Batch(events)) => {
                            if let Some(proj) = state.projects.get_mut(&handle) {
                                proj.pending_fs_events.extend(events);
                            }
                        }
"""
new = """                        Some(WatchEvent::Batch(events)) => {
                            crate::w86_seam::note_batch(&events);
                            if let Some(proj) = state.projects.get_mut(&handle) {
                                proj.pending_fs_events.extend(events);
                            }
                        }
"""
if s.count(old) == 1:
    s = s.replace(old, new)
else:
    print("seam patch skipped (anchor not found):", repr(old[:60]))
old2 = """    fn rename_candidates(&self, state: &AppState, from: &Path) -> Vec<(DocHandle, PathBuf)> {
        let mut selected: Vec<(DocHandle, PathBuf)> = Vec::new();
"""
new2 = """    fn rename_candidates(&self, state: &AppState, from: &Path) -> Vec<(DocHandle, PathBuf)> {
        if std::env::var_os("W86_TRACE").is_some() {
            let docs: Vec<(DocHandle, PathBuf, bool)> = state.docs.values().filter(|e| e.project == self.project).map(|e| (e.handle, e.path.clone(), e.file_state.deleted)).collect();
            eprintln!("W86_TRACE rename_candidates from={from:?} snapshot={:?} repathed={:?} docs={docs:?}", self.snapshot, self.repathed);
        }
        let mut selected: Vec<(DocHandle, PathBuf)> = Vec::new();
"""
if s.count(old2) == 1:
    s = s.replace(old2, new2)
else:
    print("seam patch skipped (anchor not found):", repr(old2[:60]))
old3 = """        let path_c = to;
        let plan = self.plan_rename(state, index).unwrap_or_default();
"""
new3 = """        let path_c = to;
        let plan = self.plan_rename(state, index).unwrap_or_default();
        if std::env::var_os("W86_TRACE").is_some() {
            eprintln!("W86_TRACE apply_rename index={index} from={old_c:?} to={path_c:?} announce={announce} only={only:?} plan={plan:?}");
        }
"""
if s.count(old3) == 1:
    s = s.replace(old3, new3)
else:
    print("seam patch skipped (anchor not found):", repr(old3[:60]))
old4 = """                Step::Carry(Carry { new_path, .. }) => {
                    if let Some(occupant) = occupant_at(state, project, &new_path, doc)
"""
new4 = """                Step::Carry(Carry { new_path, .. }) => {
                    if std::env::var_os("W86_TRACE").is_some() {
                        let occupants: Vec<(DocHandle, PathBuf, bool)> = state.docs.values().filter(|e| e.project == project && e.path == new_path && e.handle != doc).map(|e| (e.handle, e.path.clone(), e.file_state.deleted)).collect();
                        eprintln!("W86_TRACE carry step doc={doc:?} pre={pre_path:?} new={new_path:?} occupants={occupants:?}");
                    }
                    if let Some(occupant) = occupant_at(state, project, &new_path, doc)
"""
if s.count(old4) == 1:
    s = s.replace(old4, new4)
else:
    print("seam patch skipped (anchor not found):", repr(old4[:60]))
old7 = """pub(crate) fn surface_missing_docs(
    state: &mut AppState,
    project: ProjectHandle,
    out: &mut Vec<AppEvent>,
) {
"""
new7 = """pub(crate) fn surface_missing_docs(
    state: &mut AppState,
    project: ProjectHandle,
    out: &mut Vec<AppEvent>,
) {
    if std::env::var_os("W86_TRACE").is_some() {
        eprintln!("W86_TRACE surface_missing_docs thread={:?} project={project:?}", std::thread::current().name());
    }
"""
if s.count(old7) == 1:
    s = s.replace(old7, new7)
else:
    print("seam patch skipped (anchor not found):", repr(old7[:60]))
old8 = """fn unexplained_removals(
    state: &mut AppState,
    project: ProjectHandle,
    docs: &[DocHandle],
    out: &mut Vec<AppEvent>,
) -> bool {
"""
new8 = """fn unexplained_removals(
    state: &mut AppState,
    project: ProjectHandle,
    docs: &[DocHandle],
    out: &mut Vec<AppEvent>,
) -> bool {
    if std::env::var_os("W86_TRACE").is_some() {
        eprintln!("W86_TRACE unexplained_removals thread={:?} project={project:?} docs={docs:?}", std::thread::current().name());
    }
"""
if s.count(old8) == 1:
    s = s.replace(old8, new8)
else:
    print("seam patch skipped (anchor not found):", repr(old8[:60]))
old6 = """        if touched.is_empty() && reoffer.is_empty() && tails.is_empty() {
            return None;
        }
        Some(Self {
            snapshot,
            fs,
            touched,
"""
new6 = """        if std::env::var_os("W86_TRACE").is_some() {
            eprintln!("W86_TRACE FsBatchWork::plan thread={:?} project={project:?} touched={:?} reoffer={reoffer:?}", std::thread::current().name(), touched.iter().map(|t| (t.doc, t.path.clone(), t.touch)).collect::<Vec<_>>());
        }
        if touched.is_empty() && reoffer.is_empty() && tails.is_empty() {
            return None;
        }
        Some(Self {
            snapshot,
            fs,
            touched,
"""
if s.count(old6) == 1:
    s = s.replace(old6, new6)
else:
    print("seam patch skipped (anchor not found):", repr(old6[:60]))
old5 = """    fn release_collisions(&mut self, state: &mut AppState, out: &mut Vec<AppEvent>) {
        let project = self.project;
        let mut leaving: Vec<DocHandle> = Vec::new();
"""
new5 = """    fn release_collisions(&mut self, state: &mut AppState, out: &mut Vec<AppEvent>) {
        let project = self.project;
        let mut leaving: Vec<DocHandle> = Vec::new();
        if std::env::var_os("W86_TRACE").is_some() {
            eprintln!("W86_TRACE release_collisions at {:?} shared={:?} docs={:?}", std::time::Instant::now(), shared_document_paths(state, project), state.docs.values().filter(|e| e.project == project).map(|e| (e.handle, e.path.clone(), e.file_state.deleted)).collect::<Vec<_>>());
        }
"""
if s.count(old5) == 1:
    s = s.replace(old5, new5)
else:
    print("seam patch skipped (anchor not found):", repr(old5[:60]))
open(p, "w").write(s)
print("seam poll.rs: watcher batches noted through w86_seam::note_batch; W86_TRACE hooks in rename_candidates / apply_rename / the carry step / release_collisions")
PYEOF
for f in w55 w74 w75 w76 w77 w78 w79; do cp "$here/seam-src/${f}_seam.rs" "$here/seam/src/"; done
if [ "${STRIP:-}" != "w80" ]; then
  cp "$here/seam-src/w80_seam.rs" "$here/seam/src/w80_seam.rs"
  printf '\n#[doc(hidden)]\npub mod w80_seam;\n' >> "$here/seam/src/lib.rs"
fi
if [ "${STRIP:-}" != "w80" ] && [ "${STRIP:-}" != "w82" ]; then
  cp "$here/seam-src/w82_seam.rs" "$here/seam/src/w82_seam.rs"
  cat "$here/seam-src/w82_poll_seam.rs" >> "$here/seam/src/poll.rs"
  printf '\n#[doc(hidden)]\npub mod w82_seam;\n#[doc(hidden)]\npub use crate::poll::w82_poll_seam;\n' >> "$here/seam/src/lib.rs"
fi
cp "$here/seam-src/w84_seam.rs" "$here/seam/src/w84_seam.rs"
cp "$here/seam-src/w86_seam.rs" "$here/seam/src/w86_seam.rs"
cat "$here/seam-src/w84_poll_seam.rs" >> "$here/seam/src/poll.rs"
printf '\n#[doc(hidden)]\npub mod w84_seam;\n#[doc(hidden)]\npub use crate::poll::w84_poll_seam;\n#[doc(hidden)]\npub mod w86_seam;\n' >> "$here/seam/src/lib.rs"
printf '\n#[doc(hidden)]\npub mod w55_seam;\n#[doc(hidden)]\npub mod w74_seam;\n#[doc(hidden)]\npub mod w75_seam;\n#[doc(hidden)]\npub mod w76_seam;\n#[doc(hidden)]\npub mod w77_seam;\n#[doc(hidden)]\npub mod w78_seam;\n#[doc(hidden)]\npub mod w79_seam;\n' >> "$here/seam/src/lib.rs"
python3 - "$here/seam/src/project.rs" <<'PYEOF'
import sys
p = sys.argv[1]
s = open(p).read()
old = """                        crate::poll::process_fs_batch(
                            &mut st,
                            handle,
                            &buffered,
                            &mut reconcile_events,
                        );
                        crate::poll::surface_missing_docs(&mut st, handle, &mut reconcile_events);
"""
new = """                        if let Some(path) = std::env::var_os("W86_WATCH_LOG") {
                            use std::io::Write;
                            if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
                                let _ = writeln!(file, "[installer drained at {:?}: {:?}]", format!("{:?}", std::time::Instant::now()), buffered.iter().map(|e| (e.kind, e.path.clone(), e.old_path.clone())).collect::<Vec<_>>());
                            }
                        }
                        if std::env::var_os("W86_TRACE").is_some() {
                            let docs: Vec<(crate::types::DocHandle, PathBuf, bool)> = st.docs.values().filter(|d| d.project == handle).map(|d| (d.handle, d.path.clone(), d.file_state.deleted)).collect();
                            eprintln!("W86_TRACE installer final phase at {:?}: buffered={buffered:?} docs={docs:?}", std::time::Instant::now());
                        }
                        crate::poll::process_fs_batch(
                            &mut st,
                            handle,
                            &buffered,
                            &mut reconcile_events,
                        );
                        crate::poll::surface_missing_docs(&mut st, handle, &mut reconcile_events);
"""
if s.count(old) == 1:
    s = s.replace(old, new)
else:
    print("seam patch skipped (anchor not found):", repr(old[:60]))
old2 = """                        st.events.extend(reconcile_events);
                        hub.notify_poll();
"""
new2 = """                        if std::env::var_os("W86_TRACE").is_some() {
                            eprintln!("W86_TRACE installer replay at {:?}: replay={replay:?} events={reconcile_events:?}", std::time::Instant::now());
                        }
                        st.events.extend(reconcile_events);
                        hub.notify_poll();
"""
if s.count(old2) == 1:
    s = s.replace(old2, new2)
else:
    print("seam patch skipped (anchor not found):", repr(old2[:60]))
open(p, "w").write(s)
print("seam project.rs: W86_TRACE hooks around the installer's final phase")
PYEOF
echo "seam rebuilt from $root/crates/scode-app/src at $(git -C "$root" rev-parse --short HEAD)"
diff -rq "$root/crates/scode-app/src" "$here/seam/src" || true
