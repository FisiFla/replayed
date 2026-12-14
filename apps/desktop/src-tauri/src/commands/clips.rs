//! Clip commands: list, metadata, trim, thumbnail, delete, and the path helpers they share.

pub mod sequence;

use super::staging::Stage;
use super::*;
use replayed_media::edit::{thumbnail as ffmpeg_thumbnail, trim_lossless};
pub use replayed_media::export::{ClipAudioLayout, ExportAudioMix, ExportVideoEdits};
use replayed_media::export::{ExportOptions, ExportPreset};
use replayed_media::probe::MediaInfo;
use replayed_store::archive::{open_local_file, LocalFileStamp};
use replayed_store::cleanup::{plan_cleanup, CleanupPolicy};
use replayed_store::{Clip, NewClip, Store};
use std::path::{Path, PathBuf};

// ---------------------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------------------

/// The clips whose files are actually on disk, and the indexed rows that are not.
struct LiveClips {
    /// Newest first, ties broken by id (see `clips_on_disk`).
    clips: Vec<Clip>,
    /// `(id, path)` for each row left out, in the same order — enough for a caller to say
    /// which ones went and where they used to be.
    missing: Vec<(i64, PathBuf)>,
}

/// **The index is a cache and the filesystem is the truth**; this is the single place that says
/// so.
///
/// Every surface that speaks about clips (the listing and the storage panel) goes through here.
/// When the two read the index differently they contradict each other on screen: one said "No
/// clips are indexed yet" while the other said "Indexed clips 12", "In use 1.2 GiB", for twelve
/// rows whose files had been deleted.
///
/// Handing a dead row to the window also costs more than a wrong list: the UI asks the asset
/// protocol for each one (Tauri logs `File does not exist at path`), then a thumbnail of each,
/// and every thumbnail is an ffmpeg process. Thirteen dead clips on a real install meant a burst
/// of ffmpeg children and a window too busy to be dragged.
///
/// Skipped rather than deleted: a file can be temporarily unavailable (a network directory, an
/// antivirus quarantine), and silently rewriting a user's library is not a read's business. The
/// rows stay, and `missing` says how many there are so a caller can tell the user.
///
/// Ordered by `created_at_ms` (the wall clock the store stamps), not by `clips.started_at`,
/// which is what `Store::list_clips` orders by. `started_at` is media time on the ring's own
/// timeline and restarts with the scratch directory, so it is not comparable across runs.
/// `created_at` is also what the storage policy evicts by, so the list the user sees and the
/// order the manager deletes in agree. Ties are broken by id, so the order is total and stable.
fn clips_on_disk(deps: &Deps<'_>) -> Result<LiveClips, CommandError> {
    let mut clips = deps
        .store
        .list_clips()
        .map_err(|e| CommandError::store("listing clips", e))?;
    clips.sort_by_key(|clip| std::cmp::Reverse((clip.created_at_ms, clip.id)));

    let mut missing = Vec::new();
    clips.retain(|clip| {
        let present = clip.path.exists();
        if !present {
            missing.push((clip.id, clip.path.clone()));
        }
        present
    });
    Ok(LiveClips { clips, missing })
}

/// Every clip on disk, newest first.
pub fn list_clips(deps: &Deps<'_>) -> Result<Vec<ClipDto>, CommandError> {
    let LiveClips { clips, missing } = clips_on_disk(deps)?;

    // Reported here rather than in `clips_on_disk`, so a refresh that is not a listing cannot double
    // the log. `debug!` because it repeats on every refresh.
    for (id, path) in &missing {
        tracing::debug!(
            "skipping clip #{id} from the listing: {} is gone",
            path.display()
        );
    }
    if !missing.is_empty() {
        tracing::warn!(
            "{} of {} indexed clips are missing from disk and were left out of the listing",
            missing.len(),
            missing.len() + clips.len()
        );
    }

    let mut groups: std::collections::HashMap<_, _> = deps
        .store
        .clip_organization()
        .map_err(|e| CommandError::store("reading collections and recently deleted clips", e))?
        .into_iter()
        .map(|row| (row.id, row))
        .collect();
    Ok(clips
        .iter()
        .map(|clip| {
            let mut dto = ClipDto::from(clip);
            if let Some(row) = groups.remove(&clip.id) {
                dto.trashed_at_ms = row.trashed_at_ms;
                dto.collections = row.collections;
            }
            dto
        })
        .collect())
}

/// The storage panel: usage, the configured cap and age limit, and the policy's verdict.
pub fn storage_stats(deps: &Deps<'_>) -> Result<StorageStats, CommandError> {
    storage_stats_at(deps, now_ms())
}

/// [`storage_stats`] against an explicit clock, so a test can see the age rule fire without
/// backdating rows through SQL (the store has no API for that) or sleeping for a day.
///
/// Every figure is about the clips that are on disk (`clips_on_disk`), including the bytes and
/// the eviction plan. `Store::total_bytes` sums what the rows recorded, so a library whose files
/// had been deleted reported gigabytes in use with nothing on disk, and a row with no file has
/// no bytes to reclaim: counting one in the cap arithmetic asks for an eviction that frees
/// nothing.
///
/// The recorder's own retention pass (`crates/store/src/cleanup.rs`,
/// `crates/recorder/src/index.rs`) still plans on rows, so a cap inflated by dead rows can make
/// it evict a live clip.
pub fn storage_stats_at(deps: &Deps<'_>, now_ms: i64) -> Result<StorageStats, CommandError> {
    let LiveClips { clips, missing } = clips_on_disk(deps)?;
    let total_bytes: u64 = clips.iter().map(|clip| clip.size_bytes).sum();

    let policy = CleanupPolicy {
        max_total_bytes: deps.storage.max_total_bytes,
        max_age_days: deps.storage.max_age_days,
    };
    let plan = plan_cleanup(&clips, &policy, now_ms);

    let favourites: Vec<&Clip> = clips.iter().filter(|c| c.favourite).collect();

    Ok(StorageStats {
        clip_count: clips.len(),
        total_bytes,
        favourite_count: favourites.len(),
        favourite_bytes: favourites.iter().map(|c| c.size_bytes).sum(),
        missing_count: missing.len(),
        cap_bytes: policy.max_total_bytes,
        max_age_days: policy.max_age_days,
        cap_met: plan.cap_met(),
        over_cap_by_bytes: plan.over_cap_by_bytes,
        planned_deletions: plan.deletions.len(),
        bytes_after: plan.bytes_after,
        // The other library's phantoms, counted so the panel's reconciliation offer can name both:
        // a session row has no entry in any figure above.
        missing_sessions: super::prune::missing_sessions(deps)?,
        clips_dir: deps.paths.clips_dir.to_string_lossy().into_owned(),
        warnings: deps.warnings.to_vec(),
    })
}

/// Mark a clip as a favourite, or clear it. Favourites are exempt from both storage rules, so
/// this is the user's only way to protect a clip from the manager.
pub fn set_favourite(
    deps: &Deps<'_>,
    id: i64,
    created_at_ms: i64,
    favourite: bool,
) -> Result<ClipDto, CommandError> {
    let updated = deps
        .store
        .set_favourite_if_current(id, created_at_ms, favourite)
        .map_err(|e| CommandError::store("setting the favourite flag", e))?;
    // The store reports whether a row was updated; `false` means the id does not exist, and the UI
    // must be told rather than shown a clip that is not there.
    if !updated {
        return Err(CommandError::clip_not_found(id));
    }
    let clip = find_clip(deps.store, id)?;
    Ok(ClipDto::from(&clip))
}

/// Rename a clip: set its display title (blank clears it back to the file name). The file on
/// disk is deliberately not renamed — see `replayed_store::V5_CLIP_COLUMNS`.
pub fn set_clip_title(
    deps: &Deps<'_>,
    id: i64,
    created_at_ms: i64,
    title: &str,
) -> Result<ClipDto, CommandError> {
    let updated = deps
        .store
        .set_clip_title_if_current(id, created_at_ms, title)
        .map_err(|e| {
            CommandError::new(
                ErrorCode::InvalidInput,
                format!("could not set the title: {e:#}"),
            )
        })?;
    if !updated {
        return Err(CommandError::clip_not_found(id));
    }
    Ok(ClipDto::from(&find_clip(deps.store, id)?))
}

/// Replace a clip's tags. Invalid tags (blank, too long, too many) are refused and nothing
/// changes.
pub fn set_clip_tags(
    deps: &Deps<'_>,
    id: i64,
    created_at_ms: i64,
    tags: &[String],
) -> Result<ClipDto, CommandError> {
    let updated = deps
        .store
        .set_clip_tags_if_current(id, created_at_ms, tags)
        .map_err(|e| {
            CommandError::new(
                ErrorCode::InvalidInput,
                format!("could not set the tags: {e:#}"),
            )
        })?;
    if !updated {
        return Err(CommandError::clip_not_found(id));
    }
    Ok(ClipDto::from(&find_clip(deps.store, id)?))
}

/// The on-disk file of clip `id`, for the actions that hand it to the OS (clipboard, reveal,
/// drag-out). The path comes from the index, a user-writable SQLite file, so it must exist and
/// sit inside the library, the guard `delete_clip` applies before unlinking.
pub fn clip_file(deps: &Deps<'_>, id: i64, created_at_ms: i64) -> Result<PathBuf, CommandError> {
    let clip = find_clip(deps.store, id)?;
    if clip.created_at_ms != created_at_ms {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "The selected file changed. Choose it again from the library.",
        ));
    }
    if !clip.path.is_file() {
        return Err(CommandError::new(
            ErrorCode::Io,
            format!(
                "clip #{id} is indexed at {} but that file is not on disk",
                clip.path.display()
            ),
        ));
    }
    require_clip_source(&clip, deps.paths)?;
    Ok(clip.path)
}

/// Give a freshly cut clip its parent's game and tags (a trim of a Valorant ace is still a
/// Valorant ace). The title is not inherited: it names the parent. Best effort; the new file and
/// row exist either way, and the returned DTO is the row as it ends up.
pub(super) fn inherit_metadata(
    deps: &Deps<'_>,
    new: ClipDto,
    game: Option<&str>,
    tags: &[String],
) -> ClipDto {
    if game.is_some() {
        if let Err(err) = deps.store.set_clip_game(new.id, game) {
            tracing::warn!("clip #{}: could not inherit the game: {err:#}", new.id);
        }
    }
    if !tags.is_empty() {
        if let Err(err) = deps.store.set_clip_tags(new.id, tags) {
            tracing::warn!("clip #{}: could not inherit the tags: {err:#}", new.id);
        }
    }
    find_clip(deps.store, new.id)
        .map(|c| ClipDto::from(&c))
        .unwrap_or(new)
}

/// Cut `[start_ms, end_ms)` out of clip `id` into a new file next to the original, and index the
/// result.
///
/// The cut is [`replayed_media::edit::trim_lossless`], a stream copy; nothing here may
/// re-encode an export. What a stream copy can cut is bounded by the stream itself (cuts snap to
/// keyframes) rather than by the requested millisecond, so the returned clip reports the probed
/// duration of the file actually written, not the requested span. The UI shows the two side by
/// side.
pub fn trim_clip(
    deps: &Deps<'_>,
    id: i64,
    created_at_ms: i64,
    start_ms: u64,
    end_ms: u64,
) -> Result<ClipDto, CommandError> {
    let clip = find_clip(deps.store, id)?;
    validate_trim_range(&clip, start_ms, end_ms)?;
    require_active_video(deps, &clip, created_at_ms)?;
    let bins = deps.binaries()?;
    let candidate = trim_output_path(&clip.path, start_ms, end_ms);
    let (dst, _owned) = render_clips(deps, [&clip], candidate, |staged| {
        trim_lossless(bins, &clip.path, staged, start_ms, end_ms)
            .map_err(|e| CommandError::media("trimming the clip", e))
    })?;

    // The file exists from here on. Everything below can fail, and if it does the file stays: it is
    // what the user asked for, and deleting it to report a bookkeeping error would destroy the only
    // copy of their edit.
    let new = index_new_clip(
        deps,
        &format!("clip #{}", clip.id),
        clip.started_at_ms,
        &clip.codec,
        &dst,
        start_ms,
        end_ms,
    )?;
    Ok(inherit_metadata(
        deps,
        new,
        clip.game.as_deref(),
        &clip.tags,
    ))
}

