//! Restore a missing file to its existing row. The picker supplies only the
//! source. The destination is derived entirely from the current library.

use super::{
    staging::{claim_finished, Stage},
    CommandError, Deps, ErrorCode,
};
use replayed_store::archive::{
    guard_reconnection, is_local_path, local_directory_id, reserved_scratch_dirs, stage_recording,
};
use replayed_store::{CLIP_KIND_CLIP, CLIP_KIND_SCREENSHOT, SESSION_MODE_SESSION};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

const SESSION: &str = "session";
const FREE_RESERVE: u64 = 128 * 1024 * 1024;
const MAX_VIDEO: u64 = 512 * 1024 * 1024 * 1024;
const MAX_PNG: u64 = 256 * 1024 * 1024;
const MAX_SAFE_NUMBER: i64 = (1 << 53) - 1;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct MissingRecording {
    pub kind: &'static str,
    pub id: i64,
    pub stamp_ms: i64,
    pub name: String,
    pub size_bytes: u64,
    #[serde(skip)]
    path: PathBuf,
    #[serde(skip)]
    duration_ms: u64,
    #[serde(skip)]
    root_id: (u64, u64),
}

fn invalid(message: &str) -> CommandError {
    CommandError::new(ErrorCode::InvalidInput, message)
}

// Compare reservations without opening arbitrary paths from the database.
// In particular, account for Windows case, separators and verbatim drives.
fn key(path: &Path) -> PathBuf {
    let raw = path.to_string_lossy().to_lowercase().replace('\\', "/");
    let mut result = PathBuf::new();
    for part in Path::new(raw.strip_prefix("//?/").unwrap_or(&raw)).components() {
        match part {
            std::path::Component::ParentDir => {
                result.pop();
            }
            std::path::Component::Normal(name) => {
                result.push(name.to_string_lossy().trim_end_matches([' ', '.']))
            }
            _ => result.push(part),
        }
    }
    result
}

fn eligible_name(name: &str, kind: &str) -> bool {
    if kind == SESSION {
        return crate::paths::is_session_name(name, true);
    }
    let lower = name.to_ascii_lowercase();
    let suffix = if kind == CLIP_KIND_SCREENSHOT {
        ".png"
    } else {
        ".mp4"
    };
    let Some(stem) = lower.strip_suffix(suffix) else {
        return false;
    };
    let device = stem.split('.').next().unwrap_or("").trim_end();
    !stem.is_empty()
        && !stem.starts_with(['.', ' '])
        && !stem.starts_with("seg-")
        && ![".part", ".tmp", ".partial"]
            .iter()
            .any(|suffix| stem.ends_with(suffix))
        && stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_. ".contains(&b))
        && !matches!(device, "con" | "aux" | "prn" | "nul")
        && !matches!(
            device.as_bytes(),
            [b'c', b'o', b'm', b'0'..=b'9'] | [b'l', b'p', b't', b'0'..=b'9']
        )
}

pub fn list_missing(deps: &Deps<'_>) -> Result<Vec<MissingRecording>, CommandError> {
    inventory(deps, None)
}

