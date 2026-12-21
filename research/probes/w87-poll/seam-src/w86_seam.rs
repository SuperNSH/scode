use crate::App;
use crate::types::ProjectHandle;
use scode_workspace::{FsEvent, WatchEvent};

/// Takes the project watcher's next emission (what `poll_events` would take next) without
/// processing it.
pub fn watcher_take(app: &App, project: ProjectHandle) -> Option<Result<Vec<FsEvent>, String>> {
    let mut state = app.state.lock();
    let proj = state.projects.get_mut(&project)?;
    let watcher = proj.watcher.as_mut()?;
    match watcher.poll() {
        Ok(Some(WatchEvent::Batch(events))) => Some(Ok(events)),
        Ok(Some(WatchEvent::RescanNeeded)) => Some(Err("RescanNeeded".to_string())),
        Ok(None) => None,
        Err(e) => Some(Err(format!("{e:?}"))),
    }
}

/// Queues a watcher batch for the project's next `poll_events`, as the poll loop does.
pub fn watcher_give(app: &App, project: ProjectHandle, events: Vec<FsEvent>) {
    let mut state = app.state.lock();
    if let Some(proj) = state.projects.get_mut(&project) {
        proj.pending_fs_events.extend(events);
    }
}

/// Appends one line per watcher batch the poll loop takes to the file named by
/// `W86_WATCH_LOG` (nothing when the variable is unset): the deliveries the app acts on.
pub fn note_batch(events: &[FsEvent]) {
    let Ok(path) = std::env::var("W86_WATCH_LOG") else {
        return;
    };
    use std::io::Write;
    let line = events
        .iter()
        .map(|e| {
            format!(
                "{:?}:{}{}",
                e.kind,
                e.path.display(),
                e.old_path
                    .as_ref()
                    .map(|o| format!(" <- {}", o.display()))
                    .unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(file, "[{line}]");
    }
}

/// Removes the project's watcher (injected events are then the only ones), as the W82 seam does.
pub fn take_watcher(app: &App, project: ProjectHandle) -> bool {
    app.state
        .lock()
        .projects
        .get_mut(&project)
        .is_some_and(|proj| proj.watcher.take().is_some())
}