/// Describe a newly written file and add it to the index.
///
/// The parent is passed as what it is (a label for the log, the media position the new clip
/// should be placed at, and a codec to name when the new file has no video stream) rather than
/// as a `&Clip`. A session's extracted clip has no parent `Clip`, and inventing one would put a
/// fake row's id in a log line and a fake `started_at` on a real clip.
pub(super) fn index_new_clip(
    deps: &Deps<'_>,
    parent: &str,
    parent_started_at_ms: u64,
    parent_codec: &str,
    dst: &Path,
    start_ms: u64,
    end_ms: u64,
) -> Result<ClipDto, CommandError> {
    let bins = deps.binaries()?;
    let info = MediaInfo::probe(bins, dst).map_err(|e| {
        CommandError::media(
            &format!(
                "reading back the trimmed clip {} (the file was written and is on disk, \
                 but it could not be indexed)",
                dst.display()
            ),
            e,
        )
    })?;

    // Sized from the file rather than ffprobe's `format.size`, because the storage policy caps bytes
    // on disk.
    let size_bytes = std::fs::metadata(dst)
        .map_err(|e| CommandError::io("sizing the trimmed clip", dst, e))?
        .len();

    let codec = info
        .video
        .as_ref()
        .map(|v| v.codec.clone())
        // A file with no video stream is not a clip this app can show; falling back to the parent's
        // codec would name one the file may not contain, so say what is known.
        .unwrap_or_else(|| parent_codec.to_string());

    // `started_at` is the trimmed clip's position on its parent's media timeline. The file's own
    // timeline starts at zero and nothing compares `started_at` across clips or runs, so this is
    // the only reading that carries information. An estimate: a stream copy cannot cut at an
    // arbitrary point, so the first frame may sit slightly before the requested `start_ms`.
    let new = NewClip {
        path: dst.to_path_buf(),
        started_at_ms: parent_started_at_ms.saturating_add(start_ms),
        duration_ms: info.duration_ms,
        size_bytes,
        codec,
    };

    let new_id = deps.store.insert_clip(&new).map_err(|e| {
        CommandError::new(
            ErrorCode::Store,
            // The file is on disk with no row naming it, so the storage policy will never collect it.
            // Saying so lets a user act instead of an invisible file filling their disk.
            format!(
                "the trimmed clip was written to {} but could not be added to the index, \
                 so it will not appear in the library and the storage policy cannot manage \
                 it: {e:#}",
                dst.display()
            ),
        )
    })?;

    tracing::info!(
        "{parent} [{start_ms}ms, {end_ms}ms) was written as clip #{new_id}: {size_bytes} \
         bytes, probed duration {}ms, {}",
        info.duration_ms,
        dst.display()
    );

    // Re-read the row so the DTO carries the store's own `created_at` stamp.
    Ok(ClipDto::from(&find_clip(deps.store, new_id)?))
}

/// A JPEG thumbnail of clip `id` at `at_ms`, made once and reused afterwards.
///
/// The file lands in the thumbnails cache under a name derived from the clip and timestamp, so a
/// repeat request checks the JPEG markers without starting another ffmpeg process.
///
/// A timestamp at or past `duration_ms` is rejected here rather than handed to ffmpeg. One
/// inside the clip can still yield no frame (the last frame of a 2000ms stream does not start at
/// 1999ms) and surfaces as an [`ErrorCode::Media`] error naming the clip, timestamp and
/// duration, since "ffmpeg had nothing to read" is otherwise indistinguishable from a corrupt
/// file. The UI asks for a frame from the first second for that reason (see `thumbnailAtMs` in
/// `src/lib/clips.ts`).
pub fn thumbnail(deps: &Deps<'_>, id: i64, at_ms: u64) -> Result<ThumbnailRef, CommandError> {
    let clip = find_clip(deps.store, id)?;
    if clip.duration_ms == 0 {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            format!(
                "clip #{id} is indexed with a duration of 0ms, so there is no frame to \
                 read a thumbnail from"
            ),
        ));
    }
    if at_ms >= clip.duration_ms {
        return Err(CommandError::new(
            ErrorCode::OutOfRange,
            format!(
                "a thumbnail was requested at {at_ms}ms but clip #{id} is only {}ms long",
                clip.duration_ms
            ),
        ));
    }

    // **Before anything is spawned.** A dead clip reaching ffmpeg fails, the UI retries, and that is
    // a process per attempt. The row is still here so the message can say which file is missing,
    // but nothing is executed for it.
    if !clip.path.exists() {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            format!(
                "clip #{id} is indexed at {} and that file is gone, so there is nothing to read a \
                 thumbnail from",
                clip.path.display()
            ),
        ));
    }

    require_clip_source(&clip, deps.paths)?;
    let bins = deps.binaries()?;
    let dir = &deps.paths.thumbnails_dir;
    if !replayed_store::archive::is_local_path(dir) {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "The thumbnail cache must be a local directory without links.",
        ));
    }
    let dst = dir.join(thumbnail_file_name(id, clip.created_at_ms, at_ms));
    if cached_thumbnail(&dst)? {
        return Ok(ThumbnailRef {
            clip_id: id,
            path: dst.to_string_lossy().into_owned(),
            at_ms,
            cached: true,
        });
    }
    std::fs::create_dir_all(dir)
        .map_err(|e| CommandError::io("creating the thumbnails directory", dir, e))?;

    // Two views can ask for this frame at once. Publish only a finished JPEG,
    // and never replace a file that arrived while FFmpeg was decoding.
    let stage =
        tempfile::tempdir_in(dir).map_err(|e| CommandError::io("preparing a thumbnail", dir, e))?;
    let frame = stage.path().join("frame.jpg");
    ffmpeg_thumbnail(bins, &clip.path, at_ms, &frame).map_err(|e| {
        CommandError::media(
            &format!(
                "reading a frame from clip #{id} at {at_ms}ms, which is inside the clip's \
                 {}ms but may be past the start of its last frame",
                clip.duration_ms
            ),
            e,
        )
    })?;
    let current = find_clip(deps.store, id)?;
    if current.created_at_ms != clip.created_at_ms || current.path != clip.path {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "The clip changed while reading its thumbnail.",
        ));
    }
    let pending = tempfile::TempPath::try_from_path(&frame)
        .map_err(|e| CommandError::io("preparing a thumbnail", &frame, e))?;
    if let Err(error) = pending.persist_noclobber(&dst) {
        if error.error.kind() != std::io::ErrorKind::AlreadyExists || !cached_thumbnail(&dst)? {
            return Err(CommandError::io("saving the thumbnail", &dst, error.error));
        }
    }

    Ok(ThumbnailRef {
        clip_id: id,
        path: dst.to_string_lossy().into_owned(),
        at_ms,
        cached: false,
    })
}

fn cached_thumbnail(path: &Path) -> Result<bool, CommandError> {
    use std::io::{Read, Seek, SeekFrom};
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(CommandError::io("checking a thumbnail", path, e)),
        Ok(_) => {}
    }
    let mut file = replayed_store::archive::open_local_file(path).map_err(|_| {
        CommandError::new(
            ErrorCode::InvalidInput,
            "Refusing a linked or nonlocal thumbnail.",
        )
    })?;
    let mut start = [0; 3];
    let mut end = [0; 2];
    if file.read_exact(&mut start).is_err()
        || start != [0xff, 0xd8, 0xff]
        || file.seek(SeekFrom::End(-2)).is_err()
        || file.read_exact(&mut end).is_err()
        || end != [0xff, 0xd9]
    {
        return Err(CommandError::new(
            ErrorCode::Media,
            "The cached thumbnail is incomplete or unreadable.",
        ));
    }
    Ok(true)
}

/// Move a clip in or out of Recently deleted without moving the underlying file.
/// Existing age and size limits continue to see the file in either state.
pub fn set_clip_trashed(
    deps: &Deps<'_>,
    id: i64,
    created_at_ms: i64,
    trashed: bool,
) -> Result<(), CommandError> {
    deps.store
        .set_clip_trashed_if_current(id, created_at_ms, trashed)
        .map_err(|e| CommandError::store("updating Recently deleted", e))
}

pub fn update_collection(
    deps: &Deps<'_>,
    sources: &[(i64, i64)],
    name: &str,
    add: bool,
) -> Result<(), CommandError> {
    deps.store
        .update_collection_if_current(sources, name, add)
        .map_err(|e| {
            CommandError::new(
                ErrorCode::InvalidInput,
                format!("Could not update the collection. {e:#}"),
            )
        })
}

/// Permanently delete a trashed clip, the row first and then the file.
///
/// The order is the safety property: deleting the row first means the index never names a file
/// that is gone, the failure a user cannot recover from because the file is the only copy. The
/// reverse failure, a file whose row is gone, is recoverable and is reported in
/// [`DeleteOutcome::orphaned_path`] rather than swallowed.
///
/// An id with no row is not an error: it is reported as `row_deleted: false` and nothing is
/// unlinked, because no committed row delete named the file. A UI acting on a list fetched a
/// moment ago can race a cleanup pass, and "already gone" lets it refresh truthfully.
pub fn delete_clip(
    deps: &Deps<'_>,
    id: i64,
    created_at_ms: i64,
) -> Result<DeleteOutcome, CommandError> {
    // Committed before the next line runs (the store's own contract), which is why the path handed
    // back here is one a committed row delete removed.
    let path = deps
        .store
        .delete_trashed_clip_if_current(id, created_at_ms)
        .map_err(|e| CommandError::store("deleting the clip's row", e))?;

    let Some(path) = path else {
        if deps
            .store
            .get_clip(id)
            .map_err(|e| CommandError::store("checking the restored clip", e))?
            .is_some()
        {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "This clip changed or is no longer in Recently deleted. Refresh the library before deleting it.",
            ));
        }
        return Ok(DeleteOutcome {
            id,
            row_deleted: false,
            file_removed: false,
            orphaned_path: None,
            already_missing: false,
            bytes_reclaimed: 0,
            thumbnails_removed: 0,
        });
    };

    let path = PathBuf::from(path);
    let mut outcome = DeleteOutcome {
        id,
        row_deleted: true,
        file_removed: false,
        orphaned_path: None,
        already_missing: false,
        bytes_reclaimed: 0,
        // Best effort, reported rather than fatal: a stale JPEG in the cache is a wasted kilobyte, not a
        // reason to fail a delete whose row is already committed.
        thumbnails_removed: remove_cached_thumbnails(&deps.paths.thumbnails_dir, id),
    };

    // The row is the only authority for the path, and the index is a user-writable SQLite file: a
    // row pointing outside the library must cost the user a row, never a file.
    if !is_inside_library(&path, deps.paths) {
        tracing::warn!(
            "clip #{id}: refusing to unlink {} because it is outside the \
             clips directories; the index row is gone, the file is untouched",
            path.display()
        );
        outcome.orphaned_path = Some(path.to_string_lossy().into_owned());
        return Ok(outcome);
    }

    // Sized before the unlink so the reported figure is what was actually freed.
    let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    match std::fs::remove_file(&path) {
        Ok(()) => {
            outcome.file_removed = true;
            outcome.bytes_reclaimed = size_bytes;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            tracing::warn!(
                "clip #{id} was deleted from the index but its file was already gone: {}",
                path.display()
            );
            outcome.already_missing = true;
        }
        Err(err) => {
            tracing::warn!(
                "clip #{id} was deleted from the index but {} could not be unlinked \
                 ({err}); it is orphaned on disk",
                path.display()
            );
            outcome.orphaned_path = Some(path.to_string_lossy().into_owned());
        }
    }

    Ok(outcome)
}

/// Save one captured frame as a PNG in the library.
///
/// The frame is already pixels in memory — the capture's job is done — so this is the media crate's
/// [`replayed_media::edit::screenshot_png`] plus the index row. A screenshot is a first-class
/// library entry with its own [`replayed_store::CLIP_KIND_SCREENSHOT`] kind: it can be tagged,
/// favourited and counted by the storage policy, which is why it is a row in the same table
/// rather than a file no surface knows about.
///
/// A frame delivered as a GPU texture has no bytes to write. That is a bug in the caller (it must
/// not ask for textures), and it is refused by name rather than written as a black rectangle.
pub fn save_screenshot(
    deps: &Deps<'_>,
    frame: &replayed_capture::Frame,
) -> Result<ClipDto, CommandError> {
    if !frame.has_pixels() {
        return Err(CommandError::new(
            ErrorCode::Io,
            format!(
                "the capture delivered a {}x{} frame as a GPU texture with no pixels, and a \
                 screenshot needs them; nothing was saved",
                frame.width, frame.height
            ),
        ));
    }
    let bins = deps.binaries()?;
    let candidate = deps
        .paths
        .clips_dir
        .join(format!("screenshot-{}.png", now_ms()));
    let (dst, owned) = Stage::render(deps.store, candidate, |staged| {
        replayed_media::edit::screenshot_png(bins, frame.width, frame.height, &frame.data, staged)
            .map_err(|e| CommandError::media("writing the screenshot", e))
    })?;

    // The file exists from here on; a bookkeeping failure must not delete it.
    let size_bytes = owned
        .metadata()
        .map_err(|e| CommandError::io("sizing the screenshot", &dst, e))?
        .len();
    let id = deps
        .store
        .insert_screenshot(&replayed_store::NewScreenshot {
            path: dst.clone(),
            size_bytes,
        })
        .map_err(|e| {
            CommandError::new(
                ErrorCode::Store,
                format!(
                    "the screenshot was written to {} but could not be added to the index, so                      it will not appear in the library and the storage policy cannot manage                      it: {e:#}",
                    dst.display()
                ),
            )
        })?;
    tracing::info!(
        "screenshot #{id} saved: {}x{}, {size_bytes} bytes, {}",
        frame.width,
        frame.height,
        dst.display()
    );
    Ok(ClipDto::from(&find_clip(deps.store, id)?))
}