fn inventory(
    deps: &Deps<'_>,
    selected: Option<(&MissingRecording, &Path)>,
) -> Result<Vec<MissingRecording>, CommandError> {
    let db = |e| CommandError::store("Checking the recording library", e);
    let mut reservations = HashMap::<PathBuf, usize>::new();
    for path in deps.store.reserved_file_paths().map_err(db)? {
        *reservations.entry(key(Path::new(&path))).or_default() += 1;
    }
    let scratch: HashSet<_> = reserved_scratch_dirs(deps.store)
        .map_err(db)?
        .iter()
        .map(|p| key(p))
        .collect();
    let workspace = |path: &Path| path.ancestors().any(|dir| scratch.contains(dir));
    if let Some((_, source)) = selected {
        let source = key(source);
        if reservations.contains_key(&source) || workspace(&source) {
            return Err(invalid(
                "Choose an independent copy outside the recording workspace.",
            ));
        }
    }
    let trashed: HashSet<_> = deps
        .store
        .clip_organization()
        .map_err(db)?
        .into_iter()
        .filter(|row| row.trashed_at_ms.is_some())
        .map(|row| row.id)
        .collect();
    let clips = &deps.paths.clips_dir;
    let sessions = &deps.paths.sessions_dir;
    let clip_root = local_directory_id(clips).ok();
    let session_root = local_directory_id(sessions).ok();
    let mut missing = Vec::new();
    let mut consider =
        |kind: &'static str, id, stamp_ms, size_bytes, duration_ms, path: PathBuf| {
            let limit = if kind == CLIP_KIND_SCREENSHOT {
                MAX_PNG
            } else {
                MAX_VIDEO
            };
            if !(1..=MAX_SAFE_NUMBER).contains(&id)
                || !(0..=MAX_SAFE_NUMBER).contains(&stamp_ms)
                || !(24..=limit).contains(&size_bytes)
            {
                return;
            }
            let (root, Some(root_id)) = (if kind == SESSION {
                (sessions, session_root)
            } else {
                (clips, clip_root)
            }) else {
                return;
            };
            let Some(name) = path.file_name().and_then(|v| v.to_str()) else {
                return;
            };
            let alias = key(&path);
            if root.join(name).as_os_str() != path.as_os_str()
                || !eligible_name(name, kind)
                || reservations.get(&alias) != Some(&1)
                || workspace(&alias)
                || !is_local_path(&path)
                || !path
                    .symlink_metadata()
                    .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
            {
                return;
            }
            missing.push(MissingRecording {
                kind,
                id,
                stamp_ms,
                size_bytes,
                duration_ms,
                root_id,
                name: name.into(),
                path,
            });
        };
    // The publication guard only needs the selected row's metadata. Name
    // reservations above still cover every recording and pending deletion.
    let (clips, sessions) = match selected {
        Some((item, _)) if item.kind == SESSION => (
            Vec::new(),
            deps.store
                .get_session(item.id)
                .map_err(db)?
                .into_iter()
                .collect(),
        ),
        Some((item, _)) => (
            deps.store
                .get_clip(item.id)
                .map_err(db)?
                .into_iter()
                .collect(),
            Vec::new(),
        ),
        None => (
            deps.store.list_clips().map_err(db)?,
            deps.store.list_sessions().map_err(db)?,
        ),
    };
    for clip in clips {
        if trashed.contains(&clip.id) {
            continue;
        }
        let kind = match clip.kind.as_str() {
            CLIP_KIND_CLIP if clip.duration_ms > 0 && clip.codec != "png" => CLIP_KIND_CLIP,
            CLIP_KIND_SCREENSHOT
                if clip.started_at_ms == 0 && clip.duration_ms == 0 && clip.codec == "png" =>
            {
                CLIP_KIND_SCREENSHOT
            }
            _ => continue,
        };
        consider(
            kind,
            clip.id,
            clip.created_at_ms,
            clip.size_bytes,
            clip.duration_ms,
            clip.path,
        );
    }
    for session in sessions {
        if session.mode == SESSION_MODE_SESSION
            && session
                .ended_at_ms
                .is_some_and(|end| end >= session.started_at_ms)
            && session.duration_ms >= 0
            && session.size_bytes > 0
        {
            if let Some(path) = session.final_path {
                consider(
                    SESSION,
                    session.id,
                    session.started_at_ms,
                    session.size_bytes as u64,
                    session.duration_ms as u64,
                    path.into(),
                );
            }
        }
    }
    Ok(missing)
}

fn recheck(deps: &Deps<'_>, item: &MissingRecording, source: &Path) -> Result<(), CommandError> {
    if !inventory(deps, Some((item, source)))?.contains(item) {
        return Err(invalid(
            "The recording or its destination changed. Check missing files again.",
        ));
    }
    Ok(())
}

