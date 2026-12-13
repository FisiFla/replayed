//! Ordered, non-destructive stream-copy edits of library clips.

use super::*;
use replayed_media::binaries::run_with_timeout;
use replayed_media::edit::{add_chapters, concat_lossless_sized, Chapter};
use replayed_media::probe::keyframes_before;
use replayed_media::StreamLayout;
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cut {
    pub id: i64,
    pub start_ms: u64,
    pub end_ms: u64,
}

const MAX_CUTS: usize = 64;
const MAX_MS: u64 = 30 * 60 * 1_000;

fn check_duration(ms: u64) -> Result<(), CommandError> {
    if ms > MAX_MS {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "Keep the sequence within 30 minutes, including keyframe lead-in and packet rounding.",
        ));
    }
    Ok(())
}

fn validate_budget(cuts: &[Cut]) -> Result<(), CommandError> {
    if !(1..=MAX_CUTS).contains(&cuts.len()) {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "Choose between 1 and 64 cuts.",
        ));
    }
    let mut total = 0u64;
    for cut in cuts {
        if cut.start_ms >= cut.end_ms {
            return Err(CommandError::new(
                ErrorCode::InvalidRange,
                format!("The cut from clip #{} must end after it starts.", cut.id),
            ));
        }
        total = total.saturating_add(cut.end_ms - cut.start_ms);
    }
    check_duration(total)
}

/// Use the shared codec, timestamp and audio role comparison. The MP4 chapter
/// text track is regenerated, so only A/V streams participate.
fn inspect(bins: &FfmpegBinaries, path: &Path) -> anyhow::Result<(MediaInfo, StreamLayout)> {
    let mut cmd = replayed_media::sidecar_command(&bins.ffprobe);
    // A library recording is a local MP4. Never let a renamed playlist
    // cause the probe to open a second file or contact a remote server.
    cmd.args([
        "-v",
        "error",
        "-protocol_whitelist",
        "file",
        "-f",
        "mov",
        "-show_format",
        "-show_streams",
        "-of",
        "json",
    ])
    .arg(path);
    let probe = run_with_timeout(cmd, Duration::from_secs(15))?;
    if !probe.status.success() {
        anyhow::bail!(
            "ffprobe rejected the video: {}",
            String::from_utf8_lossy(&probe.stderr).trim()
        );
    }
    let json = String::from_utf8_lossy(&probe.stdout);
    let info = MediaInfo::from_ffprobe_json(&json)?;
    let mut streams = StreamLayout::from_ffprobe_json(&json)?;
    streams
        .streams
        .retain(|stream| stream.kind == "video" || stream.kind == "audio");
    if streams.video_count() != 1 || info.duration_ms == 0 {
        anyhow::bail!("expected one video track with a positive duration");
    }
    streams.validate_for_concat()?;
    Ok((info, streams))
}

/// Resolve each distinct clip once. Grouping probes by source must never
/// reorder, coalesce or deduplicate any of the user's cuts.
fn resolve(
    deps: &Deps<'_>,
    cuts: &mut [Cut],
) -> Result<(BTreeMap<i64, Clip>, StreamLayout), CommandError> {
    let mut clips = BTreeMap::new();
    for cut in cuts.iter() {
        if let std::collections::btree_map::Entry::Vacant(entry) = clips.entry(cut.id) {
            let clip = find_clip(deps.store, cut.id)?;
            if clip.is_screenshot() {
                return Err(CommandError::new(
                    ErrorCode::InvalidInput,
                    format!("Clip #{} is a screenshot. Choose a video instead.", cut.id),
                ));
            }
            if !clip.path.is_file() {
                return Err(CommandError::new(
                    ErrorCode::Io,
                    format!("Clip #{} is missing from disk.", cut.id),
                ));
            }
            require_clip_source(&clip, deps.paths)?;
            entry.insert(clip);
        }
    }
    let bins = deps.binaries()?;
    let mut expected = None;
    for (&id, clip) in &clips {
        let (info, layout) = inspect(bins, &clip.path)
            .map_err(|e| CommandError::media(&format!("checking clip #{id}"), e))?;
        if expected.as_ref().is_some_and(|first| first != &layout) {
            return Err(CommandError::new(
                ErrorCode::Media,
                format!("Clip #{id} has a different stream layout. Match the video codec, size, timing and audio tracks."),
            ));
        }
        expected = Some(layout);
        let mut starts = Vec::new();
        for cut in cuts.iter().filter(|c| c.id == id) {
            validate_range("clip", id, info.duration_ms, cut.start_ms, cut.end_ms)?;
            starts.push(cut.start_ms);
        }
        let aligned = keyframes_before(bins, &clip.path, &starts)
            .map_err(|e| CommandError::media(&format!("finding keyframes for clip #{id}"), e))?;
        for (cut, start) in cuts.iter_mut().filter(|c| c.id == id).zip(aligned) {
            cut.start_ms = start;
        }
    }
    validate_budget(cuts)?;
    let layout =
        expected.ok_or_else(|| CommandError::new(ErrorCode::InvalidInput, "Choose a cut."))?;
    Ok((clips, layout))
}