/// Combine whole clips into one file, losslessly: the concatenation of their own packets.
///
/// The refusal rules are the point, not the feature:
///
/// * **At least two, and each exactly once.** One clip is not a combine, and a repeated id would
///   duplicate footage the user did not ask to duplicate.
/// * **Every file must be on disk and inside the library.** The paths come from the index, a
///   user-writable file, so the same guard `delete_clip` applies is applied here before anything
///   is read: a row pointing outside the library must not get its file concatenated.
/// * **One stream layout for all of them.** A stream copy cannot change size or codec; ffmpeg
///   would concatenate disagreeing inputs and exit 0 with a truncated or unplayable result
///   (`replayed_media::edit::check_concat_layout` has the measurement). Mixed clips are a refusal
///   naming the offending one.
///
/// The output is a new clip in the library, indexed like any other: it is real footage with a
/// real file, so the storage policy must see it. Its game and tags are inherited only where every
/// input agrees (a combine of a Valorant ace and a CS2 round has no single game).
pub fn combine_clips(deps: &Deps<'_>, sources: &[(i64, i64)]) -> Result<ClipDto, CommandError> {
    let mut stamps = std::collections::BTreeMap::new();
    let mut ordered = Vec::with_capacity(sources.len());
    for &(id, created) in sources {
        match stamps.insert(id, created) {
            None => ordered.push(id),
            Some(previous) if previous != created => {
                return Err(CommandError::new(
                    ErrorCode::InvalidInput,
                    "A selected clip has changed. Choose the clips again.",
                ));
            }
            _ => {}
        }
    }
    if ordered.len() < 2 {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            format!(
                "combining needs at least two different clips; {} was selected",
                ordered.len()
            ),
        ));
    }

    let mut clips = Vec::with_capacity(ordered.len());
    for id in &ordered {
        let clip = find_clip(deps.store, *id)?;
        if clip.is_screenshot() {
            // A still image has no stream to copy into a concatenation; the media layer would fail
            // on it, and the message here can say which clip and why.
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                format!(
                    "clip #{id} is a screenshot ({}), and screenshots cannot be combined: they \
                     have no video stream to concatenate",
                    clip.path.display()
                ),
            ));
        }
        if !clip.path.is_file() {
            return Err(CommandError::new(
                ErrorCode::Io,
                format!(
                    "clip #{id} is indexed at {} but that file is not on disk, so it cannot be \
                     combined",
                    clip.path.display()
                ),
            ));
        }
        require_active_video(deps, &clip, stamps[id])?;
        clips.push(clip);
    }

    let paths: Vec<std::path::PathBuf> = clips.iter().map(|clip| clip.path.clone()).collect();
    let bins = deps.binaries()?;
    let candidate = deps
        .paths
        .clips_dir
        .join(format!("combine-{}.mp4", now_ms()));
    let (dst, _owned) = render_clips(deps, &clips, candidate, |staged| {
        replayed_media::edit::combine_lossless(bins, &paths, staged).map_err(|e| {
            CommandError::media(
                &format!(
                    "combining clips {}",
                    ordered
                        .iter()
                        .map(|id| format!("#{id}"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                e,
            )
        })
    })?;

    // The file exists from here on; a bookkeeping failure must not delete it (it is what the user
    // asked for, and it is the only copy of the combined footage).
    let label = format!(
        "clips {}",
        ordered
            .iter()
            .map(|id| format!("#{id}"))
            .collect::<Vec<_>>()
            .join(" + ")
    );
    let total_ms: u64 = clips.iter().map(|clip| clip.duration_ms).sum();
    let new = index_new_clip(deps, &label, 0, &clips[0].codec, &dst, 0, total_ms)?;

    // Inherited only where every input agrees; `inherit_metadata` writes what it is given.
    let game = clips
        .iter()
        .map(|clip| clip.game.clone())
        .reduce(|a, b| if a == b { a } else { None })
        .flatten();
    let mut tags: Vec<String> = clips
        .iter()
        .flat_map(|clip| clip.tags.iter().cloned())
        .collect();
    tags.sort();
    tags.dedup();
    Ok(inherit_metadata(deps, new, game.as_deref(), &tags))
}

/// Reject stale editor selections even if a different clip now occupies the same id.
fn require_active_video(
    deps: &Deps<'_>,
    clip: &Clip,
    created_at_ms: i64,
) -> Result<(), CommandError> {
    if clip.created_at_ms != created_at_ms
        || !deps
            .store
            .is_active_video(clip.id, created_at_ms)
            .map_err(|e| CommandError::store("checking the selected video", e))?
    {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            format!("Clip #{} changed or is no longer an active video. Choose it again from the library.", clip.id),
        ));
    }
    if !clip.path.is_file() {
        return Err(CommandError::new(
            ErrorCode::Io,
            format!("The file for clip #{} is not on disk.", clip.id),
        ));
    }
    require_clip_source(clip, deps.paths)
}

/// Keep each checked source open through rendering. A different file at the
/// same path or a trashed, moved or replaced row invalidates the edit.
fn render_clips<'a>(
    deps: &Deps<'_>,
    clips: impl IntoIterator<Item = &'a Clip>,
    candidate: PathBuf,
    render: impl FnOnce(&Path) -> Result<(), CommandError>,
) -> Result<(PathBuf, std::fs::File), CommandError> {
    let mut sources = Vec::new();
    for clip in clips {
        let file = open_local_file(&clip.path)
            .map_err(|e| CommandError::media("opening the selected clip", e))?;
        let stamp = LocalFileStamp::capture(&file)
            .map_err(|e| CommandError::media("checking the selected clip", e))?;
        sources.push((clip, file, stamp));
    }
    Stage::render(deps.store, candidate, |staged| {
        render(staged)?;
        for (clip, _file, stamp) in &sources {
            let current = find_clip(deps.store, clip.id)?;
            require_active_video(deps, &current, clip.created_at_ms)?;
            if current.path != clip.path || stamp.open(&clip.path).is_err() {
                return Err(CommandError::new(
                    ErrorCode::InvalidInput,
                    "A selected clip changed during the edit. Choose it again from the library.",
                ));
            }
        }
        Ok(())
    })
}

/// Probe only a validated library clip. The export independently checks its current tracks.
pub fn clip_audio_layout(
    deps: &Deps<'_>,
    id: i64,
    created_at_ms: i64,
) -> Result<ClipAudioLayout, CommandError> {
    let clip = find_clip(deps.store, id)?;
    require_active_video(deps, &clip, created_at_ms)?;
    replayed_media::export::clip_audio_layout(deps.binaries()?, &clip.path)
        .map_err(|e| CommandError::media(&format!("reading audio tracks for clip #{id}"), e))
}

/// Write an unindexed copy beside the clip. Original keeps the video packets unless
/// the user chooses video edits. No preset modifies either clip in the library.
pub fn export_clip(
    deps: &Deps<'_>,
    id: i64,
    created_at_ms: i64,
    preset: &str,
    audio: Option<ExportAudioMix>,
    video: Option<ExportVideoEdits>,
) -> Result<ExportOutcome, CommandError> {
    let preset = ExportPreset::parse(preset).ok_or_else(|| {
        CommandError::new(
            ErrorCode::InvalidInput,
            format!(
                "{preset:?} is not an export preset; this build offers {}",
                ExportPreset::ALL
                    .iter()
                    .map(|preset| preset.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
    })?;
    if let Some(levels) = audio {
        levels
            .validate(preset)
            .map_err(|e| CommandError::new(ErrorCode::InvalidInput, e.to_string()))?;
    }
    let video = video.unwrap_or_default();
    video
        .validate()
        .map_err(|e| CommandError::new(ErrorCode::InvalidInput, e.to_string()))?;
    let clip = find_clip(deps.store, id)?;
    require_active_video(deps, &clip, created_at_ms)?;
    let inset = if let Some(picture) = video.overlay {
        let other = find_clip(deps.store, picture.clip_id)?;
        require_active_video(deps, &other, picture.created_at_ms)?;
        if other.id == id || other.path == clip.path {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "Choose a different video from your active library for picture in picture.",
            ));
        }
        Some(other)
    } else {
        None
    };
    let stem = clip
        .path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| format!("clip-{id}"));
    let suffix = match preset {
        ExportPreset::Discord => "720p",
        _ => preset.as_str(),
    };
    let candidate = deps
        .paths
        .clips_dir
        .join(format!("{stem}-{suffix}.{}", preset.extension()));
    let bins = deps.binaries()?;
    let sources = std::iter::once(&clip).chain(&inset);
    let (dst, owned) = render_clips(deps, sources, candidate, |staged| {
        replayed_media::export::export_with_edits(
            bins,
            &clip.path,
            staged,
            ExportOptions {
                preset,
                duration_ms: clip.duration_ms,
                audio,
                video,
                overlay: inset.as_ref().map(|other| other.path.as_path()),
            },
        )
        .map_err(|e| {
            CommandError::media(&format!("exporting clip #{id} as {}", preset.as_str()), e)
        })
    })?;

    // Sized and probed from the file that was written: a re-encode may land a few frames either
    // side of the source's length, and reporting the source's would be a guess.
    let size_bytes = owned
        .metadata()
        .map_err(|e| CommandError::io("sizing the export", &dst, e))?
        .len();
    let duration_ms = MediaInfo::probe(bins, &dst)
        .map(|info| info.duration_ms)
        .unwrap_or_else(|_| video.output_ms(clip.duration_ms));
    tracing::info!(
        "clip #{id} exported as {} to {}: {size_bytes} bytes, {duration_ms}ms",
        preset.as_str(),
        dst.display()
    );
    Ok(ExportOutcome {
        preset: preset.as_str().to_string(),
        path: dst.to_string_lossy().into_owned(),
        size_bytes,
        duration_ms,
    })
}

// ---------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------

/// Match the two roots that can serve clips to the window. The application data directory
/// also contains settings, credentials and the index, none of which is a clip.
fn is_inside_library(path: &Path, paths: &AppPaths) -> bool {
    let default = paths.db_path.with_file_name("clips");
    crate::paths::ensure_within(path, &[&paths.clips_dir, &default]).is_ok()
}

/// An unlink removes a link itself, but ffmpeg and the OS open its target.
fn require_clip_source(clip: &Clip, paths: &AppPaths) -> Result<(), CommandError> {
    if is_inside_library(&clip.path, paths)
        && clip
            .path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && !replayed_store::roots::is_link_or_reparse_point(&m))
    {
        return Ok(());
    }
    Err(CommandError::new(
        ErrorCode::InvalidInput,
        format!(
            "clip #{} at {} is not a regular file in a clips directory",
            clip.id,
            clip.path.display()
        ),
    ))
}

/// A session artifact must belong to the configured session directory and must never
/// contain the clips, thumbnails or application data directories.
pub(super) fn session_artifact_ok(
    path: &Path,
    file: bool,
    paths: &AppPaths,
) -> Result<(), crate::paths::PathRefusal> {
    let protected = [
        Some(paths.clips_dir.as_path()),
        Some(paths.thumbnails_dir.as_path()),
        paths.db_path.parent(),
    ];
    let protected: Vec<&Path> = protected.into_iter().flatten().collect();
    crate::paths::ensure_session_artifact(path, file, &paths.sessions_dir, &protected).map(|_| ())
}

pub(super) fn find_clip(store: &Store, id: i64) -> Result<Clip, CommandError> {
    store
        .get_clip(id)
        .map_err(|e| CommandError::store("reading the clip index", e))?
        .ok_or_else(|| CommandError::clip_not_found(id))
}

/// Reject a trim range before ffmpeg is spawned.
///
/// The first branch is one the UI never hits, because it clamps first; `trim_lossless` would
/// bail too, but with a message naming no clip. The second makes a range past the clip's end an
/// actionable error rather than an ffmpeg decode failure.
fn validate_trim_range(clip: &Clip, start_ms: u64, end_ms: u64) -> Result<(), CommandError> {
    validate_range("clip", clip.id, clip.duration_ms, start_ms, end_ms)
}

/// The same rules for anything a range can be cut out of, a clip or a session recording.
/// `subject` names which, so the message says "clip #7" or "session #3".
pub(super) fn validate_range(
    subject: &str,
    id: i64,
    duration_ms: u64,
    start_ms: u64,
    end_ms: u64,
) -> Result<(), CommandError> {
    if end_ms <= start_ms {
        return Err(CommandError::new(
            ErrorCode::InvalidRange,
            format!(
                "the range for {subject} #{id} is empty or inverted: start={start_ms}ms, \
                 end={end_ms}ms. A range with no length cannot be cut."
            ),
        ));
    }
    if duration_ms == 0 {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            format!("{subject} #{id} has a duration of 0ms, so it cannot be cut from"),
        ));
    }
    if end_ms > duration_ms {
        return Err(CommandError::new(
            ErrorCode::OutOfRange,
            format!(
                "the range for {subject} #{id} ends at {end_ms}ms but it is only {duration_ms}ms \
                 long"
            ),
        ));
    }
    Ok(())
}

/// Where a trim of `[start_ms, end_ms)` of `src` is written: beside the original, with the range
/// in the name so the file explains itself in a listing.
///
/// The extension is carried over rather than assumed: `trim_lossless` muxes with
/// `-movflags +faststart`, which only an ISO-BMFF muxer accepts.
pub fn trim_output_path(src: &Path, start_ms: u64, end_ms: u64) -> PathBuf {
    let stem = src
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clip".to_string());
    let ext = src
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mp4".to_string());
    src.with_file_name(format!("{stem}.trim-{start_ms}-{end_ms}.{ext}"))
}

/// Claim a completed edit's name atomically, stepping around both files on
/// disk and missing recordings still owned by the index.
pub(super) fn choose_output_path(
    store: &Store,
    candidate: PathBuf,
    mut claim: impl FnMut(&Path) -> Result<bool, CommandError>,
) -> Result<PathBuf, CommandError> {
    // Missing files still belong to their rows, including those in Recently deleted.
    // Never let an old delete or retention decision take a new edit. Fold case even
    // on case-sensitive hosts so the same library is safe to reopen on Windows.
    let reserved: std::collections::HashSet<_> = store
        .reserved_file_paths()
        .map_err(|e| CommandError::store("checking reserved media paths", e))?
        .into_iter()
        .map(|path| PathBuf::from(path.to_lowercase()))
        .collect();
    let available =
        |path: &Path| !reserved.contains(Path::new(&path.to_string_lossy().to_lowercase()));
    if available(&candidate) && claim(&candidate)? {
        return Ok(candidate);
    }
    let stem = candidate
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clip".to_string());
    let ext = candidate
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .unwrap_or_else(|| "mp4".to_string());

    for n in 2..1000u32 {
        let next = candidate.with_file_name(format!("{stem}-{n}.{ext}"));
        if available(&next) && claim(&next)? {
            return Ok(next);
        }
    }
    Err(CommandError::new(
        ErrorCode::Io,
        format!(
            "no free name is available for the trimmed clip: {} and 997 numbered copies \
             of it already exist. Move or delete some of them and try again.",
            candidate.display()
        ),
    ))
}

