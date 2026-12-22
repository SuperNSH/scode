
#[doc(hidden)]
pub mod w82_poll_seam {
    use super::*;

    pub fn inject_uneventful(
        app: &App,
        project: ProjectHandle,
        events: &[(FsEventKind, PathBuf, Option<PathBuf>)],
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        process_fs_batch(
            &mut state,
            project,
            &events
                .iter()
                .map(|(kind, path, old)| FsEvent {
                    kind: *kind,
                    path: path.clone(),
                    old_path: old.clone(),
                    cookie: None,
                })
                .collect::<Vec<_>>(),
            &mut out,
        );
        out
    }

    pub fn carry_onto_and_end(
        app: &App,
        project: ProjectHandle,
        carries: &[(DocHandle, PathBuf, PathBuf)],
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut batch = FsBatch::new(&state, project);
        for (doc, from, to) in carries {
            repath_doc_state(&mut state, project, *doc, from, to);
            batch.repathed.insert(*doc);
            batch.carried.insert(*doc, to.clone());
            batch.arrivals.push(*doc);
            batch.repathed_any = true;
            batch.touch(*doc, Touch::Observe);
            batch.tails.push((*doc, from.clone(), to.clone()));
        }
        let mut out = Vec::new();
        let work = batch.plan(&mut state, false, &mut out);
        drop(state);
        if let Some(work) = work {
            let mut state = app.state.lock();
            work.resolve().apply(&mut state, &mut out);
        }
        out
    }

    #[doc(hidden)]
    pub type CycleLink = (usize, PathBuf, PathBuf, Option<DocHandle>);

    pub fn chain_search(
        state: &mut AppState,
        project: ProjectHandle,
        events: &[(FsEventKind, PathBuf, Option<PathBuf>)],
    ) -> (usize, Option<Vec<CycleLink>>, usize) {
        let mut batch = FsBatch::new(state, project);
        let mut out = Vec::new();
        for (kind, path, old) in events {
            batch.process(state, *kind, path, old.as_deref(), &mut out);
        }
        let pending_before = batch.renames.iter().filter(|r| r.pending).count();
        let cycle = batch.blocked_cycle(state);
        (
            pending_before,
            cycle.map(|links| {
                links
                    .into_iter()
                    .map(|(index, carry)| {
                        (
                            index,
                            carry.pre_path,
                            carry.new_path,
                            carry.occupant,
                        )
                    })
                    .collect()
            }),
            out.len(),
        )
    }

    pub fn chain_search_app(
        app: &App,
        project: ProjectHandle,
        events: &[(FsEventKind, PathBuf, Option<PathBuf>)],
    ) -> (usize, Option<Vec<CycleLink>>, usize) {
        let mut state = app.state.lock();
        chain_search(&mut state, project, events)
    }
}
