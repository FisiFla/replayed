//! The native picker authorizes one local backup, restore or reconnect. The selection
//! never enters the webview's asset scope. A recorder in another process must also
//! respect the data-directory lock while sources are copied.
use crate::{AppPaths, AppState, CommandError, ErrorCode};
use replayed_recorder::lock::DataDirLock;
use replayed_store::{archive, LibraryRoots};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant, SystemTime};
use tauri::AppHandle;
use tauri_plugin_dialog::{DialogExt, FilePath};

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    Backup,
    Restore,
}

#[derive(Serialize)]
pub struct Report {
    pub folder: Option<String>,
    pub summary: archive::Summary,
}

// The store rejects the current clips and sessions folders. The static
// webview scope also includes thumbnails and the default clips folder,
// even after choosing a different library in Settings.
fn check_backup_scope(parent: &Path, paths: &AppPaths) -> Result<(), CommandError> {
    let invalid = || {
        CommandError::new(
            ErrorCode::InvalidInput,
            "Choose a local backup folder outside the clips and thumbnails folders.",
        )
    };
    if !archive::is_local_path(parent) {
        return Err(invalid());
    }
    let parent = parent.canonicalize().map_err(|_| invalid())?;
    for root in [
        &paths.thumbnails_dir,
        &paths.db_path.with_file_name("clips"),
    ] {
        if !archive::is_local_path(root)
            || (root.try_exists().map_err(|_| invalid())?
                && parent.starts_with(root.canonicalize().map_err(|_| invalid())?))
        {
            return Err(invalid());
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MissingSelection {
    kind: String,
    id: i64,
    stamp_ms: i64,
}

pub fn reconnect(
    state: &AppState,
    app: &AppHandle,
    selection: MissingSelection,
    job: crate::review::Job,
    progress: tauri::ipc::Channel<(u64, u64)>,
) -> Result<bool, CommandError> {
    if state.recorder().is_active()? {
        return Err(CommandError::new(
            ErrorCode::RecordingActive,
            "Stop recording and watching for games first.",
        ));
    }
    let item = state
        .with_deps_detached(crate::commands::list_missing)?
        .into_iter()
        .find(|row| {
            row.id == selection.id
                && row.kind == selection.kind
                && row.stamp_ms == selection.stamp_ms
        })
        .ok_or_else(|| {
            CommandError::new(
                ErrorCode::InvalidInput,
                "That recording changed. Check the missing files again.",
            )
        })?;
    if job.cancelled().load(Ordering::Acquire) {
        return Ok(false);
    }
    let (label, ext) = if item.kind == "screenshot" {
        ("PNG screenshot", "png")
    } else {
        ("MP4 video", "mp4")
    };
    let choice = app
        .dialog()
        .file()
        .set_title(format!("Locate the original for {}", item.name))
        .add_filter(label, &[ext])
        .blocking_pick_file();
    let source = match choice {
        Some(FilePath::Path(path)) => path,
        None => return Ok(false),
        _ => {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "Choose an original file on a local disk.",
            ))
        }
    };
    if job.cancelled().load(Ordering::Acquire) {
        return Ok(false);
    }
    let _exclusive = DataDirLock::acquire(state.data_dir()).map_err(|e| {
        CommandError::new(
            ErrorCode::RecordingActive,
            format!("Could not lock the recording library. {e:#}"),
        )
    })?;
    let mut report = report_progress(&job, &progress);
    state.with_deps_detached(|deps| crate::commands::reconnect(deps, &item, &source, &mut report))
}

fn report_progress<'a>(
    job: &'a crate::review::Job,
    progress: &'a tauri::ipc::Channel<(u64, u64)>,
) -> impl FnMut(u64, u64) -> bool + 'a {
    let mut last_update = None;
    move |done, total| {
        if job.cancelled().load(Ordering::Acquire) {
            return false;
        }
        if done == total
            || last_update.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(100))
        {
            if progress.send((done, total)).is_err() {
                return false;
            }
            last_update = Some(Instant::now());
        }
        true
    }
}

pub fn run(
    state: &AppState,
    app: &AppHandle,
    operation: Operation,
    transfer: crate::review::Job,
    progress: tauri::ipc::Channel<(u64, u64)>,
) -> Result<Option<Report>, CommandError> {
    if transfer.cancelled().load(Ordering::Acquire) {
        return Ok(None);
    }
    let title = match operation {
        Operation::Backup => "Where should replayed create the backup folder?",
        Operation::Restore => "Choose a replayed backup to restore into the empty library",
    };
    if state.recorder().is_active()? {
        return Err(CommandError::new(
            ErrorCode::RecordingActive,
            "Stop recording and watching for games first.",
        ));
    }
    let choice = app.dialog().file().set_title(title).blocking_pick_folder();
    let dir = match choice {
        Some(FilePath::Path(path)) => path,
        None => return Ok(None),
        _ => {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "Choose a local folder.",
            ))
        }
    };

    if transfer.cancelled().load(Ordering::Acquire) {
        return Ok(None);
    }
    let _exclusive = DataDirLock::acquire(state.data_dir()).map_err(|e| {
        CommandError::new(
            ErrorCode::RecordingActive,
            format!("Could not lock the recording library. {e:#}"),
        )
    })?;

    state.with_deps_detached(|deps| {
        let roots = LibraryRoots::new(&deps.paths.clips_dir, &deps.paths.sessions_dir);
        let mut report = report_progress(&transfer, &progress);
        let mut folder = None;
        let result = match operation {
            Operation::Backup => {
                check_backup_scope(&dir, deps.paths)?;
                let stamp = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .map_err(|_| CommandError::new(ErrorCode::Io, "Check the system clock."))?;
                let name = format!("replayed-backup-{}", stamp.as_millis());
                let destination = dir.join(&name);
                folder = Some(name);
                archive::backup(deps.store, &roots, &destination, &mut report)
            }
            Operation::Restore => archive::restore(deps.store, &roots, &dir, &mut report),
        };
        let summary = result.map_err(|e| CommandError::new(ErrorCode::Io, format!("{e:#}")))?;
        Ok(Some(Report { summary, folder }))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_playback_roots_cannot_expose_an_archive_after_switching_clip_folders() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let data = base.join("data");
        let custom = base.join("custom");
        let paths = AppPaths::resolve(&data, custom.to_str().unwrap());
        for root in [data.join("clips"), paths.thumbnails_dir.clone()] {
            let nested = root.join("backups");
            std::fs::create_dir_all(&nested).unwrap();
            assert!(check_backup_scope(&root, &paths).is_err());
            assert!(check_backup_scope(&nested, &paths).is_err());
        }
        let other = base.join("backups");
        std::fs::create_dir(&other).unwrap();
        check_backup_scope(&other, &paths).unwrap();
    }
}