/// The cache file name for one clip's thumbnail at one timestamp.
///
/// **The id alone does not identify a clip.** SQLite hands the id of a deleted last row to the next
/// insert, and the storage policy and the CLI delete clips without ever touching this cache, so a
/// cache keyed by id alone served the previous clip's frame for a new clip that reused its id, for
/// ever. The instant the row was written (`created_at_ms`, stamped by the store and never reused by
/// a row that survives) is in the name, so a recycled id is a cache miss. The id stays the leading
/// component, which is what [`remove_cached_thumbnails`] matches on.
pub fn thumbnail_file_name(clip_id: i64, created_at_ms: i64, at_ms: u64) -> String {
    format!("clip-{clip_id}-{at_ms}-{created_at_ms}.jpg")
}

/// Remove the cached thumbnails that no clip in the index owns. Returns how many went.
///
/// A thumbnail is kept only when its name carries the id *and* the creation instant of a clip that
/// is still in the index, which is what [`thumbnail_file_name`] writes. Everything else with the
/// cache's shape (`clip-*.jpg`) goes: the files of clips the storage policy or the CLI deleted
/// behind the cache's back, and the files an older build wrote without the instant, which the
/// current name never looks up. Run once when the shell opens; nothing else in the directory is
/// touched.
pub fn sweep_stale_thumbnails(dir: &Path, clips: &[Clip]) -> usize {
    let Some(entries) = thumbnail_entries(dir) else {
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let Some(body) = name
            .strip_prefix("clip-")
            .and_then(|rest| rest.strip_suffix(".jpg"))
        else {
            continue;
        };
        let mut parts = body.split('-');
        let owned = match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(id), Some(_at), Some(created), None) => {
                match (id.parse::<i64>(), created.parse::<i64>()) {
                    (Ok(id), Ok(created)) => clips
                        .iter()
                        .any(|clip| clip.id == id && clip.created_at_ms == created),
                    _ => false,
                }
            }
            _ => false,
        };
        if !owned && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn thumbnail_entries(dir: &Path) -> Option<std::fs::ReadDir> {
    let metadata = dir.symlink_metadata().ok()?;
    if !metadata.is_dir() || replayed_store::roots::is_link_or_reparse_point(&metadata) {
        return None;
    }
    std::fs::read_dir(dir).ok()
}

/// Remove every cached thumbnail belonging to `clip_id`. Returns how many went.
///
/// The prefix match is exact about the id: `clip-1-` must not match `clip-12-0.jpg`, hence the
/// trailing dash.
pub(super) fn remove_cached_thumbnails(dir: &Path, clip_id: i64) -> usize {
    let prefix = format!("clip-{clip_id}-");
    let Some(entries) = thumbnail_entries(dir) else {
        // No cache directory is the normal case for a library whose clips were never thumbnailed.
        return 0;
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.starts_with(&prefix) || !name.ends_with(".jpg") {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed += 1,
            Err(err) => tracing::warn!(
                "could not remove the cached thumbnail {}: {err}",
                entry.path().display()
            ),
        }
    }
    removed
}