pub fn reconnect(
    deps: &Deps<'_>,
    item: &MissingRecording,
    source: &Path,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<bool, CommandError> {
    let screenshot = item.kind == CLIP_KIND_SCREENSHOT;
    let ext = if screenshot { "png" } else { "mp4" };
    if !source
        .extension()
        .is_some_and(|v| v.eq_ignore_ascii_case(ext))
        || !is_local_path(source)
    {
        return Err(invalid(
            "Choose the original file on a local disk without links.",
        ));
    }
    recheck(deps, item, source)?;
    let bins = deps.binaries()?;
    let bytes = item.size_bytes;
    if !progress(0, bytes) {
        return Ok(false);
    }
    let parent = item
        .path
        .parent()
        .ok_or_else(|| invalid("Missing recording folder."))?;
    if fs4::available_space(parent)
        .map_err(|e| CommandError::io("Checking disk space", parent, e))?
        < bytes + FREE_RESERVE
    {
        return Err(invalid("Free more disk space for the original recording."));
    }
    let mut stage = Stage::new(parent, "reconnect-")?;
    let staged = stage.path().join(format!("copy.{ext}"));
    let mut cancelled = false;
    let result = stage_recording(source, &staged, bytes, screenshot, &mut |done, total| {
        cancelled = !progress(done.min(total - 1), total);
        !cancelled
    });
    if cancelled {
        return Ok(false);
    }
    let media = |e| CommandError::media("Checking the original recording", e);
    let (original, copy) = result.map_err(media)?;
    let copy = stage.adopt(&staged, copy)?;
    let checked = replayed_media::import::check_reconnected(
        bins,
        &mut copy.open(&staged).map_err(media)?,
        (!screenshot).then_some(item.duration_ms),
        || {
            cancelled = !progress(bytes - 1, bytes);
            cancelled
        },
    );
    if cancelled {
        return Ok(false);
    }
    checked.map_err(media)?;
    if !progress(bytes, bytes) {
        return Ok(false);
    }
    let _guard = guard_reconnection(deps.store)
        .map_err(|e| CommandError::store("Checking the original recording row", e))?;
    recheck(deps, item, source)?;
    let _original = original.open(source).map_err(media)?;
    if !claim_finished(&staged, &item.path, copy)? {
        return Err(invalid(
            "Another file already occupies the recording destination.",
        ));
    }
    copy.open(&item.path).map_err(media)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::Fixture;
    use replayed_store::{NewClip, NewEvent, NewScreenshot};
    use std::fs;

    fn missing_video() -> (Fixture, MissingRecording, PathBuf) {
        let f = Fixture::new();
        let (id, path) = f.add_real_clip("clip-1.mp4", 2);
        let source = f.paths.db_path.with_file_name("renamed.mp4");
        fs::rename(&path, &source).unwrap();
        let mut missing = list_missing(&f.deps()).unwrap();
        assert_eq!(missing.len(), 1);
        let item = missing.pop().unwrap();
        assert_eq!(item.id, id);
        assert_eq!(item.kind, "clip");
        assert_eq!(item.name, "clip-1.mp4");
        assert_eq!(
            serde_json::to_value(&item)
                .unwrap()
                .as_object()
                .unwrap()
                .len(),
            5
        );
        (f, item, source)
    }

    #[test]
    fn a_renamed_original_restores_only_the_file_and_preserves_every_row() {
        let (f, item, source) = missing_video();
        f.store.set_favourite(item.id, true).unwrap();
        f.store.set_clip_title(item.id, "Final").unwrap();
        f.store.set_clip_tags(item.id, &["ranked".into()]).unwrap();
        f.store
            .insert_event(&NewEvent {
                session_id: None,
                clip_id: Some(item.id),
                at_ms: 500,
                kind: "kill".into(),
                payload: None,
            })
            .unwrap();
        let rows = f.store.list_clips().unwrap();
        let events = f.store.list_events().unwrap();
        let bytes = fs::read(&source).unwrap();
        let mut last = 0;
        assert!(reconnect(&f.deps(), &item, &source, &mut |done, total| {
            assert_eq!(total, item.size_bytes);
            assert!((last..=total).contains(&done));
            last = done;
            true
        })
        .unwrap());
        assert_eq!(last, item.size_bytes);
        assert_eq!(fs::read(&source).unwrap(), bytes);
        assert_eq!(fs::read(&rows[0].path).unwrap(), bytes);
        assert_eq!(rows, f.store.list_clips().unwrap());
        assert_eq!(events, f.store.list_events().unwrap());
        assert!(list_missing(&f.deps()).unwrap().is_empty());
        assert!(reconnect(&f.deps(), &item, &source, &mut |_, _| true).is_err());
        assert_eq!(fs::read(&rows[0].path).unwrap(), bytes);
    }

    #[test]
    fn finished_sessions_and_generated_pngs_reconnect_without_new_rows() {
        let f = Fixture::new();
        let (id, path) = f.add_finished_session(1, 200);
        f.store.set_session_favourite(id, true).unwrap();
        let source = f.paths.db_path.with_file_name("session.mp4");
        fs::rename(&path, &source).unwrap();
        let png = f.paths.db_path.with_file_name("renamed.png");
        let mut cmd = replayed_media::sidecar_command(&f.bins.ffmpeg);
        cmd.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=red:s=64x64",
            "-frames:v",
            "1",
            "-threads",
            "1",
        ])
        .arg(&png);
        assert!(replayed_media::binaries::run_with_timeout(
            cmd,
            std::time::Duration::from_secs(10)
        )
        .unwrap()
        .status
        .success());
        let screenshot = f.paths.clips_dir.join("screenshot-8.png");
        f.store
            .insert_screenshot(&NewScreenshot {
                path: screenshot.clone(),
                size_bytes: fs::metadata(&png).unwrap().len(),
            })
            .unwrap();
        let sessions = f.store.list_sessions().unwrap();
        let clips = f.store.list_clips().unwrap();
        let items = list_missing(&f.deps()).unwrap();
        assert_eq!(items.len(), 2);
        let corrupted = png.with_file_name("incomplete.png");
        let mut bad = fs::read(&png).unwrap();
        *bad.last_mut().unwrap() = 0;
        fs::write(&corrupted, bad).unwrap();
        let shot = items.iter().find(|r| r.kind == "screenshot").unwrap();
        assert!(reconnect(&f.deps(), shot, &corrupted, &mut |_, _| true).is_err());
        assert!(!screenshot.exists());
        for item in items {
            let (src, dst) = match item.kind {
                "session" => (&source, &path),
                "screenshot" => (&png, &screenshot),
                _ => panic!("unexpected missing kind"),
            };
            assert!(reconnect(&f.deps(), &item, src, &mut |_, _| true).unwrap());
            assert_eq!(fs::read(src).unwrap(), fs::read(dst).unwrap());
        }
        assert_eq!(sessions, f.store.list_sessions().unwrap());
        assert_eq!(clips, f.store.list_clips().unwrap());
    }

    #[test]
    fn cancellation_and_library_changes_never_publish_or_overwrite() {
        let (f, item, source) = missing_video();
        let original = fs::read(&source).unwrap();
        assert!(!reconnect(&f.deps(), &item, &source, &mut |done, _| done == 0).unwrap());
        assert_eq!(fs::read_dir(&f.paths.clips_dir).unwrap().count(), 0);
        let mut stale = item.clone();
        stale.stamp_ms += 1;
        assert!(reconnect(&f.deps(), &stale, &source, &mut |_, _| true).is_err());
        assert!(reconnect(&f.deps(), &item, &source, &mut |done, total| {
            if done == total {
                f.store.set_clip_trashed(item.id, true).unwrap();
            }
            true
        })
        .is_err());
        assert!(!item.path.exists());
        assert!(list_missing(&f.deps()).unwrap().is_empty());
        f.store.set_clip_trashed(item.id, false).unwrap();
        assert!(reconnect(&f.deps(), &item, &source, &mut |done, total| {
            if done == total {
                fs::write(&item.path, b"another writer").unwrap();
            }
            true
        })
        .is_err());
        assert_eq!(fs::read(&item.path).unwrap(), b"another writer");
        assert_eq!(fs::read(&source).unwrap(), original);
        assert_eq!(fs::read_dir(&f.paths.clips_dir).unwrap().count(), 1);
    }

    #[test]
    fn mismatch_malformed_container_and_links_leave_the_destination_absent() {
        let (f, item, source) = missing_video();
        let fake = source.with_file_name("bad.mp4");
        let mut header_only = fs::read(&source).unwrap();
        header_only[24..].fill(0);
        for bytes in [vec![0; 31], vec![0; item.size_bytes as usize], header_only] {
            fs::write(&fake, bytes).unwrap();
            assert!(reconnect(&f.deps(), &item, &fake, &mut |_, _| true).is_err());
        }
        let id = f
            .store
            .insert_clip(&NewClip {
                path: f.paths.clips_dir.join("different.mp4"),
                started_at_ms: 0,
                duration_ms: 9000,
                size_bytes: item.size_bytes,
                codec: "mpeg4".into(),
            })
            .unwrap();
        let other = list_missing(&f.deps())
            .unwrap()
            .into_iter()
            .find(|r| r.id == id)
            .unwrap();
        let err = reconnect(&f.deps(), &other, &source, &mut |_, _| true).unwrap_err();
        assert!(err.message.contains("duration"));
        let link = source.with_file_name("linked.mp4");
        fs::hard_link(&source, &link).unwrap();
        assert!(reconnect(&f.deps(), &item, &link, &mut |_, _| true).is_err());
        assert_eq!(fs::read_dir(&f.paths.clips_dir).unwrap().count(), 0);
    }

    #[test]
    fn a_replaced_picker_source_or_library_root_is_never_accepted() {
        let (f, item, source) = missing_video();
        let prior = source.with_extension("prior");
        assert!(reconnect(&f.deps(), &item, &source, &mut |done, total| {
            if done == total {
                fs::rename(&source, &prior).unwrap();
                fs::copy(&prior, &source).unwrap();
            }
            true
        })
        .is_err());
        assert!(!item.path.exists());
        assert_eq!(fs::read(&source).unwrap(), fs::read(&prior).unwrap());
        fs::rename(
            &f.paths.clips_dir,
            f.paths.clips_dir.with_extension("previous"),
        )
        .unwrap();
        fs::create_dir(&f.paths.clips_dir).unwrap();
        assert!(reconnect(&f.deps(), &item, &source, &mut |_, _| true).is_err());
        assert!(!item.path.exists());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(source.with_extension("absent"), &item.path).unwrap();
            assert!(list_missing(&f.deps()).unwrap().is_empty());
        }
    }

    #[test]
    fn outside_nested_ambiguous_and_scratch_rows_are_never_destinations() {
        let f = Fixture::new();
        for name in [
            "../outside.mp4",
            "sub/clip.mp4",
            "seg-000001.mp4",
            "bad.png",
            "same.mp4",
            "SAME.mp4",
        ] {
            f.store
                .insert_clip(&NewClip {
                    path: f.paths.clips_dir.join(name),
                    started_at_ms: 0,
                    duration_ms: 2000,
                    size_bytes: 4096,
                    codec: "h264".into(),
                })
                .unwrap();
        }
        f.add_running_session(replayed_store::SESSION_MODE_SESSION);
        let (id, _) = f.add_running_session(replayed_store::SESSION_MODE_BUFFER);
        let bad = f.paths.sessions_dir.join("session-77.mp4");
        f.store
            .end_session(
                id,
                crate::commands::test_support::WALL_START_MS + 2000,
                bad.to_str(),
                1024,
                2000,
            )
            .unwrap();
        assert!(list_missing(&f.deps()).unwrap().is_empty());
        f.store
            .insert_clip(&NewClip {
                path: f.paths.clips_dir.join("ordinary.mp4"),
                started_at_ms: 0,
                duration_ms: 2000,
                size_bytes: 4096,
                codec: "h264".into(),
            })
            .unwrap();
        assert_eq!(list_missing(&f.deps()).unwrap().len(), 1);
        f.store
            .start_session(
                None,
                replayed_store::SESSION_MODE_BUFFER,
                1,
                f.paths.clips_dir.to_str().unwrap(),
                0,
            )
            .unwrap();
        assert!(list_missing(&f.deps()).unwrap().is_empty());
    }
}
