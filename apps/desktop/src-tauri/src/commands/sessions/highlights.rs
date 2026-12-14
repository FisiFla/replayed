//! One lossless clip from selected moments on a session's media timeline.

use super::*;
use crate::commands::staging::Stage;
use replayed_media::edit::{
    add_chapters, check_concat_layout, concat_clip_sized, trim_lossless, Chapter,
};
use replayed_media::probe::{keyframes_before, stream_layout};
use std::ops::Range;
use std::path::Path;

const MAX_CUTS: usize = 64;
const MAX_REQUEST_MS: u64 = 30 * 60 * 1_000;

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::new(ErrorCode::InvalidInput, message)
}

/// Moments arrive in media order, so only the last window can still grow.
fn push_window(cuts: &mut Vec<Range<u64>>, next: Range<u64>) {
    if let Some(last) = cuts.last_mut() {
        if next.start <= last.end {
            last.end = last.end.max(next.end);
            return;
        }
    }
    cuts.push(next);
}

fn windows(
    moments: &[(u64, &str)],
    bounds: Range<u64>,
    before_secs: u64,
    after_secs: u64,
) -> Result<Vec<Range<u64>>, CommandError> {
    let mut cuts = Vec::new();
    for &(at, _) in moments {
        if at < bounds.start || at > bounds.end {
            continue;
        }
        let start = at.saturating_sub(before_secs * 1_000).max(bounds.start);
        let end = at.saturating_add(after_secs * 1_000).min(bounds.end);
        if start < end {
            push_window(&mut cuts, start..end);
        }
        if cuts.len() > MAX_CUTS {
            return Err(invalid(
                "Select fewer events or one match. A reel can have at most 64 cuts.",
            ));
        }
    }
    if cuts.is_empty() {
        return Err(invalid("No selected events have footage in this range."));
    }
    if cuts.iter().map(|w| w.end - w.start).sum::<u64>() > MAX_REQUEST_MS {
        return Err(invalid(
            "Choose shorter windows or fewer events to keep the reel within 30 minutes.",
        ));
    }
    Ok(cuts)
}