/// Every path sent through the concat demuxer is generated inside the private
/// directory. Titles, database paths and client input never enter the manifest.
fn render(
    deps: &Deps<'_>,
    clips: &BTreeMap<i64, Clip>,
    cuts: &[Cut],
    expected: &StreamLayout,
    scratch: &Path,
) -> Result<(PathBuf, u64), CommandError> {
    let bins = deps.binaries()?;
    let mut chapters = Vec::with_capacity(cuts.len());
    let mut list = String::new();
    let mut elapsed = 0u64;
    let mut bytes = 0u64;
    for (i, cut) in cuts.iter().enumerate() {
        let clip = &clips[&cut.id];
        require_clip_source(clip, deps.paths)?;
        let piece = scratch.join(format!("{i}.mp4"));
        trim_lossless(bins, &clip.path, &piece, cut.start_ms, cut.end_ms).map_err(|e| {
            CommandError::media(&format!("cutting part {} from clip #{}", i + 1, clip.id), e)
        })?;
        let (info, layout) = inspect(bins, &piece)
            .map_err(|e| CommandError::media(&format!("checking part {}", i + 1), e))?;
        if expected != &layout {
            return Err(CommandError::new(
                ErrorCode::Media,
                format!("Part {} has incompatible video or audio tracks.", i + 1),
            ));
        }
        let title = clip
            .title
            .as_deref()
            .and_then(|title| replayed_store::normalize_title(title).ok().flatten())
            .unwrap_or_else(|| format!("Part {}", i + 1));
        chapters.push(Chapter {
            start_ms: elapsed,
            title,
        });
        // The concat demuxer advances by actual container duration, which
        // includes any pre-roll and rounding to full packets.
        elapsed = elapsed.saturating_add(info.duration_ms);
        check_duration(elapsed)?;
        bytes = bytes.saturating_add(info.size_bytes);
        list.push_str(&format!("file {i}.mp4\n"));
    }
    let audio = expected
        .audio_layout()
        .map_err(|e| CommandError::media("identifying sequence audio", e))?;
    let manifest = scratch.join("cuts.txt");
    std::fs::write(&manifest, list)
        .map_err(|e| CommandError::io("writing the sequence list", &manifest, e))?;
    let output = scratch.join("sequence.mp4");
    concat_lossless_sized(bins, &manifest, &output, bytes, audio)
        .map_err(|e| CommandError::media("joining the sequence", e))?;
    for i in 0..cuts.len() {
        discard_partial(&scratch.join(format!("{i}.mp4")));
    }
    let info = MediaInfo::probe(bins, &output)
        .map_err(|e| CommandError::media("checking the sequence", e))?;
    let delay = info
        .video
        .and_then(|v| v.start_ms)
        .unwrap_or_default()
        .max(0) as u64;
    for chapter in chapters.iter_mut().skip(1) {
        chapter.start_ms = chapter.start_ms.saturating_add(delay);
    }
    if chapters
        .last()
        .is_some_and(|c| c.start_ms >= info.duration_ms)
    {
        return Err(CommandError::new(
            ErrorCode::Media,
            "The joined sequence lost its last part.",
        ));
    }
    add_chapters(bins, &output, &chapters, info.duration_ms)
        .map_err(|e| CommandError::media("marking the sequence chapters", e))?;
    let (info, actual) =
        inspect(bins, &output).map_err(|e| CommandError::media("verifying the sequence", e))?;
    if &actual != expected {
        return Err(CommandError::new(
            ErrorCode::Media,
            "The sequence lost a recorded track.",
        ));
    }
    check_duration(info.duration_ms)?;
    Ok((output, info.duration_ms))
}

