use crate::App;
use crate::types::{AppEvent, ProjectHandle};

pub fn queued_events_len(app: &App) -> usize {
    app.state.lock().events.len()
}

pub fn surface_missing(app: &App, project: ProjectHandle) -> Vec<AppEvent> {
    let mut state = app.state.lock();
    let mut out = Vec::new();
    crate::poll::surface_missing_docs(&mut state, project, &mut out);
    out
}