/// Cut all selected highlights from a saved session, optionally within one match.
/// The UI's preview is advisory. Resolve the match and markers from the database
/// and the file length from disk, never from ranges or paths supplied by the page.
pub fn extract_highlights(
    deps: &Deps<'_>,
    session_id: i64,
    started_at_ms: i64,
    match_index: Option<usize>,
    kinds: &[String],
    before_secs: u64,
    after_secs: u64,
) -> Result<ClipDto, CommandError> {
    if !(1..=64).contains(&kinds.len())
        || kinds
            .iter()
            .any(|k| k.trim().is_empty() || k.len() > 64 || k.chars().any(char::is_control))
    {
        return Err(invalid("Select between 1 and 64 valid event kinds."));
    }
    if before_secs > 60 || after_secs > 60 || before_secs + after_secs == 0 {
        return Err(invalid(
            "Choose 0 to 60 seconds on each side of the event, with at least one second in total.",
        ));
    }
    let source = review_source(deps, session_id, started_at_ms)?;
    let (bounds, events) = if let Some(index) = match_index {
        let selected = session_matches(deps, session_id)?
            .into_iter()
            .nth(index)
            .ok_or_else(|| invalid(format!("Session #{session_id} has no match #{index}.")))?;
        let start = selected.start_ms.max(0) as u64;
        let end = (selected.end_ms.max(0) as u64).min(source.duration_ms);
        (start..end, selected.events)
    } else {
        (0..source.duration_ms, session_events(deps, session_id)?)
    };
    let moments: Vec<_> = events
        .iter()
        .filter(|e| kinds.contains(&e.kind))
        .filter_map(|e| Some((u64::try_from(e.offset_ms).ok()?, e.kind.as_str())))
        .collect();
    let requested = windows(&moments, bounds.clone(), before_secs, after_secs)?;

    // An input seek also copies the packets since the previous keyframe. The
    // concat demuxer can expose that pre-roll even if a single MP4 hides it
    // with an edit list. Merge again so no GOP is replayed at a join.
    let bins = deps.binaries()?;
    let starts: Vec<_> = requested.iter().map(|cut| cut.start).collect();
    let aligned = keyframes_before(bins, &source.src, &starts)
        .map_err(|e| CommandError::media("finding highlight keyframes", e))?;
    let mut cuts = Vec::new();
    for (start, cut) in aligned.into_iter().zip(requested) {
        push_window(&mut cuts, start..cut.end);
    }
    // A damaged index or a file with exceptionally sparse keyframes must
    // not turn a short request into hours of temporary copies.
    if cuts.iter().map(|cut| cut.end - cut.start).sum::<u64>() > 2 * MAX_REQUEST_MS {
        return Err(invalid(
            "The video keyframes are too far apart. Select fewer events.",
        ));
    }
    let clips = &deps.paths.clips_dir;
    std::fs::create_dir_all(clips)
        .map_err(|e| CommandError::io("creating the clips directory", clips, e))?;
    let mut scratch = Stage::new(clips, "highlights-")?;
    let staged = render(
        bins,
        &source.src,
        &cuts,
        &moments,
        bounds.start,
        &mut scratch,
    )?;

    // A long reel can outlive a session removed from the library mid-render.
    // Do not publish a new copy after removal or index row reuse.
    if load_session(deps, session_id)?.started_at_ms != started_at_ms {
        return Err(invalid("This session changed while creating the reel."));
    }

    // Failures before this point clean up verified scratch files. Publish
    // only the completed file, keeping it if indexing subsequently fails.
    let (dst, _owned) = scratch.publish(
        deps.store,
        &staged,
        clips.join(format!("highlights-{session_id}.mp4")),
    )?;
    let new = index_new_clip(
        deps,
        &format!("highlights of session #{session_id}"),
        source.session.media_epoch_ms.max(0) as u64,
        &source.codec,
        &dst,
        cuts[0].start.max(bounds.start),
        cuts[cuts.len() - 1].end,
    )?;
    Ok(inherit_metadata(
        deps,
        new,
        source.session.game.as_deref(),
        &["highlights".into()],
    ))
}