pub fn assemble_sequence(deps: &Deps<'_>, cuts: &[Cut]) -> Result<ClipDto, CommandError> {
    validate_budget(cuts)?;
    let mut cuts = cuts.to_vec();
    let (clips, layout) = resolve(deps, &mut cuts)?;
    let root = &deps.paths.clips_dir;
    std::fs::create_dir_all(root)
        .map_err(|e| CommandError::io("creating the clips directory", root, e))?;
    let scratch = tempfile::tempdir_in(root)
        .map_err(|e| CommandError::io("staging the sequence", root, e))?;
    let (staged, duration_ms) = render(deps, &clips, &cuts, &layout, scratch.path())?;
    let dst = free_output_path(deps.store, root.join(format!("sequence-{}.mp4", now_ms())))?;
    std::fs::rename(&staged, &dst).map_err(|e| {
        discard_partial(&dst);
        CommandError::io("saving the sequence", &dst, e)
    })?;

    // Keep an already-published edit even if its database write fails.
    let first = &clips[&cuts[0].id];
    let new = index_new_clip(
        deps,
        "sequence",
        first.started_at_ms.saturating_add(cuts[0].start_ms),
        &first.codec,
        &dst,
        0,
        duration_ms,
    )?;
    if let Err(e) = deps
        .store
        .set_clip_title(new.id, &format!("Sequence #{}", new.id))
    {
        tracing::warn!("could not set the title on sequence #{}: {e:#}", new.id);
    }
    let game = first
        .game
        .as_deref()
        .filter(|_| clips.values().all(|c| c.game == first.game));
    Ok(inherit_metadata(deps, new, game, &["sequence".into()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::*;
    use replayed_media::{stream_layout, AudioLayout};

    fn cut(id: i64, start_ms: u64, end_ms: u64) -> Cut {
        Cut {
            id,
            start_ms,
            end_ms,
        }
    }

    #[test]
    fn only_bounded_nonempty_id_based_cuts_are_accepted() {
        let wire = r#"{"id":7,"start_ms":2,"end_ms":4}"#;
        assert_eq!(serde_json::from_str::<Cut>(wire).unwrap().start_ms, 2);
        let arbitrary = r#"{"id":7,"start_ms":2,"end_ms":4,"path":"other.mp4"}"#;
        assert!(serde_json::from_str::<Cut>(arbitrary).is_err());
        validate_budget(&[cut(1, 0, MAX_MS)]).unwrap();
        validate_budget(&[cut(1, 0, 1000); 64]).unwrap();
        for cuts in [
            vec![],
            vec![cut(1, 0, 1000); 65],
            vec![cut(1, 0, MAX_MS), cut(1, 0, 1)],
            vec![cut(1, 0, 1), cut(1, 0, u64::MAX)],
            vec![cut(1, 5, 5)],
            vec![cut(1, 5, 3)],
        ] {
            validate_budget(&cuts).unwrap_err();
        }
    }

    #[test]
    fn repeated_cuts_keep_packet_order_and_replace_prior_chapters_at_actual_boundaries() {
        let f = Fixture::new();
        let (a, first) = f.add_real_clip("a.mp4", 4);
        let (b, second) = f.add_real_clip("b.mp4", 3);
        add_chapters(
            &f.bins,
            &first,
            &[Chapter {
                start_ms: 500,
                title: "Previous".into(),
            }],
            4000,
        )
        .unwrap();
        let named = "Finish #1 = [point]";
        f.store.set_clip_title(a, named).unwrap();
        for id in [a, b] {
            f.store.set_clip_game(id, Some("Dota 2")).unwrap();
        }
        let originals = [
            std::fs::read(&first).unwrap(),
            std::fs::read(&second).unwrap(),
        ];
        let cuts = [
            cut(a, 2200, 3000),
            cut(b, 1000, 2000),
            cut(a, 0, 1000),
            cut(a, 2200, 3000),
        ];
        let saved = assemble_sequence(&f.deps(), &cuts).unwrap();
        let path = Path::new(&saved.path);
        assert_eq!(saved.duration_ms, 4000);
        assert_eq!(saved.started_at_ms, 2000);
        assert_eq!(saved.game.as_deref(), Some("Dota 2"));
        assert_eq!(saved.title, Some(format!("Sequence #{}", saved.id)));
        assert_eq!(saved.tags, ["sequence"]);
        assert_eq!(f.store.list_clips().unwrap().len(), 3);
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 3);
        assert_eq!(std::fs::read(&first).unwrap(), originals[0]);
        assert_eq!(std::fs::read(&second).unwrap(), originals[1]);
        let mut cmd = replayed_media::sidecar_command(&f.bins.ffprobe);
        cmd.args(["-v", "error", "-show_chapters", "-of", "json"])
            .arg(path);
        let result = run_with_timeout(cmd, Duration::from_secs(10)).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        let chapters = data["chapters"].as_array().unwrap();
        assert_eq!(chapters.len(), 4);
        for (i, (src, start, title)) in [
            (&first, 2000, named),
            (&second, 1000, "Part 2"),
            (&first, 0, named),
            (&first, 2000, named),
        ]
        .into_iter()
        .enumerate()
        {
            assert_eq!(
                stream_md5(&f.bins, path, i as u64 * 1000, Some(1000)),
                stream_md5(&f.bins, src, start, Some(1000))
            );
            assert_eq!(chapters[i]["tags"]["title"], title);
            assert_eq!(
                chapters[i]["start_time"]
                    .as_str()
                    .unwrap()
                    .parse::<f64>()
                    .unwrap(),
                i as f64
            );
        }
    }

    #[test]
    fn stale_duration_screenshots_and_unrelated_paths_never_produce_a_sequence() {
        let f = Fixture::new();
        let stale = f.add_row("short.mp4", 0, 9000, 1);
        write_test_video(&f.bins, &f.paths.clips_dir.join("short.mp4"), 1);
        let outside = f.add_row("../unrelated.mp4", 0, 1000, 1);
        let image = f
            .store
            .insert_screenshot(&replayed_store::NewScreenshot {
                path: f.paths.clips_dir.join("screen.png"),
                size_bytes: 100,
            })
            .unwrap();
        for (input, error) in [
            (cut(stale, 0, 2000), ErrorCode::OutOfRange),
            (cut(outside, 0, 500), ErrorCode::InvalidInput),
            (cut(image, 0, 500), ErrorCode::InvalidInput),
            (cut(1234, 0, 500), ErrorCode::ClipNotFound),
        ] {
            let err = assemble_sequence(&f.deps(), &[cut(stale, 0, 500), input]).unwrap_err();
            assert_eq!(err.code, error, "{err}");
        }
        let bad = FfmpegBinaries {
            ffmpeg: f.paths.clips_dir.join("missing-ffmpeg"),
            ffprobe: f.bins.ffprobe.clone(),
        };
        let deps = Deps {
            bins: Some(&bad),
            ..f.deps()
        };
        let err = assemble_sequence(&deps, &[cut(stale, 0, 500)]).unwrap_err();
        assert_eq!(err.code, ErrorCode::Media);
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 1);
        assert_eq!(f.store.list_clips().unwrap().len(), 3);
    }

    #[test]
    fn playlists_and_incompatible_track_clocks_are_refused_before_staging() {
        let f = Fixture::new();
        let (a, path) = f.add_real_clip("a.mp4", 2);
        let b = f.add_row("other-clock.mp4", 0, 2000, 1);
        let mut cmd = replayed_media::sidecar_command(&f.bins.ffmpeg);
        cmd.args(["-v", "error", "-y", "-i"])
            .arg(path)
            .args(["-c", "copy", "-video_track_timescale", "90000"])
            .arg(f.paths.clips_dir.join("other-clock.mp4"));
        assert!(run_with_timeout(cmd, Duration::from_secs(15))
            .unwrap()
            .status
            .success());
        let playlist = f.add_row("list.mp4", 0, 2000, 1);
        std::fs::write(
            f.paths.clips_dir.join("list.mp4"),
            b"ffconcat version 1.0\nfile 'a.mp4'\n",
        )
        .unwrap();
        for other in [b, playlist] {
            let err =
                assemble_sequence(&f.deps(), &[cut(a, 0, 500), cut(other, 0, 500)]).unwrap_err();
            assert_eq!(err.code, ErrorCode::Media, "{err}");
        }
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 3);
        assert_eq!(f.store.list_clips().unwrap().len(), 3);
    }

    #[test]
    fn one_cut_keeps_the_mix_and_isolated_audio_and_incompatible_sources_cannot_be_joined() {
        let f = Fixture::new();
        let make = |name: &str, audio: AudioLayout| {
            let id = f.add_row(name, 0, 2000, 1);
            let mut cmd = replayed_media::sidecar_command(&f.bins.ffmpeg);
            cmd.args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=64x48:r=10:d=2",
            ])
            .args(["-f", "lavfi", "-i", "sine=d=2", "-map", "0:v"]);
            for (index, label) in audio.titles().iter().enumerate() {
                cmd.args(["-map", "1:a"])
                    .arg(format!("-metadata:s:a:{index}"))
                    .arg(format!("title={label}"));
            }
            cmd.args(["-c:v", "mpeg4", "-g", "10", "-c:a", "aac"])
                .arg(f.paths.clips_dir.join(name));
            assert!(run_with_timeout(cmd, Duration::from_secs(15))
                .unwrap()
                .status
                .success());
            id
        };
        let a = make("app.mp4", AudioLayout::MixedGameApp);
        let b = make("mic.mp4", AudioLayout::MixedGameMic);
        let input = cut(a, 300, 1200);
        let err = assemble_sequence(&f.deps(), &[input, cut(b, 0, 500)]).unwrap_err();
        assert_eq!(err.code, ErrorCode::Media);
        assert!(err.message.contains("stream layout"));
        assert_eq!(f.store.list_clips().unwrap().len(), 2);
        let saved = assemble_sequence(&f.deps(), &[input]).unwrap();
        let layout = stream_layout(&f.bins, Path::new(&saved.path)).unwrap();
        assert_eq!(layout.audio_layout().unwrap(), AudioLayout::MixedGameApp);
        assert_eq!(f.store.list_clips().unwrap().len(), 3);
    }
}