/// Milliseconds since the Unix epoch, saturating to 0 for a clock before it. Nothing here
/// measures elapsed time; it only has to be the wall clock the store is on.
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::*;
    use replayed_media::binaries::run_with_timeout;
    use std::time::Duration;

    // -- list_clips ----------------------------------------------------------------------

    #[test]
    fn lists_clips_newest_first_by_creation_time_not_by_media_time() {
        let f = Fixture::new();
        // The older row carries the newer media timestamp. The store's own `list_clips` orders by
        // `started_at` and would put it first; the command must not, because `started_at` restarts with
        // the scratch directory and is not comparable across runs.
        let older_row = f.add_row("older-row.mp4", 9_000, 1_000, 10);
        let newer_row = f.add_row("newer-row.mp4", 1_000, 1_000, 10);

        let clips = list_clips(&f.deps()).unwrap();

        assert_eq!(clips.len(), 2);
        assert_eq!(
            clips[0].id, newer_row,
            "the most recently indexed clip is first"
        );
        assert_eq!(clips[1].id, older_row);
    }

    #[test]
    fn an_empty_index_lists_nothing() {
        assert!(list_clips(&Fixture::new().deps()).unwrap().is_empty());
    }

    #[test]
    fn list_clips_leaves_out_rows_whose_files_are_gone_but_keeps_the_rows() {
        // A cleanup removed files without their rows, and the listing handed every dead row to the
        // window: one asset-protocol error and one ffmpeg thumbnail process per dead clip. The listing
        // must not name a file that is gone.
        let f = Fixture::new();
        let live = f.add_row("here.mp4", 0, 1_000, 10);
        let gone = f.add_row("gone.mp4", 0, 1_000, 10);
        std::fs::remove_file(f.paths.clips_dir.join("gone.mp4")).unwrap();

        let clips = list_clips(&f.deps()).unwrap();

        assert_eq!(clips.len(), 1, "a row whose file is gone is not a clip");
        assert_eq!(clips[0].id, live, "the row whose file is there still lists");
        assert_eq!(
            f.store.list_clips().unwrap().len(),
            2,
            "skipped, not deleted: a file can be temporarily unavailable, and \
             silently rewriting the library is not the listing's business"
        );
        assert!(
            find_clip(&f.store, gone).is_ok(),
            "the gone row is still in the index for when its file comes back"
        );
    }

    #[test]
    fn every_surface_counts_the_clips_that_are_actually_there() {
        // The listing filtered out rows whose files were gone and the storage panel did not, so one
        // panel read "No clips are indexed yet" above "Indexed clips 12, In use 1.2 GiB of 50 GiB":
        // the recorded size summed from rows, with none of it on disk.
        //
        // Both surfaces now read one rule: the storage panel counts exactly what the listing shows
        // and (next test) names what it is not counting instead of quietly showing less.
        let f = Fixture::new();
        f.add_row("here.mp4", 0, 1_000, 4_000);
        f.add_row("also-here.mp4", 0, 1_000, 6_000);
        f.add_row("gone.mp4", 0, 1_000, 999_000);
        std::fs::remove_file(f.paths.clips_dir.join("gone.mp4")).unwrap();

        let clips = list_clips(&f.deps()).unwrap();
        let stats = storage_stats(&f.deps()).unwrap();

        assert_eq!(clips.len(), 2);
        assert_eq!(
            stats.clip_count,
            clips.len(),
            "the two panels agree on the count"
        );
        assert_eq!(
            stats.total_bytes, 10_000,
            "and on the bytes: only what is on disk, not what the rows claim"
        );
        assert_eq!(
            stats.missing_count, 1,
            "the hidden row is named, not silently dropped"
        );
        assert_eq!(
            f.store.list_clips().unwrap().len(),
            3,
            "still skipped rather than deleted — a file can be temporarily unavailable"
        );
    }

    // -- trim_clip -----------------------------------------------------------------------

    #[test]
    fn trim_rejects_an_empty_or_inverted_range() {
        let f = Fixture::new();
        let (id, src) = f.add_real_clip("ranges.mp4", 2);
        let src_size = std::fs::metadata(&src).unwrap().len();

        for (start, end) in [(1_000u64, 1_000u64), (1_500, 1_000), (500, 0)] {
            let err = trim_clip(&f.deps(), id, created(&f, id), start, end).unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidRange, "start={start} end={end}");
            assert!(
                err.message.contains("empty or inverted"),
                "the message must say what is wrong: {}",
                err.message
            );
        }

        // Rejected before ffmpeg ran: no file was written and no row was added.
        assert_eq!(
            list_clips(&f.deps()).unwrap().len(),
            1,
            "nothing was indexed"
        );
        assert_eq!(
            std::fs::read_dir(&f.paths.clips_dir).unwrap().count(),
            1,
            "the clips directory still holds only the parent"
        );
        assert_eq!(std::fs::metadata(&src).unwrap().len(), src_size);
    }

    #[test]
    fn trim_rejects_a_range_that_reaches_past_the_end_of_the_clip() {
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("short.mp4", 2);

        let err = trim_clip(&f.deps(), id, created(&f, id), 1_000, 2_001).unwrap_err();

        assert_eq!(err.code, ErrorCode::OutOfRange);
        assert!(err.message.contains("2001ms"), "got: {}", err.message);
        assert!(
            err.message.contains("2000ms"),
            "the message names the real duration: {}",
            err.message
        );
    }

    #[test]
    fn trim_reports_an_unknown_clip() {
        let f = Fixture::new();
        let err = trim_clip(&f.deps(), 42, 0, 0, 100).unwrap_err();
        assert_eq!(err.code, ErrorCode::ClipNotFound);
    }

    #[test]
    fn trim_writes_a_new_clip_beside_its_parent_and_indexes_it() {
        let f = Fixture::new();
        let (id, src) = f.add_real_clip("game.mp4", 4);
        let src_size = std::fs::metadata(&src).unwrap().len();

        let trimmed = trim_clip(&f.deps(), id, created(&f, id), 1_500, 3_000).unwrap();

        let expected = f.paths.clips_dir.join("game.trim-1500-3000.mp4");
        assert_eq!(trimmed.path, expected.to_string_lossy());
        assert_eq!(
            expected.parent(),
            src.parent(),
            "the new clip sits beside the original"
        );
        assert!(expected.is_file(), "the file must really be on disk");
        assert!(
            trimmed.duration_ms > 0,
            "the duration is probed from the file that was written"
        );
        assert_eq!(
            trimmed.size_bytes,
            std::fs::metadata(&expected).unwrap().len()
        );
        assert_eq!(
            trimmed.started_at_ms, 1_500,
            "its position on the parent's timeline"
        );
        assert!(!trimmed.favourite);

        let clips = list_clips(&f.deps()).unwrap();
        assert_eq!(clips.len(), 2, "the trim is a clip of its own");
        assert_eq!(clips[0].id, trimmed.id, "and it is the newest row");
        assert!(
            clips.iter().any(|c| c.id == id),
            "the parent is still indexed"
        );

        // The original is untouched: a trim never modifies the clip it came from.
        assert_eq!(std::fs::metadata(&src).unwrap().len(), src_size);
    }

    // -- library metadata: title, tags, game; files handed to the OS ---------------------

    #[test]
    fn renaming_and_tagging_a_clip_changes_the_row_and_never_the_file() {
        let f = Fixture::new();
        let id = f.add_row("raw-name.mp4", 0, 1_000, 1);

        let renamed = set_clip_title(&f.deps(), id, created(&f, id), "  Triple kill  ").unwrap();
        assert_eq!(renamed.title.as_deref(), Some("Triple kill"));
        assert!(
            f.paths.clips_dir.join("raw-name.mp4").exists(),
            "the file keeps its name"
        );

        let tagged = set_clip_tags(
            &f.deps(),
            id,
            created(&f, id),
            &["Ace".into(), "ace".into(), "funny".into()],
        )
        .unwrap();
        assert_eq!(tagged.tags, vec!["ace".to_string(), "funny".to_string()]);
        assert_eq!(
            tagged.title.as_deref(),
            Some("Triple kill"),
            "tags do not disturb the title"
        );

        assert_eq!(
            set_clip_title(&f.deps(), id, created(&f, id), "")
                .unwrap()
                .title,
            None,
            "blank clears"
        );
    }

    #[test]
    fn metadata_commands_report_unknown_ids_and_refuse_bad_input() {
        let f = Fixture::new();
        let id = f.add_row("a.mp4", 0, 1_000, 1);
        assert_eq!(
            set_clip_title(&f.deps(), id + 9, 0, "x").unwrap_err().code,
            ErrorCode::ClipNotFound
        );
        assert_eq!(
            set_clip_tags(&f.deps(), id + 9, 0, &[]).unwrap_err().code,
            ErrorCode::ClipNotFound
        );
        assert_eq!(
            set_clip_tags(&f.deps(), id, created(&f, id), &["  ".into()])
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            set_clip_title(&f.deps(), id, created(&f, id), &"x".repeat(500))
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
    }

    #[test]
    fn clip_file_resolves_library_files_and_refuses_missing_or_outside_ones() {
        let f = Fixture::new();
        let id = f.add_row("in.mp4", 0, 1_000, 1);
        assert_eq!(
            clip_file(&f.deps(), id, created(&f, id)).unwrap(),
            f.paths.clips_dir.join("in.mp4")
        );

        std::fs::remove_file(f.paths.clips_dir.join("in.mp4")).unwrap();
        assert_eq!(
            clip_file(&f.deps(), id, created(&f, id)).unwrap_err().code,
            ErrorCode::Io
        );

        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("out.mp4");
        std::fs::write(&path, b"").unwrap();
        let rogue = f
            .store
            .insert_clip(&NewClip {
                path,
                started_at_ms: 0,
                duration_ms: 1,
                size_bytes: 0,
                codec: "mpeg4".into(),
            })
            .unwrap();
        assert_eq!(
            clip_file(&f.deps(), rogue, created(&f, rogue))
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            clip_file(&f.deps(), rogue + 9, 0).unwrap_err().code,
            ErrorCode::ClipNotFound
        );
    }

    #[test]
    fn clip_media_commands_require_an_ordinary_library_file() {
        let f = Fixture::new();
        let outside = tempfile::tempdir().unwrap();
        let foreign = outside.path().join("foreign.mp4");
        std::fs::write(&foreign, b"").unwrap();
        let good = f.add_row("in.mp4", 0, 1000, 1);
        let mut paths = vec![foreign, f.paths.db_path.clone()];
        #[cfg(unix)]
        {
            let link = f.paths.clips_dir.join("link.mp4");
            std::os::unix::fs::symlink(&paths[0], &link).unwrap();
            paths.push(link);
        }
        for path in paths.drain(..) {
            let id = f
                .store
                .insert_clip(&NewClip {
                    path,
                    started_at_ms: 0,
                    duration_ms: 1000,
                    size_bytes: 1,
                    codec: "mpeg4".into(),
                })
                .unwrap();
            let deps = f.deps();
            for error in [
                clip_file(&deps, id, created(&f, id)).unwrap_err(),
                trim_clip(&deps, id, created(&f, id), 0, 500).unwrap_err(),
                thumbnail(&deps, id, 0).unwrap_err(),
                combine_clips(&deps, &[(good, created(&f, good)), (id, created(&f, id))])
                    .unwrap_err(),
                clip_audio_layout(&deps, id, created(&f, id)).unwrap_err(),
                export_clip(&deps, id, created(&f, id), "gif", None, None).unwrap_err(),
                export_clip(
                    &deps,
                    good,
                    created(&f, good),
                    "original",
                    None,
                    Some(with_inset(id, created(&f, id))),
                )
                .unwrap_err(),
            ] {
                assert_eq!(error.code, ErrorCode::InvalidInput, "{error}");
            }
        }
    }

    #[test]
    fn a_trim_inherits_the_games_and_tags_but_not_the_title() {
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("meta.mp4", 4);
        f.store.set_clip_game(id, Some("Valorant")).unwrap();
        f.store.set_clip_tags(id, &["ace".into()]).unwrap();
        f.store.set_clip_title(id, "Parent").unwrap();

        let trimmed = trim_clip(&f.deps(), id, created(&f, id), 1_000, 3_000).unwrap();
        assert_eq!(trimmed.game.as_deref(), Some("Valorant"));
        assert_eq!(trimmed.tags, vec!["ace".to_string()]);
        assert_eq!(trimmed.title, None);
    }

    #[test]
    fn a_second_identical_trim_does_not_overwrite_the_first() {
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("twice.mp4", 4);

        let first = trim_clip(&f.deps(), id, created(&f, id), 1_000, 2_000).unwrap();
        let second = trim_clip(&f.deps(), id, created(&f, id), 1_000, 2_000).unwrap();

        assert_ne!(
            first.path, second.path,
            "the second trim must not clobber the first"
        );
        assert_eq!(
            second.path,
            f.paths
                .clips_dir
                .join("twice.trim-1000-2000-2.mp4")
                .to_string_lossy()
        );
        assert!(Path::new(&first.path).is_file());
        assert_eq!(list_clips(&f.deps()).unwrap().len(), 3);
    }

    #[test]
    fn trim_is_a_stream_copy_not_a_re_encode() {
        // The evidence: the trimmed file's video packets are byte-identical to the packets ffmpeg reads
        // out of the same span of the parent. A re-encode cannot produce the same bytes, which the
        // negative control at the end proves, so this assertion is known to be able to fail.
        let f = Fixture::new();
        let (id, src) = f.add_real_clip("copy.mp4", 4);

        let trimmed = trim_clip(&f.deps(), id, created(&f, id), 1_500, 3_000).unwrap();
        let trimmed_path = PathBuf::from(&trimmed.path);

        // Both sides cover the same span, measured from the file written, so a stream copy that could
        // not cut at exactly 3000ms still compares like for like.
        let from_written_file = stream_md5(&f.bins, &trimmed_path, 0, None);
        let from_parent = stream_md5(&f.bins, &src, 1_500, Some(trimmed.duration_ms));
        assert_eq!(
            from_written_file, from_parent,
            "the trimmed packets must be the parent's own packets"
        );

        // Negative control: the same span, re-encoded, is a different byte stream.
        let re_encoded = f.paths.clips_dir.join("re-encoded.mp4");
        let mut cmd = replayed_media::sidecar_command(&f.bins.ffmpeg);
        cmd.args(["-v", "error", "-y", "-ss", "1.500", "-i"])
            .arg(&src)
            .args(["-t", "1.500", "-c:v", "mpeg4", "-q:v", "5", "-g", "10"])
            .arg(&re_encoded);
        let out = run_with_timeout(cmd, Duration::from_secs(60)).unwrap();
        assert!(out.status.success(), "the control encode failed");
        assert_ne!(
            from_parent,
            stream_md5(&f.bins, &re_encoded, 0, None),
            "a re-encode must not hash the same, or this test proves nothing"
        );
    }

    #[test]
    fn trim_can_cut_the_whole_clip() {
        // The upper bound is inclusive: a scrubber dragged to the end asks for exactly `duration_ms`,
        // a legal range.
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("whole.mp4", 2);

        let trimmed = trim_clip(&f.deps(), id, created(&f, id), 0, 2_000).unwrap();

        assert_eq!(
            trimmed.path,
            f.paths
                .clips_dir
                .join("whole.trim-0-2000.mp4")
                .to_string_lossy()
        );
        assert!(trimmed.duration_ms > 0);
    }

    // -- set_favourite -------------------------------------------------------------------

    #[test]
    fn protecting_a_project_is_atomic_and_refuses_changed_or_trashed_inputs() {
        let f = Fixture::new();
        let first = f.add_row("first.mp4", 0, 1000, 10);
        let other = f.add_row("other.mp4", 0, 1000, 10);
        let deps = f.deps();
        let store = deps.store;
        let lookup = |id| store.get_clip(id).unwrap().unwrap();
        let a = (first, lookup(first).created_at_ms);
        let b = (other, lookup(other).created_at_ms);
        assert!(store.protect_project_sources(&[]).is_err());
        assert!(store.protect_project_sources(&[a; 65]).is_err());
        assert!(store
            .protect_project_sources(&[a, (other, b.1 - 1)])
            .is_err());
        assert!(!lookup(first).favourite);
        store.set_clip_trashed(other, true).unwrap();
        assert!(store.protect_project_sources(&[a, b]).is_err());
        assert!(!lookup(first).favourite);
        store.set_clip_trashed(other, false).unwrap();
        store.protect_project_sources(&[a, b]).unwrap();
        store.protect_project_sources(&[a, b]).unwrap();
        assert!(lookup(first).favourite && lookup(other).favourite);
    }

    #[test]
    fn set_favourite_flips_the_flag_and_reports_an_unknown_id() {
        let f = Fixture::new();
        let id = f.add_row("fav.mp4", 0, 1_000, 10);
        assert!(!list_clips(&f.deps()).unwrap()[0].favourite);

        let marked = set_favourite(&f.deps(), id, created(&f, id), true).unwrap();
        assert_eq!(marked.id, id);
        assert!(marked.favourite);
        assert!(
            list_clips(&f.deps()).unwrap()[0].favourite,
            "the flag is persisted"
        );

        let cleared = set_favourite(&f.deps(), id, created(&f, id), false).unwrap();
        assert!(!cleared.favourite);
        assert!(!list_clips(&f.deps()).unwrap()[0].favourite);

        let err = set_favourite(&f.deps(), id + 1, 0, true).unwrap_err();
        assert_eq!(
            err.code,
            ErrorCode::ClipNotFound,
            "a no-op update must not look like success"
        );
    }

    // -- screenshots -----------------------------------------------------------------------

    #[test]
    fn a_captured_frame_is_saved_indexed_and_named_as_a_screenshot() {
        use replayed_capture::{Frame, PixelFormat};
        let f = Fixture::new();
        let (width, height) = (32, 18);
        let frame = Frame {
            data: vec![0x40; (width * height * 4) as usize],
            pts: std::time::Duration::ZERO,
            width: width as u32,
            height: height as u32,
            format: PixelFormat::Bgra8,
            texture: None,
        };

        let dto = save_screenshot(&f.deps(), &frame).expect("save the screenshot");

        let path = PathBuf::from(&dto.path);
        assert!(path.is_file(), "the PNG is on disk");
        assert!(dto.path.ends_with(".png"), "{}", dto.path);
        assert_eq!(dto.duration_ms, 0, "a still image has no length");
        assert_eq!(dto.codec, "png");
        // Indexed: it is a library entry, not a file beside one.
        let rows = f.store.list_clips().unwrap();
        assert_eq!(rows.len(), 1);
        assert!(rows[0].is_screenshot());
        let info = MediaInfo::probe(&f.bins, &path).unwrap();
        assert_eq!(info.video.as_ref().unwrap().codec, "png");
    }

    #[test]
    fn a_frame_with_no_pixels_is_refused_rather_than_written_black() {
        use replayed_capture::{Frame, PixelFormat};
        let f = Fixture::new();
        let frame = Frame {
            data: Vec::new(),
            pts: std::time::Duration::ZERO,
            width: 1920,
            height: 1080,
            format: PixelFormat::Bgra8,
            texture: None,
        };

        let err = save_screenshot(&f.deps(), &frame).unwrap_err();
        assert_eq!(err.code, ErrorCode::Io);
        assert!(err.message.contains("GPU texture"), "{}", err.message);
        assert!(f.store.list_clips().unwrap().is_empty(), "nothing indexed");
    }

    #[test]
    fn a_screenshot_cannot_be_combined_because_it_has_no_stream_to_copy() {
        let f = Fixture::new();
        let (clip, _) = f.add_real_clip("a.mp4", 1);
        // A screenshot row, written straight through the store: the command that makes one needs a
        // capture frame, and the refusal is what is under test here.
        let shot = f
            .store
            .insert_screenshot(&replayed_store::NewScreenshot {
                path: f.paths.clips_dir.join("screenshot-1.png"),
                size_bytes: 100,
            })
            .unwrap();
        std::fs::write(f.paths.clips_dir.join("screenshot-1.png"), b"png").unwrap();

        let err = combine_clips(
            &f.deps(),
            &[(clip, created(&f, clip)), (shot, created(&f, shot))],
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(
            err.message.contains("screenshots cannot be combined"),
            "{}",
            err.message
        );
    }

    // -- combine_clips and export_clip -----------------------------------------------------

    #[test]
    fn combining_two_clips_writes_one_lossless_clip_into_the_library() {
        let f = Fixture::new();
        let (a, _) = f.add_real_clip("a.mp4", 1);
        let (b, _) = f.add_real_clip("b.mp4", 1);

        let combined = combine_clips(&f.deps(), &[(a, created(&f, a)), (b, created(&f, b))])
            .expect("combine two clips");

        let path = PathBuf::from(&combined.path);
        assert!(path.is_file(), "the combined clip is on disk");
        assert_eq!(
            path.parent(),
            Some(f.paths.clips_dir.as_path()),
            "it lands in the library, not beside a source"
        );
        // A stream copy cannot change the shape: both sources are the same size and codec.
        let info = MediaInfo::probe(&f.bins, &path).unwrap();
        assert!(
            info.duration_ms >= 1_900,
            "two one-second clips make about two seconds, got {}ms",
            info.duration_ms
        );
        assert_eq!(f.store.list_clips().unwrap().len(), 3);
        assert_eq!(
            f.store
                .list_clips()
                .unwrap()
                .iter()
                .filter(|c| c.id == combined.id)
                .count(),
            1,
            "the new clip is indexed exactly once"
        );
    }

    #[test]
    fn combining_needs_two_different_clips() {
        let f = Fixture::new();
        let (id, _) = f.add_real_clip("a.mp4", 1);

        let none = combine_clips(&f.deps(), &[]).unwrap_err();
        assert_eq!(none.code, ErrorCode::InvalidInput);
        assert!(none.message.contains("at least two"), "{}", none.message);

        // The same id twice is one clip, not two: a repeat is a slip, not a request to duplicate
        // the footage.
        let same =
            combine_clips(&f.deps(), &[(id, created(&f, id)), (id, created(&f, id))]).unwrap_err();
        assert_eq!(same.code, ErrorCode::InvalidInput);
        assert!(same.message.contains("at least two"), "{}", same.message);
        assert_eq!(f.store.list_clips().unwrap().len(), 1);
    }

    #[test]
    fn combining_a_clip_whose_file_is_gone_is_refused_and_indexes_nothing() {
        let f = Fixture::new();
        let (live, _) = f.add_real_clip("live.mp4", 1);
        let dead = f.add_row("dead.mp4", 1_000, 1_000, 1_000);
        std::fs::remove_file(f.paths.clips_dir.join("dead.mp4")).unwrap();

        let err = combine_clips(
            &f.deps(),
            &[(live, created(&f, live)), (dead, created(&f, dead))],
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::Io);
        assert!(err.message.contains("dead.mp4"), "{}", err.message);
        assert_eq!(f.store.list_clips().unwrap().len(), 2, "no row was added");
    }

    #[test]
    fn combining_clips_of_different_sizes_is_a_media_error_naming_both() {
        // The command maps the media layer's layout refusal onto its own vocabulary, so the
        // window shows it in the banner like any other failure.
        let f = Fixture::new();
        let (small, _) = f.add_real_clip("small.mp4", 1);
        write_test_video_sized(&f.bins, &f.paths.clips_dir.join("large.mp4"), 1, 640, 360);
        let large_path = f.paths.clips_dir.join("large.mp4");
        let large = f
            .store
            .insert_clip(&replayed_store::NewClip {
                size_bytes: std::fs::metadata(&large_path).unwrap().len(),
                path: large_path,
                started_at_ms: 0,
                duration_ms: 1_000,
                codec: "mpeg4".into(),
            })
            .unwrap();

        let err = combine_clips(
            &f.deps(),
            &[(small, created(&f, small)), (large, created(&f, large))],
        )
        .unwrap_err();
        assert_eq!(err.code, ErrorCode::Media);
        assert!(
            err.message.contains("320x180") && err.message.contains("640x360"),
            "the refusal names both shapes: {}",
            err.message
        );
        assert_eq!(f.store.list_clips().unwrap().len(), 2, "no row was added");
    }

    #[test]
    fn exporting_a_clip_writes_a_file_beside_it_and_does_not_index_it() {
        let f = Fixture::new();
        let (id, source_path) = f.add_real_clip("clip.mp4", 1);
        let rows_before = f.store.list_clips().unwrap().len();

        let outcome =
            export_clip(&f.deps(), id, created(&f, id), "discord", None, None).expect("export");

        assert_eq!(outcome.preset, "discord");
        let path = PathBuf::from(&outcome.path);
        assert!(path.is_file(), "the export is on disk");
        assert_eq!(
            path.parent(),
            source_path.parent(),
            "an export is written beside the clip"
        );
        assert!(path.to_string_lossy().contains("-720p"), "{:?}", path);
        assert!(outcome.size_bytes > 0);
        assert!(outcome.duration_ms > 0);
        assert_eq!(
            f.store.list_clips().unwrap().len(),
            rows_before,
            "an export is not another entry in the library"
        );
        assert!(
            source_path.is_file(),
            "the original is never modified or replaced"
        );
    }

    fn created(f: &Fixture, id: i64) -> i64 {
        f.store.get_clip(id).unwrap().unwrap().created_at_ms
    }

    fn with_inset(clip_id: i64, created_at_ms: i64) -> ExportVideoEdits {
        ExportVideoEdits {
            overlay: Some(replayed_media::export::PictureInPicture {
                clip_id,
                created_at_ms,
                width: 25,
                corner: replayed_media::export::Corner::TopRight,
            }),
            speed: 50,
            ..Default::default()
        }
    }

    #[test]
    fn stale_library_actions_cannot_edit_or_permanently_delete_a_newer_item() {
        let f = Fixture::new();
        let other = f.add_row("other.mp4", 0, 1000, 1);
        let id = f.add_row("replacement.mp4", 0, 1000, 1);
        let deps = f.deps_without_ffmpeg();
        let original = find_clip(deps.store, id).unwrap();
        let stamp = original.created_at_ms;
        let old = stamp - 1;
        assert!(set_favourite(&deps, id, old, true).is_err());
        assert!(clip_file(&deps, id, old).is_err());
        assert_eq!(
            combine_clips(&deps, &[(other, created(&f, other)), (id, old)])
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        assert!(set_clip_title(&deps, id, old, "Stale").is_err());
        assert!(set_clip_tags(&deps, id, old, &["stale".into()]).is_err());
        assert!(set_clip_trashed(&deps, id, old, true).is_err());
        assert_eq!(
            trim_clip(&deps, id, old, 0, 500).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert!(update_collection(
            &deps,
            &[(other, created(&f, other)), (id, old)],
            "Stale",
            true
        )
        .is_err());
        assert!(deps.store.clip_organization().unwrap().is_empty());
        assert_eq!(find_clip(deps.store, id).unwrap(), original);
        set_clip_trashed(&deps, id, stamp, true).unwrap();
        assert!(set_clip_trashed(&deps, id, old, false).is_err());
        assert!(delete_clip(&deps, id, old).is_err());
        assert!(original.path.is_file());
        assert_eq!(find_clip(deps.store, id).unwrap(), original);
        assert!(delete_clip(&deps, id, stamp).unwrap().file_removed);
    }

    #[test]
    fn exports_and_repeated_cuts_reject_reused_ids_and_trashed_sources_before_rendering() {
        let f = Fixture::new();
        let main = f.add_row("main.mp4", 0, 1000, 1);
        let last = f.add_row("old.mp4", 0, 1000, 1);
        let old = created(&f, last);
        f.store.delete_clip_returning_path(last).unwrap();
        let (replacement, path) = f.add_real_clip("replacement.mp4", 1);
        assert_eq!(last, replacement);
        let current = created(&f, replacement);
        assert_ne!(old, current);
        let original = std::fs::read(path).unwrap();
        let deps = f.deps_without_ffmpeg();
        let check_stale = |stamp| {
            let cut = |created_at_ms| sequence::Cut {
                id: last,
                created_at_ms,
                start_ms: 0,
                end_ms: 500,
                gain_bps: 10_000,
            };
            for err in [
                clip_audio_layout(&deps, last, stamp).unwrap_err(),
                export_clip(&deps, last, stamp, "original", None, None).unwrap_err(),
                export_clip(
                    &deps,
                    main,
                    created(&f, main),
                    "gif",
                    None,
                    Some(with_inset(last, stamp)),
                )
                .unwrap_err(),
                sequence::assemble_sequence(&deps, &[cut(stamp)]).unwrap_err(),
                sequence::assemble_sequence(&deps, &[cut(current), cut(stamp)]).unwrap_err(),
            ] {
                assert_eq!(err.code, ErrorCode::InvalidInput, "{err}");
            }
        };
        check_stale(old);
        f.store.set_clip_trashed(last, true).unwrap();
        check_stale(current);
        assert_eq!(
            std::fs::read(f.paths.clips_dir.join("replacement.mp4")).unwrap(),
            original
        );
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 3);
    }

    #[test]
    fn export_resolves_only_active_distinct_video_ids_before_reserving_an_output() {
        let f = Fixture::new();
        let (id, _) = f.add_real_clip("main.mp4", 2);
        let (inset, _) = f.add_real_clip("small.mp4", 1);
        let deps = f.deps();
        let export = |edits| export_clip(&deps, id, created(&f, id), "original", None, Some(edits));
        let mut invalid = with_inset(inset, created(&f, inset));
        invalid.zoom = 99;
        assert_eq!(export(invalid).unwrap_err().code, ErrorCode::InvalidInput);
        assert_eq!(
            export(with_inset(id, created(&f, id))).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(
            export(with_inset(inset + 1, 0)).unwrap_err().code,
            ErrorCode::ClipNotFound
        );
        f.store.set_clip_trashed(inset, true).unwrap();
        assert_eq!(
            export(with_inset(inset, created(&f, inset)))
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 2);

        f.store.set_clip_trashed(inset, false).unwrap();
        let out = export(with_inset(inset, created(&f, inset))).unwrap();
        assert!(out.duration_ms.abs_diff(4_000) < 150);
        assert_eq!(
            MediaInfo::probe_recording(&f.bins, Path::new(&out.path))
                .unwrap()
                .duration_ms,
            out.duration_ms
        );
        assert_eq!(f.store.list_clips().unwrap().len(), 2);
    }

    #[test]
    fn original_export_checks_the_actual_audio_before_writing_and_keeps_the_source() {
        let f = Fixture::new();
        let (id, src) = f.add_real_clip("silent.mp4", 1);
        let deps = f.deps();
        assert_eq!(
            clip_audio_layout(&deps, id, created(&f, id)).unwrap(),
            ClipAudioLayout::None
        );
        assert_eq!(
            clip_audio_layout(&deps, id + 1, 0).unwrap_err().code,
            ErrorCode::ClipNotFound
        );
        let levels = |game, mic| {
            Some(ExportAudioMix {
                game,
                mic,
                application: None,
            })
        };
        let err =
            export_clip(&deps, id, created(&f, id), "original", levels(0, 101), None).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(export_clip(&deps, id, created(&f, id), "original", levels(0, 100), None).is_err());
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 1);

        let outcome =
            export_clip(&deps, id, created(&f, id), "original", levels(0, 0), None).unwrap();
        let dst = Path::new(&outcome.path);
        assert_eq!(dst, f.paths.clips_dir.join("silent-original.mp4"));
        assert_eq!(
            stream_md5(&f.bins, &src, 0, None),
            stream_md5(&f.bins, dst, 0, None)
        );
        assert_eq!(f.store.list_clips().unwrap().len(), 1);
    }

    #[test]
    fn the_gif_export_writes_a_gif() {
        let f = Fixture::new();
        let (id, _) = f.add_real_clip("clip.mp4", 1);

        let outcome =
            export_clip(&f.deps(), id, created(&f, id), "gif", None, None).expect("export a gif");

        assert_eq!(outcome.preset, "gif");
        assert!(outcome.path.ends_with(".gif"), "{}", outcome.path);
        let info = MediaInfo::probe(&f.bins, &PathBuf::from(&outcome.path)).unwrap();
        assert_eq!(info.video.as_ref().unwrap().codec, "gif");
    }

    #[test]
    fn exporting_with_an_unknown_preset_is_refused_and_names_the_ones_that_exist() {
        let f = Fixture::new();
        let (id, source_path) = f.add_real_clip("clip.mp4", 1);

        let err = export_clip(&f.deps(), id, created(&f, id), "ultrawide", None, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        for preset in ["original", "discord", "vertical", "gif"] {
            assert!(err.message.contains(preset), "{}", err.message);
        }
        // Nothing was written: the refusal happens before ffmpeg is spawned.
        let siblings: Vec<_> = std::fs::read_dir(&f.paths.clips_dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path != &source_path)
            .collect();
        assert!(siblings.is_empty(), "{siblings:?}");
    }

    #[test]
    fn exporting_a_clip_whose_file_is_gone_is_refused() {
        let f = Fixture::new();
        let id = f.add_row("gone.mp4", 1_000, 1_000, 1_000);
        std::fs::remove_file(f.paths.clips_dir.join("gone.mp4")).unwrap();

        let err = export_clip(&f.deps(), id, created(&f, id), "discord", None, None).unwrap_err();
        assert_eq!(err.code, ErrorCode::Io);
        assert!(err.message.contains("not on disk"), "{}", err.message);
    }

    // -- storage_stats -------------------------------------------------------------------

    #[test]
    fn storage_stats_reports_usage_the_cap_and_a_met_verdict() {
        let f = Fixture::with_storage(StorageConfigView {
            max_total_bytes: 1_000,
            max_age_days: 3_650,
        });
        f.add_row("a.mp4", 0, 1_000, 400);
        let favourite = f.add_row("b.mp4", 0, 1_000, 300);
        set_favourite(&f.deps(), favourite, created(&f, favourite), true).unwrap();

        let stats = storage_stats(&f.deps()).unwrap();

        assert_eq!(stats.clip_count, 2);
        assert_eq!(stats.total_bytes, 700);
        assert_eq!(stats.favourite_count, 1);
        assert_eq!(stats.favourite_bytes, 300);
        assert_eq!(stats.cap_bytes, 1_000);
        assert_eq!(stats.max_age_days, 3_650);
        assert!(stats.cap_met, "700 bytes is inside a 1000 byte cap");
        assert_eq!(stats.over_cap_by_bytes, 0);
        assert_eq!(stats.planned_deletions, 0);
        assert_eq!(stats.bytes_after, 700);
        assert_eq!(stats.clips_dir, f.paths.clips_dir.to_string_lossy());
        assert!(stats.warnings.is_empty());
    }

    #[test]
    fn storage_stats_says_when_the_favourites_alone_exceed_the_cap() {
        // The manager stops rather than delete a favourite to satisfy a cap it cannot meet. The panel
        // has to be able to say why nothing will ever be freed.
        let f = Fixture::with_storage(StorageConfigView {
            max_total_bytes: 500,
            max_age_days: 3_650,
        });
        let favourite = f.add_row("big-favourite.mp4", 0, 1_000, 800);
        set_favourite(&f.deps(), favourite, created(&f, favourite), true).unwrap();
        f.add_row("small.mp4", 0, 1_000, 100);

        let stats = storage_stats(&f.deps()).unwrap();

        assert!(!stats.cap_met);
        assert_eq!(
            stats.over_cap_by_bytes, 300,
            "800 bytes of favourites against a 500 cap"
        );
        assert_eq!(
            stats.planned_deletions, 0,
            "evicting everything else cannot reach this cap"
        );
    }

    #[test]
    fn storage_stats_plans_the_eviction_when_the_cap_is_reachable() {
        let f = Fixture::with_storage(StorageConfigView {
            max_total_bytes: 1_000,
            max_age_days: 3_650,
        });
        f.add_row("old.mp4", 0, 1_000, 600);
        f.add_row("new.mp4", 0, 1_000, 600);

        let stats = storage_stats(&f.deps()).unwrap();

        assert_eq!(stats.total_bytes, 1_200);
        assert!(
            stats.cap_met,
            "with no favourites in the way the cap is reachable"
        );
        assert_eq!(
            stats.planned_deletions, 1,
            "one eviction brings 1200 bytes under the cap"
        );
        assert_eq!(stats.bytes_after, 600);
    }

    #[test]
    fn storage_stats_applies_the_age_rule_against_the_clock_it_is_given() {
        let f = Fixture::with_storage(StorageConfigView {
            max_total_bytes: u64::MAX,
            max_age_days: 7,
        });
        f.add_row("recent.mp4", 0, 1_000, 100);
        let now = now_ms();

        let fresh = storage_stats_at(&f.deps(), now).unwrap();
        assert_eq!(
            fresh.planned_deletions, 0,
            "a clip indexed just now is not a week old"
        );

        let day = 24 * 60 * 60 * 1_000;
        let later = storage_stats_at(&f.deps(), now + 30 * day).unwrap();
        assert_eq!(
            later.planned_deletions, 1,
            "30 days on, the 7 day limit selects it"
        );
        assert!(
            later.cap_met,
            "the age rule does not make the cap unreachable"
        );
        assert_eq!(later.bytes_after, 0);
    }

    #[test]
    fn storage_stats_carries_the_startup_warnings() {
        let mut f = Fixture::new();
        f.warnings = vec!["ffmpeg was not found".to_string()];

        assert_eq!(
            storage_stats(&f.deps()).unwrap().warnings,
            vec!["ffmpeg was not found".to_string()]
        );
    }

    // -- thumbnail -----------------------------------------------------------------------

    #[test]
    fn a_thumbnail_cannot_serve_or_replace_a_linked_or_incomplete_cache_entry() {
        let f = Fixture::new();
        let id = f.add_row("sample.mp4", 0, 1000, 1);
        let created = find_clip(&f.store, id).unwrap().created_at_ms;
        let dir = &f.paths.thumbnails_dir;
        std::fs::create_dir(dir).unwrap();
        let link = dir.join(thumbnail_file_name(id, created, 0));
        let other = f.paths.clips_dir.join("other.jpg");
        let bytes = [0xff, 0xd8, 0xff, 0xfa, 0xff, 0xd9];
        std::fs::write(&other, bytes).unwrap();
        std::fs::hard_link(&other, &link).unwrap();
        assert_eq!(
            thumbnail(&f.deps(), id, 0).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(std::fs::read(&other).unwrap(), bytes);
        let incomplete = dir.join(thumbnail_file_name(id, created, 100));
        std::fs::write(&incomplete, &bytes[..4]).unwrap();
        assert_eq!(
            thumbnail(&f.deps(), id, 100).unwrap_err().code,
            ErrorCode::Media
        );
        assert_eq!(std::fs::read(&incomplete).unwrap(), &bytes[..4]);
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_thumbnail_directory_is_never_read_written_or_swept() {
        let f = Fixture::new();
        let id = f.add_row("sample.mp4", 0, 1000, 1);
        let dir = &f.paths.thumbnails_dir;
        let outside = tempfile::tempdir().unwrap();
        let unrelated = outside.path().join(thumbnail_file_name(id, 1, 0));
        std::fs::write(&unrelated, b"unrelated").unwrap();
        std::os::unix::fs::symlink(outside.path(), dir).unwrap();
        assert_eq!(
            thumbnail(&f.deps(), id, 0).unwrap_err().code,
            ErrorCode::InvalidInput
        );
        assert_eq!(sweep_stale_thumbnails(dir, &[]), 0);
        assert_eq!(remove_cached_thumbnails(dir, id), 0);
        assert_eq!(std::fs::read(&unrelated).unwrap(), b"unrelated");
    }

    #[test]
    fn thumbnail_writes_a_jpeg_into_the_cache_and_reuses_it() {
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("framed.mp4", 4);

        let first = thumbnail(&f.deps(), id, 1_000).unwrap();

        assert!(!first.cached, "the first request has to run ffmpeg");
        assert_eq!(first.at_ms, 1_000);
        assert_eq!(first.clip_id, id);
        let path = PathBuf::from(&first.path);
        assert_eq!(
            path.parent().unwrap(),
            f.paths.thumbnails_dir,
            "the cache, not the clips dir"
        );
        let created = find_clip(&f.store, id).unwrap().created_at_ms;
        assert_eq!(
            path.file_name().unwrap().to_string_lossy(),
            format!("clip-{id}-1000-{created}.jpg"),
            "the name carries the clip's id, the frame and the instant the row was written"
        );
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(
            &bytes[..3],
            &[0xFF, 0xD8, 0xFF],
            "a JPEG starts with FFD8FF"
        );
        assert!(
            bytes.len() > 200,
            "and is not an empty file: {} bytes",
            bytes.len()
        );

        let second = thumbnail(&f.deps(), id, 1_000).unwrap();
        assert!(
            second.cached,
            "the second request is answered from the cache, not ffmpeg"
        );
        assert_eq!(first.path, second.path);

        // A different frame is a different cache entry.
        let other = thumbnail(&f.deps(), id, 2_000).unwrap();
        assert!(!other.cached);
        assert_ne!(other.path, first.path);
        assert_eq!(
            std::fs::read_dir(&f.paths.thumbnails_dir).unwrap().count(),
            2
        );
    }

    /// **A recycled clip id must not inherit the previous clip's thumbnail.**
    ///
    /// SQLite gives the id of a deleted last row to the next insert, and retention deletes clips
    /// without touching the thumbnail cache. With the cache keyed by id alone the new clip was
    /// answered `cached: true` with the old clip's frame.
    #[test]
    fn a_clip_that_reuses_a_deleted_clips_id_gets_its_own_thumbnail() {
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("first.mp4", 4);
        let first = thumbnail(&f.deps(), id, 1_000).unwrap();
        assert!(!first.cached);

        // The retention path: the row and the file go, the cache is not told.
        f.store.delete_clip_returning_path(id).unwrap();
        // The clock's millisecond has to move, as it does between two real clips.
        std::thread::sleep(std::time::Duration::from_millis(5));
        let (reused, _src) = f.add_real_clip("second.mp4", 4);
        assert_eq!(
            reused, id,
            "the store reused the id: the premise of the test"
        );

        let second = thumbnail(&f.deps(), reused, 1_000).unwrap();

        assert!(
            !second.cached,
            "the new clip was served the deleted clip's cached frame"
        );
        assert_ne!(second.path, first.path);
    }

    #[test]
    fn the_sweep_keeps_the_thumbnails_of_live_clips_and_removes_the_rest() {
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("live.mp4", 4);
        let live = thumbnail(&f.deps(), id, 1_000).unwrap();
        let dir = &f.paths.thumbnails_dir;
        let created = find_clip(&f.store, id).unwrap().created_at_ms;
        // A deleted clip's frame, an older build's unstamped name, a recycled id's stale stamp, and a
        // file that is not the cache's at all.
        let orphan = dir.join(thumbnail_file_name(id + 50, 1, 0));
        let unstamped = dir.join(format!("clip-{id}-2000.jpg"));
        let recycled = dir.join(thumbnail_file_name(id, created - 1, 3_000));
        let foreign = dir.join("notes.txt");
        for path in [&orphan, &unstamped, &recycled, &foreign] {
            std::fs::write(path, b"x").unwrap();
        }

        let clips = list_clips_raw(&f);
        let removed = sweep_stale_thumbnails(dir, &clips);

        assert_eq!(removed, 3);
        assert!(
            PathBuf::from(&live.path).is_file(),
            "a live clip's frame stays"
        );
        assert!(
            foreign.is_file(),
            "a file that is not the cache's is not touched"
        );
        assert!(!orphan.exists() && !unstamped.exists() && !recycled.exists());
    }

    fn list_clips_raw(f: &Fixture) -> Vec<Clip> {
        f.store.list_clips().unwrap()
    }

    #[cfg(unix)]
    fn trim_with_concurrent_writer(
        f: &Fixture,
        id: i64,
        script: &str,
    ) -> Result<ClipDto, CommandError> {
        use std::os::unix::fs::PermissionsExt;
        // Simulate another writer during the render, without timing assumptions.
        let fake = f._dir.path().join("concurrent-ffmpeg.sh");
        std::fs::write(
            &fake,
            format!("#!/bin/sh\nset -e\nfor last; do :; done\ncd \"$(dirname \"$0\")/clips\"\n{script}\n"),
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bins = FfmpegBinaries {
            ffmpeg: fake,
            ffprobe: f.bins.ffprobe.clone(),
        };
        let deps = Deps {
            bins: Some(&bins),
            ..f.deps()
        };
        trim_clip(&deps, id, created(f, id), 0, 1_000)
    }

    #[cfg(unix)]
    #[test]
    fn trim_preserves_a_file_saved_at_the_destination_during_render() {
        for success in [false, true] {
            let f = Fixture::new();
            let (id, src) = f.add_real_clip("whole.mp4", 1);
            let other = trim_output_path(&src, 0, 1_000);
            let finish = if success {
                "cat whole.mp4 > \"$last\""
            } else {
                "exit 1"
            };
            let result = trim_with_concurrent_writer(
                &f,
                id,
                &format!("printf saved > other.mp4\nmv other.mp4 whole.trim-0-1000.mp4\n{finish}"),
            );
            assert_eq!(std::fs::read(&other).ok().as_deref(), Some(&b"saved"[..]));
            if success {
                let clip = result.unwrap();
                assert!(clip.path.ends_with("whole.trim-0-1000-2.mp4"));
                assert_eq!(
                    std::fs::read(clip.path).unwrap(),
                    std::fs::read(src).unwrap()
                );
            } else {
                assert_eq!(result.unwrap_err().code, ErrorCode::Media);
                assert_eq!(f.store.list_clips().unwrap().len(), 1);
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn trim_refuses_to_publish_if_the_source_was_replaced_during_render() {
        let f = Fixture::new();
        let (id, src) = f.add_real_clip("whole.mp4", 1);
        let result = trim_with_concurrent_writer(
            &f,
            id,
            "cat whole.mp4 > \"$last\"\nmv whole.mp4 moved.mp4\ncat moved.mp4 > whole.mp4",
        );
        assert!(result.is_err());
        assert!(!trim_output_path(&src, 0, 1_000).exists());
        assert_eq!(f.store.list_clips().unwrap().len(), 1);
        assert_eq!(clips_dir_files(&f), ["moved.mp4", "whole.mp4"]);
    }

    #[cfg(unix)]
    #[test]
    fn failed_trim_preserves_a_replaced_working_file() {
        let f = Fixture::new();
        let (id, _) = f.add_real_clip("whole.mp4", 1);
        let result = trim_with_concurrent_writer(
            &f,
            id,
            "printf saved > other.mp4\nmv other.mp4 \"$last\"\nprintf '%s' \"$last\" > location\nexit 1",
        );
        assert_eq!(result.unwrap_err().code, ErrorCode::Media);
        let path = std::fs::read_to_string(f.paths.clips_dir.join("location")).unwrap();
        assert_eq!(std::fs::read(path).ok().as_deref(), Some(&b"saved"[..]));
        assert_eq!(f.store.list_clips().unwrap().len(), 1);
    }

    /// **A failed ffmpeg run leaves no file behind.**
    ///
    /// ffmpeg does not remove its own half-written output, and nothing names it in the index, so it
    /// sat in the clips directory for ever. An unsuccessful edit must also give up its staging
    /// directory and any verified partial output.
    #[cfg(unix)]
    #[test]
    fn a_failed_trim_leaves_no_partial_file_in_the_clips_directory() {
        use std::os::unix::fs::PermissionsExt;

        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("whole.mp4", 4);
        // An ffmpeg that writes half a file to its last argument and dies, as one killed by the
        // timeout or a full disk does.
        let fake = f._dir.path().join("fake-ffmpeg.sh");
        std::fs::write(
            &fake,
            "#!/bin/sh\nfor last; do :; done\nprintf partial > \"$last\"\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
        let bins = FfmpegBinaries {
            ffmpeg: fake,
            ffprobe: f.bins.ffprobe.clone(),
        };
        let deps = Deps {
            bins: Some(&bins),
            ..f.deps()
        };
        let before: Vec<_> = clips_dir_files(&f);

        let err = trim_clip(&deps, id, created(&f, id), 1_000, 2_000).unwrap_err();

        assert_eq!(err.code, ErrorCode::Media);
        assert_eq!(
            clips_dir_files(&f),
            before,
            "the failed trim left a file in the clips directory"
        );
    }

    #[cfg(unix)]
    fn clips_dir_files(f: &Fixture) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&f.paths.clips_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn publish_fixture(f: &Fixture, candidate: PathBuf, data: &[u8]) -> PathBuf {
        Stage::render(&f.store, candidate, |staged| {
            std::fs::write(staged, data).unwrap();
            Ok(())
        })
        .unwrap()
        .0
    }

    /// Two commands that pick the same output name must not both write it.
    #[test]
    fn two_claims_of_one_output_name_get_two_names() {
        let f = Fixture::new();
        let candidate = f.paths.clips_dir.join("combine-1.mp4");

        let first = publish_fixture(&f, candidate.clone(), b"first");
        let second = publish_fixture(&f, candidate.clone(), b"second");

        assert_eq!(first, candidate);
        assert_ne!(
            second, first,
            "the second command was handed the first's file"
        );
        assert!(
            first.is_file() && second.is_file(),
            "both names are claimed on disk"
        );
    }

    #[test]
    fn missing_files_still_reserve_their_names_even_in_trash() {
        let f = Fixture::new();
        let root = &f.paths.clips_dir;
        let candidate = root.join("highlights-5.mp4");
        let trashed = f.add_row("highlights-5.mp4", 0, 1000, 1);
        f.store.set_clip_trashed(trashed, true).unwrap();
        f.add_row("HIGHLIGHTS-5-2.mp4", 0, 1000, 1);
        std::fs::remove_file(&candidate).unwrap();
        std::fs::remove_file(root.join("HIGHLIGHTS-5-2.mp4")).unwrap();

        let saved = publish_fixture(&f, candidate, b"new reel");
        delete_clip(&f.deps(), trashed, created(&f, trashed)).unwrap();
        assert!(saved.exists(), "deleting an older reel removed the new one");
        assert_eq!(saved, root.join("highlights-5-3.mp4"));
    }

    #[test]
    fn thumbnail_rejects_a_timestamp_past_the_end_of_the_clip() {
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("short.mp4", 2);

        let err = thumbnail(&f.deps(), id, 2_000).unwrap_err();

        assert_eq!(err.code, ErrorCode::OutOfRange);
        assert!(err.message.contains("2000ms"), "got: {}", err.message);
        // A frame from inside the clip is served. The guarantee is "the timestamp names a position
        // inside the clip", not "ffmpeg will find a frame there": the last frame of a stream starts a
        // frame interval before its nominal duration ends, so a timestamp a few milliseconds short of
        // the end can still fail (see `thumbnail`). The UI asks for a frame in the first second.
        assert!(thumbnail(&f.deps(), id, 1_000).is_ok());
    }

    #[test]
    fn thumbnail_reports_an_unknown_clip() {
        let f = Fixture::new();
        assert_eq!(
            thumbnail(&f.deps(), 7, 0).unwrap_err().code,
            ErrorCode::ClipNotFound
        );
    }

    #[test]
    fn thumbnail_refuses_a_clip_whose_file_is_gone_before_anything_is_spawned() {
        // A dead row must never reach ffmpeg: the UI asks per clip and retries, so one missing file
        // would mean a process per attempt. No-ffmpeg deps prove the guard runs before the binaries are
        // even consulted.
        let f = Fixture::new();
        let id = f.add_row("vanished.mp4", 0, 2_000, 10);
        std::fs::remove_file(f.paths.clips_dir.join("vanished.mp4")).unwrap();

        let err = thumbnail(&f.deps_without_ffmpeg(), id, 100).unwrap_err();

        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(
            err.message.contains(&format!("clip #{id}")),
            "the message must name the clip: {}",
            err.message
        );
        assert!(
            err.message.contains("is gone"),
            "the message must say the file is gone: {}",
            err.message
        );
    }

    #[test]
    fn a_thumbnail_ffmpeg_cannot_produce_names_the_clip_and_the_timestamp() {
        // A row pointing at something that is not a video: ffmpeg fails, and the message must say which
        // clip and which frame, since "ffmpeg had nothing to read" otherwise looks like a corrupt
        // library.
        let f = Fixture::new();
        let broken = f.paths.clips_dir.join("truncated.mp4");
        std::fs::write(&broken, b"not a video at all").unwrap();
        let id = f
            .store
            .insert_clip(&NewClip {
                path: broken,
                started_at_ms: 0,
                duration_ms: 4_000,
                size_bytes: 16,
                codec: "mpeg4".to_string(),
            })
            .unwrap();

        let err = thumbnail(&f.deps(), id, 1_500).unwrap_err();

        assert_eq!(err.code, ErrorCode::Media);
        assert!(
            err.message.contains(&format!("clip #{id} at 1500ms")),
            "the message must name the clip and the frame: {}",
            err.message
        );
    }

    #[test]
    fn media_commands_fail_clearly_when_ffmpeg_is_missing() {
        // The shell opens without ffmpeg (the list and storage panel need none), so the two commands
        // that do need it must fail with a code the UI can explain, not panic.
        let f = Fixture::new();
        let id = f.add_row("no-ffmpeg.mp4", 0, 1_000, 10);
        let deps = f.deps_without_ffmpeg();

        assert_eq!(
            trim_clip(&deps, id, created(&f, id), 0, 500)
                .unwrap_err()
                .code,
            ErrorCode::FfmpegUnavailable
        );
        assert_eq!(
            thumbnail(&deps, id, 100).unwrap_err().code,
            ErrorCode::FfmpegUnavailable
        );

        assert_eq!(
            list_clips(&deps).unwrap().len(),
            1,
            "listing needs no ffmpeg"
        );
        assert_eq!(storage_stats(&deps).unwrap().clip_count, 1);
        assert!(
            set_favourite(&deps, id, created(&f, id), true).is_ok(),
            "nor does favouriting"
        );
    }

    // -- delete_clip ---------------------------------------------------------------------

    #[test]
    fn a_restored_clip_is_safe_from_a_stale_delete_and_keeps_its_collections() {
        let f = Fixture::new();
        let (id, path) = f.add_real_clip("restore.mp4", 2);
        let deps = f.deps();
        let before = std::fs::read(&path).unwrap();
        update_collection(&deps, &[(id, created(&f, id))], "Finals", true).unwrap();
        set_clip_trashed(&deps, id, created(&f, id), true).unwrap();
        assert!(list_clips(&deps).unwrap()[0].trashed_at_ms.is_some());
        assert_eq!(storage_stats(&deps).unwrap().clip_count, 1);
        assert!(update_collection(&deps, &[(id, created(&f, id))], "Should fail", true).is_err());
        set_clip_trashed(&deps, id, created(&f, id), false).unwrap();
        assert!(delete_clip(&deps, id, created(&f, id)).is_err());
        let restored = &list_clips(&deps).unwrap()[0];
        assert_eq!(restored.trashed_at_ms, None);
        assert_eq!(restored.collections, ["Finals"]);
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn delete_removes_the_row_and_then_the_file() {
        let f = Fixture::new();
        let (id, path) = f.add_real_clip("gone.mp4", 2);
        let size_bytes = std::fs::metadata(&path).unwrap().len();

        set_clip_trashed(&f.deps(), id, created(&f, id), true).unwrap();
        let outcome = delete_clip(&f.deps(), id, created(&f, id)).unwrap();

        assert!(outcome.row_deleted);
        assert!(outcome.file_removed);
        assert_eq!(outcome.orphaned_path, None);
        assert!(!outcome.already_missing);
        assert_eq!(outcome.bytes_reclaimed, size_bytes);
        assert!(!path.exists(), "the file is unlinked");
        assert!(
            list_clips(&f.deps()).unwrap().is_empty(),
            "and the row is gone"
        );
    }

    #[test]
    fn delete_reports_an_orphan_when_the_file_cannot_be_unlinked() {
        // A directory where a clip file should be: `remove_file` refuses it on every platform, the only
        // portable way to make an unlink fail on purpose. The state left is the recoverable one the UI
        // must be able to name.
        let f = Fixture::new();
        let not_a_file = f.paths.clips_dir.join("not-a-file.mp4");
        std::fs::create_dir(&not_a_file).unwrap();
        let id = f
            .store
            .insert_clip(&NewClip {
                path: not_a_file.clone(),
                started_at_ms: 0,
                duration_ms: 1_000,
                size_bytes: 10,
                codec: "mpeg4".to_string(),
            })
            .unwrap();

        set_clip_trashed(&f.deps(), id, created(&f, id), true).unwrap();
        let outcome = delete_clip(&f.deps(), id, created(&f, id)).unwrap();

        let expected = not_a_file.to_string_lossy().into_owned();
        assert!(
            outcome.row_deleted,
            "the row delete is committed before the unlink is tried"
        );
        assert!(!outcome.file_removed);
        assert_eq!(outcome.orphaned_path.as_deref(), Some(expected.as_str()));
        assert_eq!(outcome.bytes_reclaimed, 0);
        assert!(
            not_a_file.exists(),
            "the orphaned path is reported, not hidden"
        );
        assert!(
            list_clips(&f.deps()).unwrap().is_empty(),
            "the row went first and stayed gone: that ordering is the property"
        );
    }

    #[test]
    fn delete_reports_a_row_whose_file_was_already_gone() {
        let f = Fixture::new();
        let id = f.add_row("missing.mp4", 0, 1_000, 10);
        // The state under test: the file was removed without its row (a cleanup that deleted files but
        // left the index alone), which is what the missing-file guards elsewhere are for.
        std::fs::remove_file(f.paths.clips_dir.join("missing.mp4")).unwrap();

        set_clip_trashed(&f.deps(), id, created(&f, id), true).unwrap();
        let outcome = delete_clip(&f.deps(), id, created(&f, id)).unwrap();

        assert!(outcome.row_deleted);
        assert!(!outcome.file_removed);
        assert!(outcome.already_missing);
        assert_eq!(outcome.orphaned_path, None);
        assert_eq!(outcome.bytes_reclaimed, 0);
    }

    #[test]
    fn delete_never_unlinks_a_file_outside_the_library() {
        // A tampered index row naming a file somewhere else entirely: the row goes, the
        // file stays, and the path is reported as an orphan so the UI can say so.
        let f = Fixture::new();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside = outside_dir.path().join("precious.mp4");
        std::fs::write(&outside, b"not a clip of ours").unwrap();
        let id = f
            .store
            .insert_clip(&NewClip {
                path: outside.clone(),
                started_at_ms: 0,
                duration_ms: 1_000,
                size_bytes: 18,
                codec: "mpeg4".to_string(),
            })
            .unwrap();

        set_clip_trashed(&f.deps(), id, created(&f, id), true).unwrap();
        let outcome = delete_clip(&f.deps(), id, created(&f, id)).unwrap();

        assert!(outcome.row_deleted);
        assert!(!outcome.file_removed);
        assert_eq!(outcome.bytes_reclaimed, 0);
        assert_eq!(
            outcome.orphaned_path.as_deref(),
            Some(outside.to_string_lossy().as_ref())
        );
        assert!(
            outside.exists(),
            "a file outside the library is never unlinked"
        );
    }

    #[test]
    fn delete_never_follows_dot_dot_out_of_the_library() {
        let f = Fixture::new();
        let outside_dir = tempfile::tempdir().unwrap();
        let outside = outside_dir.path().join("precious.mp4");
        std::fs::write(&outside, b"x").unwrap();
        // clips/../../<outside>/precious.mp4 resolves to `outside` but looks library-local.
        // Enough `..` to reach the filesystem root from anywhere, then back down.
        let mut sneaky = f.paths.clips_dir.clone();
        for _ in 0..32 {
            sneaky.push("..");
        }
        sneaky.push(outside.strip_prefix("/").unwrap_or(&outside));
        assert_eq!(
            std::fs::canonicalize(&sneaky).unwrap(),
            std::fs::canonicalize(&outside).unwrap()
        );
        let id = f
            .store
            .insert_clip(&NewClip {
                path: sneaky,
                started_at_ms: 0,
                duration_ms: 1_000,
                size_bytes: 1,
                codec: "mpeg4".to_string(),
            })
            .unwrap();

        set_clip_trashed(&f.deps(), id, created(&f, id), true).unwrap();
        let outcome = delete_clip(&f.deps(), id, created(&f, id)).unwrap();

        assert!(!outcome.file_removed);
        assert!(outside.exists());
    }

    #[test]
    fn delete_of_an_unknown_id_unlinks_nothing() {
        // No file is deleted unless a committed database row names it, so an id with no row must leave
        // any file of that name where it is.
        let f = Fixture::new();
        let stray = f.paths.clips_dir.join("stray.mp4");
        std::fs::write(
            &stray,
            b"not indexed, and therefore not this command's to delete",
        )
        .unwrap();

        let outcome = delete_clip(&f.deps(), 999, 0).unwrap();

        assert!(!outcome.row_deleted);
        assert!(!outcome.file_removed);
        assert!(stray.is_file(), "an unindexed file is not deleted");
    }

    #[test]
    fn delete_takes_that_clip_cached_thumbnails_with_it() {
        let f = Fixture::new();
        let (id, _src) = f.add_real_clip("thumbed.mp4", 2);
        let thumb = thumbnail(&f.deps(), id, 1_000).unwrap();
        let thumb_path = PathBuf::from(&thumb.path);
        assert!(thumb_path.is_file());

        // Another clip's cache entry, whose id shares a prefix with this one's.
        let neighbour = f
            .paths
            .thumbnails_dir
            .join(thumbnail_file_name(id + 100, 0, 1_000));
        std::fs::write(&neighbour, b"another clip's frame").unwrap();

        set_clip_trashed(&f.deps(), id, created(&f, id), true).unwrap();
        let outcome = delete_clip(&f.deps(), id, created(&f, id)).unwrap();

        assert_eq!(outcome.thumbnails_removed, 1);
        assert!(
            !thumb_path.exists(),
            "the deleted clip's cache entry goes with it"
        );
        assert!(
            neighbour.is_file(),
            "a neighbouring clip's cache entry stays"
        );
    }

    // -- pure helpers --------------------------------------------------------------------

    #[test]
    fn the_trim_output_name_carries_the_range_it_was_cut_from() {
        assert_eq!(
            trim_output_path(Path::new("/clips/game.mp4"), 1_500, 3_000),
            PathBuf::from("/clips/game.trim-1500-3000.mp4")
        );
        // The extension is carried over, never assumed (the muxer flags `trim_lossless` passes are only
        // accepted by an ISO-BMFF muxer).
        assert_eq!(
            trim_output_path(Path::new("clip.mkv"), 0, 10),
            PathBuf::from("clip.trim-0-10.mkv")
        );
        // A stem containing dots keeps every part but the last extension.
        assert_eq!(
            trim_output_path(Path::new("/clips/2026.09.23 game.mp4"), 5, 6),
            PathBuf::from("/clips/2026.09.23 game.trim-5-6.mp4")
        );
    }

    #[test]
    fn a_free_output_name_steps_around_the_files_already_on_disk() {
        let f = Fixture::new();
        let candidate = f.paths.clips_dir.join("taken.trim-0-1000.mp4");
        std::fs::write(&candidate, b"a previous trim").unwrap();

        let chosen = publish_fixture(&f, candidate.clone(), b"and another");
        assert_eq!(chosen, f.paths.clips_dir.join("taken.trim-0-1000-2.mp4"));

        // With that one taken too, the next number is used — never an overwrite.
        assert_eq!(
            publish_fixture(&f, candidate, b"third"),
            f.paths.clips_dir.join("taken.trim-0-1000-3.mp4")
        );
        assert_eq!(
            std::fs::read(&chosen).unwrap(),
            b"and another",
            "nothing was clobbered"
        );
    }

    #[test]
    fn the_thumbnail_cache_name_is_derived_from_the_clip_and_the_frame() {
        assert_eq!(thumbnail_file_name(1, 77, 0), "clip-1-0-77.jpg");
        assert_eq!(thumbnail_file_name(12, 77, 1_500), "clip-12-1500-77.jpg");
    }
}