fn render(
    bins: &FfmpegBinaries,
    src: &Path,
    cuts: &[Range<u64>],
    moments: &[(u64, &str)],
    lower_bound: u64,
    scratch: &mut Stage,
) -> Result<PathBuf, CommandError> {
    let mut pieces = Vec::new();
    let mut list = String::new();
    let mut chapters = Vec::new();
    let mut elapsed = 0u64;
    let mut bytes = 0u64;
    for (i, cut) in cuts.iter().enumerate() {
        let piece = scratch.reserve(&format!("{i}.mp4"))?;
        trim_lossless(bins, src, &piece, cut.start, cut.end)
            .map_err(|e| CommandError::media("cutting a highlight", e))?;
        scratch.track(&piece)?;
        let info = MediaInfo::probe(bins, &piece)
            .map_err(|e| CommandError::media("checking a highlight", e))?;
        // A packet can carry several simultaneous markers. Use one chapter at
        // their shared timestamp so none is hidden by a zero-length chapter.
        for group in moments.chunk_by(|a, b| a.0 == b.0) {
            let at = group[0].0;
            if at >= lower_bound && cut.contains(&at) {
                let mut titles = Vec::new();
                for &(_, kind) in group {
                    let mut title = kind.replace('_', " ");
                    if let Some(first) = title.get_mut(..1) {
                        first.make_ascii_uppercase();
                    }
                    if !titles.contains(&title) {
                        titles.push(title);
                    }
                }
                chapters.push(Chapter {
                    start_ms: elapsed.saturating_add(at - cut.start),
                    title: titles.join(" + "),
                });
            }
        }
        // The concat demuxer advances by each file's actual container duration.
        elapsed = elapsed.saturating_add(info.duration_ms);
        bytes = bytes.saturating_add(info.size_bytes);
        pieces.push(piece);
        // Keep every path from the database or configuration out of the list.
        list.push_str(&format!("file {i}.mp4\n"));
    }
    let layout = check_concat_layout(bins, &pieces)
        .map_err(|e| CommandError::media("checking highlight streams", e))?;
    let source = stream_layout(bins, src)
        .map_err(|e| CommandError::media("checking the session streams", e))?;
    let audio = source
        .audio_layout()
        .map_err(|e| CommandError::media("identifying session audio tracks", e))?;
    if layout.labelled_audio_layout() != Some(audio) || layout.video_count() != source.video_count()
    {
        return Err(CommandError::new(
            ErrorCode::Media,
            "A highlight is missing a recorded track.",
        ));
    }
    let manifest = scratch.write_list(&list)?;
    let combined = scratch.reserve("combined.mp4")?;
    concat_clip_sized(bins, &manifest, &combined, bytes, audio)
        .map_err(|e| CommandError::media("joining highlights", e))?;
    scratch.track(&combined)?;
    // A long reel can be many gigabytes. Release these copies before any
    // further remux. The stage also cleans up verified files on error.
    for piece in pieces {
        scratch.discard(&piece);
    }
    let info = MediaInfo::probe(bins, &combined)
        .map_err(|e| CommandError::media("checking the highlight reel", e))?;
    let video = info.video.ok_or_else(|| {
        CommandError::new(ErrorCode::Media, "The joined highlights have no video.")
    })?;
    let video_start = video.start_ms.unwrap_or(0).max(0) as u64;
    let lead_in = lower_bound.saturating_sub(cuts[0].start);
    // If a match starts between keyframes, hide the preceding frames in the
    // final MP4 after concat, so the player starts on the match itself.
    let (output, skip) = if lead_in > 0 {
        let bounded = scratch.reserve("bounded.mp4")?;
        let skip = video_start + lead_in;
        trim_lossless(bins, &combined, &bounded, skip, info.duration_ms)
            .map_err(|e| CommandError::media("trimming the match lead-in", e))?;
        scratch.track(&bounded)?;
        scratch.discard(&combined);
        (bounded, skip)
    } else {
        (combined, 0)
    };
    for chapter in &mut chapters {
        chapter.start_ms = chapter
            .start_ms
            .saturating_add(video_start)
            .saturating_sub(skip);
    }
    add_chapters(
        bins,
        &output,
        &chapters,
        info.duration_ms.saturating_sub(skip),
    )
    .map_err(|e| CommandError::media("marking the highlight reel", e))?;
    scratch.track(&output)?; // the chapter remux replaces the file
    let final_layout = stream_layout(bins, &output)
        .map_err(|e| CommandError::media("verifying the highlight tracks", e))?;
    if final_layout.labelled_audio_layout() != Some(audio.for_clip())
        || final_layout.video_count() != source.video_count()
    {
        return Err(CommandError::new(
            ErrorCode::Media,
            "The highlight reel is missing a track.",
        ));
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::sessions::tests::review_fixture;
    use crate::commands::test_support::*;
    use replayed_media::binaries::run_with_timeout;
    use replayed_store::NewEvent;
    use std::time::Duration;

    fn add_marker(f: &Fixture, session_id: i64, kind: &str, at_ms: u64) {
        f.store
            .insert_event(&NewEvent {
                session_id: Some(session_id),
                kind: kind.into(),
                at_ms,
                payload: None,
                clip_id: None,
            })
            .unwrap();
    }

    #[test]
    fn windows_are_clamped_merged_and_bounded_before_any_cut() {
        let moments = [
            (0, "kill"),
            (1_500, "kill"),
            (3_500, "kill"),
            (9_000, "kill"),
        ];
        assert_eq!(
            windows(&moments, 1_000..9_500, 1, 1).unwrap(),
            [1_000..4_500, 8_000..9_500]
        );
        let many: Vec<_> = (0..=64).map(|i| (i * 3_000, "kill")).collect();
        assert!(windows(&many, 0..200_000, 1, 1).is_err());
        assert_eq!(windows(&many, 0..200_000, 2, 1).unwrap().len(), 1);
        let long: Vec<_> = (1..=16).map(|i| (i * 120_000, "kill")).collect();
        assert!(windows(&long, 0..2_000_000, 60, 60).is_err());
    }

    #[test]
    fn invalid_requests_never_write_a_clip() {
        let f = Fixture::new();
        let (id, _) = f.add_running_session(replayed_store::SESSION_MODE_SESSION);
        let kinds = ["kill".into()];
        let extract = |kinds: &[String], before, after| {
            extract_highlights(&f.deps(), id, WALL_START_MS, None, kinds, before, after)
                .unwrap_err()
                .code
        };
        assert_eq!(extract(&[], 3, 2), ErrorCode::InvalidInput);
        assert_eq!(extract(&[" ".into()], 3, 2), ErrorCode::InvalidInput);
        assert_eq!(extract(&["kill\n".into()], 1, 0), ErrorCode::InvalidInput);
        assert_eq!(extract(&["x".repeat(65)], 1, 0), ErrorCode::InvalidInput);
        assert_eq!(
            extract(&vec!["kill".into(); 65], 1, 0),
            ErrorCode::InvalidInput
        );
        assert_eq!(extract(&kinds, 0, 0), ErrorCode::InvalidInput);
        assert_eq!(extract(&kinds, u64::MAX, 1), ErrorCode::InvalidInput);
        assert_eq!(extract(&kinds, 3, 2), ErrorCode::SessionStillRecording);
        let (finished, _) = f.add_finished_session(2, 0);
        for scope in [None, Some(99)] {
            let err = extract_highlights(&f.deps(), finished, WALL_START_MS, scope, &kinds, 1, 1)
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
        }
        add_marker(&f, finished, "kill", 500);
        let err = extract_highlights(&f.deps(), finished, WALL_START_MS + 1, None, &kinds, 1, 1)
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::InvalidInput);
        assert!(f.store.list_clips().unwrap().is_empty());
        assert_eq!(std::fs::read_dir(f.paths.clips_dir).unwrap().count(), 0);
    }

    #[test]
    fn cuts_overlapping_after_keyframe_alignment_copy_the_video_only_once() {
        let f = Fixture::new();
        let (id, path) = f.add_finished_session(5, 1_000);
        // [0.2, 1.2) and [1.4, 2.4) start on the keyframes at 0 and 1 seconds.
        add_marker(&f, id, "kill", 1_200);
        add_marker(&f, id, "kill", 2_400);
        let clip =
            extract_highlights(&f.deps(), id, WALL_START_MS, None, &["kill".into()], 0, 1).unwrap();
        assert_eq!(clip.started_at_ms, 1_000);
        assert_eq!(
            stream_md5(&f.bins, Path::new(&clip.path), 0, None),
            stream_md5(&f.bins, &path, 0, Some(2_400)),
        );
        assert_eq!(f.store.list_clips().unwrap().len(), 1);
    }

    #[test]
    fn failed_render_leaves_no_temporary_files_and_retry_respects_an_existing_name() {
        let f = Fixture::new();
        let (id, _) = f.add_finished_session(3, 0);
        add_marker(&f, id, "kill", 1_000);
        let prior = f.paths.clips_dir.join(format!("highlights-{id}.mp4"));
        std::fs::write(&prior, b"earlier edit").unwrap();
        let broken = FfmpegBinaries {
            ffmpeg: f.paths.clips_dir.join("no-such-ffmpeg"),
            ffprobe: f.bins.ffprobe.clone(),
        };
        let deps = Deps {
            bins: Some(&broken),
            ..f.deps()
        };
        let kinds = ["kill".into()];
        let err = extract_highlights(&deps, id, WALL_START_MS, None, &kinds, 1, 1).unwrap_err();
        assert_eq!(err.code, ErrorCode::Media);
        assert!(f.store.list_clips().unwrap().is_empty());
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 1);
        let clip = extract_highlights(&f.deps(), id, WALL_START_MS, None, &kinds, 1, 1).unwrap();
        assert_ne!(Path::new(&clip.path), prior);
        assert_eq!(std::fs::read(&prior).unwrap(), b"earlier edit");
    }

    #[test]
    fn one_reel_keeps_isolated_tracks_the_mix_and_markers_across_a_gap() {
        use replayed_media::AudioLayout;
        for audio in [
            AudioLayout::GameMic,
            AudioLayout::GameApp,
            AudioLayout::GameMicApp,
        ] {
            check_reel(audio);
        }
    }

    fn check_reel(audio: replayed_media::AudioLayout) {
        let f = Fixture::new();
        let (id, path) = review_fixture(&f, 12, 1_000, |path| {
            let mut cmd = replayed_media::sidecar_command(&f.bins.ffmpeg);
            cmd.args(["-v", "error", "-y"])
                .args([
                    "-f",
                    "lavfi",
                    "-i",
                    "testsrc2=size=320x180:rate=10:duration=12",
                ])
                .args(["-f", "lavfi", "-i", "sine=frequency=440:duration=12"])
                .args(["-f", "lavfi", "-i", "sine=frequency=660:duration=12"]);
            if audio.titles().len() == 3 {
                cmd.args(["-f", "lavfi", "-i", "sine=frequency=880:duration=12"]);
            }
            cmd.args(["-map", "0:v"]);
            for (index, label) in audio.titles().iter().enumerate() {
                cmd.arg("-map")
                    .arg(format!("{}:a", index + 1))
                    .arg(format!("-metadata:s:a:{index}"))
                    .arg(format!("title={label}"));
            }
            cmd.args(["-c:v", "mpeg4", "-g", "10", "-c:a", "aac"])
                .arg(path);
            let out = run_with_timeout(cmd, Duration::from_secs(30)).unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        });
        let untouched = std::fs::read(&path).unwrap();
        for (kind, at_ms) in [
            ("kill", 1_500),
            ("game_start", 3_250),
            ("kill", 3_500),
            ("bookmark", 3_500),
            ("death", 6_000),
            ("bookmark", 9_000),
            ("game_end", 9_500),
            ("kill", 11_000),
        ] {
            add_marker(&f, id, kind, at_ms);
        }
        let kinds = ["kill".into(), "bookmark".into()];
        let clip = extract_highlights(&f.deps(), id, WALL_START_MS, Some(0), &kinds, 1, 1).unwrap();
        let output = Path::new(&clip.path);
        assert_eq!(output.parent(), Some(f.paths.clips_dir.as_path()));
        assert_eq!(std::fs::read(&path).unwrap(), untouched);
        assert_eq!(clip.game.as_deref(), Some("Dota 2"));
        assert_eq!(clip.tags, ["highlights"]);
        assert_eq!(clip.codec, "mpeg4");
        assert_eq!(clip.started_at_ms, 3_250);
        // [2.25,3.5) and [7,8.5) in session time. The match starts between keyframes.
        assert!((2_700..2_900).contains(&clip.duration_ms), "{clip:?}");
        assert_eq!(
            stream_layout(&f.bins, output)
                .unwrap()
                .labelled_audio_layout(),
            Some(audio.for_clip())
        );
        assert_eq!(clip.size_bytes, output.metadata().unwrap().len());
        assert_eq!(f.store.list_clips().unwrap().len(), 1);
        assert_eq!(f.store.events_for_session(id).unwrap().len(), 8);
        assert_eq!(std::fs::read_dir(f.paths.clips_dir).unwrap().count(), 1);
        let mut cmd = replayed_media::sidecar_command(&f.bins.ffprobe);
        cmd.args(["-v", "error", "-print_format", "json", "-show_chapters"])
            .arg(output);
        let out = run_with_timeout(cmd, Duration::from_secs(10)).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let chapters = json["chapters"].as_array().unwrap();
        assert_eq!(chapters.len(), 3, "{chapters:?}");
        for (chapter, title, time) in [
            (&chapters[1], "Kill + Bookmark", 0.25),
            (&chapters[2], "Bookmark", 2.25),
        ] {
            assert_eq!(chapter["tags"]["title"], title);
            let at = chapter["start_time"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            assert!((at - time).abs() < 0.08, "{chapters:?}");
        }
    }
}
