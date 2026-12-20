
#[doc(hidden)]
pub mod w84_poll_seam {
    use super::*;

    #[cfg(feature = "w83")]
    pub fn contested_of(
        app: &App,
        project: ProjectHandle,
        events: &[FsEvent],
    ) -> Vec<(PathBuf, PathBuf)> {
        let state = app.state.lock();
        let mut batch = FsBatch::new(&state, project);
        batch.enter_chunk(events);
        let mut contested: Vec<(PathBuf, PathBuf)> = batch.contested.into_iter().collect();
        contested.sort();
        contested
    }

    #[cfg(feature = "w83")]
    pub fn batch_flags(
        app: &App,
        project: ProjectHandle,
        chunks: &[Vec<FsEvent>],
    ) -> Vec<(PathBuf, PathBuf, bool, bool, bool)> {
        let mut state = app.state.lock();
        let mut batch = FsBatch::new(&state, project);
        let mut out = Vec::new();
        for chunk in chunks {
            batch.enter_chunk(chunk);
            for event in chunk {
                batch.process(
                    &mut state,
                    event.kind,
                    &event.path,
                    event.old_path.as_deref(),
                    &mut out,
                );
            }
            batch.settle_renames(&mut state, &mut out);
        }
        batch
            .renames
            .iter()
            .map(|rename| {
                (
                    rename.from.clone(),
                    rename.to.clone(),
                    rename.pending,
                    rename.deferred,
                    rename.announced,
                )
            })
            .collect()
    }

    #[cfg(feature = "w83")]
    pub fn chunked_batch(
        app: &App,
        project: ProjectHandle,
        chunks: &[Vec<FsEvent>],
    ) -> Vec<AppEvent> {
        let mut state = app.state.lock();
        let mut out = Vec::new();
        let mut batch = FsBatch::new(&state, project);
        for chunk in chunks {
            batch.enter_chunk(chunk);
            for event in chunk {
                batch.process(
                    &mut state,
                    event.kind,
                    &event.path,
                    event.old_path.as_deref(),
                    &mut out,
                );
            }
            batch.settle_renames(&mut state, &mut out);
        }
        if let Some(work) = batch.plan(&mut state, true, &mut out) {
            drop(state);
            let mut state = app.state.lock();
            work.resolve().apply(&mut state, &mut out);
        }
        out
    }
}
