//! Ordered edits of library clips. Copy video by default, render only on an explicit canvas choice.

use super::*;
use crate::commands::staging::Stage;
use replayed_media::binaries::run_with_timeout;
use replayed_media::edit::{concat_lossless_sized, finish_sequence, Chapter, SequencePiece};
use replayed_media::probe::keyframes_before;
use replayed_media::{montage, StreamLayout};
use std::collections::BTreeMap;
use std::time::Duration;

#[derive(Clone, Copy, Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cut {
    pub id: i64,
    pub created_at_ms: i64,
    pub start_ms: u64,
    pub end_ms: u64,
    /// Cut percent × project percent, where 10,000 is unchanged.
    pub gain_bps: u16,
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
        if cut.gain_bps > 10_000 {
            return Err(CommandError::new(
                ErrorCode::InvalidInput,
                "Volume must be between 0 and 100%.",
            ));
        }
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

struct Source {
    clip: Clip,
    layout: StreamLayout,
}

/// Resolve and probe each distinct library video once. Every cut, including
/// repeats, has to reference the exact version the editor was shown.
fn resolve(
    deps: &Deps<'_>,
    cuts: &[Cut],
    cancelled: &dyn Fn() -> bool,
) -> Result<BTreeMap<i64, Source>, CommandError> {
    let mut clips = BTreeMap::new();
    for cut in cuts {
        let clip = match clips.entry(cut.id) {
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(find_clip(deps.store, cut.id)?)
            }
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        };
        require_active_video(deps, clip, cut.created_at_ms)?;
    }
    let mut sources = BTreeMap::new();
    for (id, clip) in clips {
        if cancelled() {
            return Err(CommandError::new(ErrorCode::Media, "Render cancelled."));
        }
        let (info, layout) = inspect(deps.binaries()?, &clip.path)
            .map_err(|e| CommandError::media(&format!("checking clip #{id}"), e))?;
        for member in cuts.iter().filter(|c| c.id == id) {
            validate_range("clip", id, info.duration_ms, member.start_ms, member.end_ms)?;
        }
        sources.insert(id, Source { clip, layout });
    }
    Ok(sources)
}

fn align_for_copy(
    deps: &Deps<'_>,
    sources: &BTreeMap<i64, Source>,
    cuts: &mut [Cut],
) -> Result<(), CommandError> {
    let expected = &sources[&cuts[0].id].layout;
    let bins = deps.binaries()?;
    for (&id, source) in sources {
        if expected != &source.layout {
            return Err(CommandError::new(
                ErrorCode::Media,
                format!("Clip #{id} has a different stream layout. Select a render size under Output to combine different video or audio formats."),
            ));
        }
        let starts: Vec<_> = cuts
            .iter()
            .filter(|c| c.id == id)
            .map(|c| c.start_ms)
            .collect();
        let aligned = keyframes_before(bins, &source.clip.path, &starts)
            .map_err(|e| CommandError::media(&format!("finding keyframes for clip #{id}"), e))?;
        for (cut, start) in cuts.iter_mut().filter(|c| c.id == id).zip(aligned) {
            cut.start_ms = start;
        }
    }
    validate_budget(cuts)
}

fn part_title(clip: &Clip, index: usize) -> String {
    clip.title
        .as_deref()
        .and_then(|title| replayed_store::normalize_title(title).ok().flatten())
        .unwrap_or_else(|| format!("Part {}", index + 1))
}

/// Touching cuts on the same source need only one keyframe seek. A change in
/// volume creates a chapter inside that piece, without replaying the lead-in.
fn contiguous(cuts: &[Cut]) -> impl Iterator<Item = &[Cut]> {
    cuts.chunk_by(|a, b| {
        a.id == b.id && a.created_at_ms == b.created_at_ms && a.end_ms == b.start_ms
    })
}

/// Every path sent through the concat demuxer is generated inside the private
/// directory. Titles, database paths and client input never enter the manifest.
fn render(
    deps: &Deps<'_>,
    sources: &BTreeMap<i64, Source>,
    cuts: &[Cut],
    ranges: &[Cut],
    expected: &StreamLayout,
    scratch: &mut Stage,
) -> Result<(PathBuf, u64), CommandError> {
    let bins = deps.binaries()?;
    let mut chapters = Vec::with_capacity(cuts.len());
    let mut pieces = Vec::with_capacity(ranges.len());
    let mut list = String::new();
    let mut elapsed = 0u64;
    let mut bytes = 0u64;
    for (i, (cut, group)) in ranges.iter().zip(contiguous(cuts)).enumerate() {
        let clip = &sources[&cut.id].clip;
        require_active_video(deps, clip, cut.created_at_ms)?;
        let piece = scratch.reserve(&format!("{i}.mp4"))?;
        trim_lossless(bins, &clip.path, &piece, cut.start_ms, cut.end_ms).map_err(|e| {
            CommandError::media(&format!("cutting part {} from clip #{}", i + 1, clip.id), e)
        })?;
        scratch.track(&piece)?;
        let (info, layout) = inspect(bins, &piece)
            .map_err(|e| CommandError::media(&format!("checking part {}", i + 1), e))?;
        if expected != &layout {
            return Err(CommandError::new(
                ErrorCode::Media,
                format!("Part {} has incompatible video or audio tracks.", i + 1),
            ));
        }
        let mut levels = Vec::with_capacity(group.len());
        for (n, member) in group.iter().enumerate() {
            let title = part_title(clip, chapters.len());
            let offset = if n == 0 {
                0
            } else {
                member.start_ms - cut.start_ms
            };
            chapters.push(Chapter {
                start_ms: elapsed.saturating_add(offset),
                title,
            });
            levels.push((offset, member.gain_bps));
        }
        pieces.push(SequencePiece {
            path: piece,
            duration_ms: info.duration_ms,
            levels,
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
    let manifest = scratch.write_list(&list)?;
    let output = scratch.reserve("sequence.mp4")?;
    concat_lossless_sized(bins, &manifest, &output, bytes, audio)
        .map_err(|e| CommandError::media("joining the sequence", e))?;
    scratch.track(&output)?;
    if audio == replayed_media::AudioLayout::Silent || cuts.iter().all(|c| c.gain_bps == 10_000) {
        for piece in &pieces {
            scratch.discard(&piece.path);
        }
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
    finish_sequence(bins, &output, &chapters, info.duration_ms, &pieces, delay)
        .map_err(|e| CommandError::media("applying sequence chapters and volume", e))?;
    scratch.track(&output)?; // the chapter remux replaces the file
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
    let mut ranges: Vec<_> = contiguous(cuts)
        .map(|group| Cut {
            end_ms: group[group.len() - 1].end_ms,
            ..group[0]
        })
        .collect();
    let sources = resolve(deps, &ranges, &|| false)?;
    align_for_copy(deps, &sources, &mut ranges)?;
    let first = &sources[&ranges[0].id];
    let mut scratch = stage(deps)?;
    let (staged, duration_ms) = render(deps, &sources, cuts, &ranges, &first.layout, &mut scratch)?;
    publish(
        deps,
        &sources,
        &ranges[0],
        &first.clip.codec,
        &scratch,
        &staged,
        duration_ms,
    )
}

fn stage(deps: &Deps<'_>) -> Result<Stage, CommandError> {
    let root = &deps.paths.clips_dir;
    std::fs::create_dir_all(root)
        .map_err(|e| CommandError::io("creating the clips directory", root, e))?;
    Stage::new(root, "sequence-")
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Framing {
    pub aspect: montage::Aspect,
    /// One centre-crop choice per cut, in the same order as the timeline.
    pub fill: Vec<bool>,
}

/// The user explicitly chose a new canvas and one mixed track. Never fall
/// back to a video encode when the lossless path rejects a source.
pub fn render_sequence(
    deps: &Deps<'_>,
    cuts: &[Cut],
    framing: Framing,
    cancelled: &dyn Fn() -> bool,
) -> Result<Option<ClipDto>, CommandError> {
    validate_budget(cuts)?;
    if framing.fill.len() != cuts.len() {
        return Err(CommandError::new(
            ErrorCode::InvalidInput,
            "Choose framing for every cut.",
        ));
    }
    let sources = match resolve(deps, cuts, cancelled) {
        Err(_) if cancelled() => return Ok(None),
        result => result?,
    };
    let parts: Vec<_> = cuts
        .iter()
        .zip(framing.fill)
        .enumerate()
        .map(|(index, (cut, fill))| {
            let source = &sources[&cut.id];
            montage::Part {
                path: source.clip.path.clone(),
                start_ms: cut.start_ms,
                end_ms: cut.end_ms,
                gain_bps: cut.gain_bps,
                fill,
                has_audio: source.layout.audio_count() > 0,
                title: part_title(&source.clip, index),
            }
        })
        .collect();
    let mut scratch = stage(deps)?;
    let bins = deps.binaries()?;
    let working_dir = scratch.path().to_owned();
    let result = montage::render_tracked(
        bins,
        &parts,
        framing.aspect,
        &working_dir,
        cancelled,
        |path| scratch.open_created(path).map(drop),
    );
    if cancelled() {
        return Ok(None);
    }
    let staged = result.map_err(|e| CommandError::media("rendering the sequence", e))?;
    let (info, layout) =
        inspect(bins, &staged).map_err(|e| CommandError::media("checking the rendered clip", e))?;
    let expected_audio = usize::from(parts.iter().any(|part| part.has_audio));
    if layout.audio_count() != expected_audio
        || !info.video.is_some_and(|video| video.codec == "h264")
    {
        return Err(CommandError::new(
            ErrorCode::Media,
            "The rendered clip is missing a track.",
        ));
    }
    check_duration(info.duration_ms)?;
    if cancelled() {
        return Ok(None);
    }
    publish(
        deps,
        &sources,
        &cuts[0],
        "h264",
        &scratch,
        &staged,
        info.duration_ms,
    )
    .map(Some)
}

fn publish(
    deps: &Deps<'_>,
    sources: &BTreeMap<i64, Source>,
    first_cut: &Cut,
    codec: &str,
    scratch: &Stage,
    staged: &Path,
    duration_ms: u64,
) -> Result<ClipDto, CommandError> {
    // A long render must not publish footage that was removed in the meantime.
    for source in sources.values() {
        require_active_video(deps, &source.clip, source.clip.created_at_ms)?;
    }
    let root = &deps.paths.clips_dir;
    let (dst, _owned) = scratch.publish(
        deps.store,
        staged,
        root.join(format!("sequence-{}.mp4", now_ms())),
    )?;

    // Keep an already-published edit even if its database write fails.
    let first = &sources[&first_cut.id].clip;
    let new = index_new_clip(
        deps,
        "sequence",
        first.started_at_ms.saturating_add(first_cut.start_ms),
        codec,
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
        .filter(|_| sources.values().all(|s| s.clip.game == first.game));
    Ok(inherit_metadata(deps, new, game, &["sequence".into()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::*;
    use replayed_media::edit::add_chapters;
    use replayed_media::{stream_layout, AudioLayout};

    fn cut(f: &Fixture, id: i64, start_ms: u64, end_ms: u64) -> Cut {
        let created_at_ms = f
            .store
            .get_clip(id)
            .unwrap()
            .map_or(0, |clip| clip.created_at_ms);
        Cut {
            id,
            created_at_ms,
            start_ms,
            end_ms,
            gain_bps: 10_000,
        }
    }

    #[test]
    fn only_bounded_nonempty_id_based_cuts_are_accepted() {
        let wire = r#"{"id":7,"created_at_ms":42,"start_ms":2,"end_ms":4,"gain_bps":5000}"#;
        assert_eq!(serde_json::from_str::<Cut>(wire).unwrap().created_at_ms, 42);
        let arbitrary = r#"{"id":7,"created_at_ms":42,"start_ms":2,"end_ms":4,"gain_bps":5000,"path":"other.mp4"}"#;
        assert!(serde_json::from_str::<Cut>(arbitrary).is_err());
        let missing_identity = r#"{"id":7,"start_ms":2,"end_ms":4,"gain_bps":5000}"#;
        assert!(serde_json::from_str::<Cut>(missing_identity).is_err());
        let missing_gain = r#"{"id":7,"created_at_ms":42,"start_ms":2,"end_ms":4}"#;
        assert!(serde_json::from_str::<Cut>(missing_gain).is_err());
        let cut = |id, start_ms, end_ms| Cut {
            id,
            created_at_ms: 42,
            start_ms,
            end_ms,
            gain_bps: 10_000,
        };
        validate_budget(&[cut(1, 0, MAX_MS)]).unwrap();
        validate_budget(&[cut(1, 0, 1000); 64]).unwrap();
        for cuts in [
            vec![],
            vec![cut(1, 0, 1000); 65],
            vec![cut(1, 0, MAX_MS), cut(1, 0, 1)],
            vec![cut(1, 0, 1), cut(1, 0, u64::MAX)],
            vec![cut(1, 5, 5)],
            vec![cut(1, 5, 3)],
            vec![Cut {
                gain_bps: 10_001,
                ..cut(1, 0, 1000)
            }],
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
            cut(&f, a, 2200, 3000),
            cut(&f, b, 1000, 2000),
            cut(&f, a, 0, 1000),
            cut(&f, a, 2200, 3000),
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
        let muted = assemble_sequence(
            &f.deps(),
            &[Cut {
                gain_bps: 0,
                ..cuts[0]
            }],
        )
        .unwrap();
        let tracks = stream_layout(&f.bins, Path::new(&muted.path)).unwrap();
        assert_eq!(tracks.audio_layout().unwrap(), AudioLayout::Silent);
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
            (cut(&f, stale, 0, 2000), ErrorCode::OutOfRange),
            (cut(&f, outside, 0, 500), ErrorCode::InvalidInput),
            (cut(&f, image, 0, 500), ErrorCode::InvalidInput),
            (cut(&f, 1234, 0, 500), ErrorCode::ClipNotFound),
        ] {
            let err = assemble_sequence(&f.deps(), &[cut(&f, stale, 0, 500), input]).unwrap_err();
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
        let err = assemble_sequence(&deps, &[cut(&f, stale, 0, 500)]).unwrap_err();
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
            let err = assemble_sequence(&f.deps(), &[cut(&f, a, 0, 500), cut(&f, other, 0, 500)])
                .unwrap_err();
            assert_eq!(err.code, ErrorCode::Media, "{err}");
        }
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 3);
        assert_eq!(f.store.list_clips().unwrap().len(), 3);
    }

    #[test]
    fn explicit_render_combines_incompatible_clips_without_changing_originals() {
        let f = Fixture::new();
        let (a, first) = f.add_real_clip("a.mp4", 2);
        let b = make_audio(&f, "b.mp4", AudioLayout::MixedGameMic);
        let cuts = [cut(&f, a, 400, 900), cut(&f, b, 200, 700)];
        let framing = || Framing {
            aspect: montage::Aspect::Square,
            fill: vec![false, true],
        };
        let original = std::fs::read(&first).unwrap();
        let refusal = assemble_sequence(&f.deps(), &cuts).unwrap_err();
        assert_eq!(refusal.code, ErrorCode::Media);
        assert!(refusal.message.contains("Output"));
        let saved = render_sequence(&f.deps(), &cuts, framing(), &|| false)
            .unwrap()
            .unwrap();
        let (info, layout) = inspect(&f.bins, Path::new(&saved.path)).unwrap();
        let video = info.video.unwrap();
        assert_eq!((video.width, video.height), (1080, 1080));
        assert_eq!(video.codec, "h264");
        assert_eq!(saved.codec, "h264");
        assert_eq!(layout.audio_count(), 1);
        assert_eq!(saved.started_at_ms, 400);
        assert!(saved.duration_ms.abs_diff(1000) <= 35);
        assert_eq!(std::fs::read(first).unwrap(), original);
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 3);
        assert_eq!(f.store.list_clips().unwrap().len(), 3);
    }

    #[test]
    fn invalid_or_cancelled_renders_leave_no_output_or_index_row() {
        let f = Fixture::new();
        let (id, _) = f.add_real_clip("a.mp4", 2);
        let input = cut(&f, id, 100, 800);
        let framing = || Framing {
            aspect: montage::Aspect::Landscape,
            fill: vec![false],
        };
        let cancelled = render_sequence(&f.deps(), &[input], framing(), &|| true).unwrap();
        assert!(cancelled.is_none());
        // Cancel after a real cut is complete, before the join opens its output.
        // The stage must remove the cut and both generated manifests.
        let before_join = || {
            std::fs::read_dir(&f.paths.clips_dir)
                .unwrap()
                .any(|entry| entry.unwrap().path().join("chapters.txt").is_file())
        };
        let cancelled = render_sequence(&f.deps(), &[input], framing(), &before_join).unwrap();
        assert!(cancelled.is_none());
        let stale = Cut {
            created_at_ms: input.created_at_ms + 1,
            ..input
        };
        for timeline in [vec![input, input], vec![stale]] {
            let error = render_sequence(&f.deps(), &timeline, framing(), &|| false).unwrap_err();
            assert_eq!(error.code, ErrorCode::InvalidInput);
        }
        let untrusted = r#"{"aspect":"square","fill":[false],"path":"other.mp4"}"#;
        assert!(serde_json::from_str::<Framing>(untrusted).is_err());
        assert_eq!(std::fs::read_dir(&f.paths.clips_dir).unwrap().count(), 1);
        assert_eq!(f.store.list_clips().unwrap().len(), 1);
    }

    fn make_audio(f: &Fixture, name: &str, audio: AudioLayout) -> i64 {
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
        ]);
        for i in 1..=audio.titles().len() {
            cmd.args(["-f", "lavfi", "-i"])
                .arg(format!("sine=f={}:r=48000:d=2", 440 * i));
        }
        cmd.args(["-map", "0:v"]);
        for (index, label) in audio.titles().iter().enumerate() {
            cmd.arg("-map")
                .arg(format!("{}:a", index + 1))
                .arg(format!("-metadata:s:a:{index}"))
                .arg(format!("title={label}"));
        }
        cmd.args(["-c:v", "mpeg4", "-g", "10", "-c:a", "aac", "-ac", "2"])
            .arg(f.paths.clips_dir.join(name));
        let out = run_with_timeout(cmd, Duration::from_secs(15)).unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        id
    }

    fn stream(f: &Fixture, path: &Path, track: &str, args: &[&str]) -> Vec<u8> {
        let mut cmd = replayed_media::sidecar_command(&f.bins.ffmpeg);
        cmd.args(["-v", "error"]);
        // Compare copied packets with the same seek as trim_lossless. Decode PCM
        // from the beginning instead. FFmpeg 9.0.2 skips 1024 samples on -ss 0.
        if args.starts_with(&["-c", "copy"]) {
            cmd.args(["-ss", "0"]);
        }
        cmd.arg("-i")
            .arg(path)
            .args(["-map", track])
            .args(args)
            .arg("-");
        let out = run_with_timeout(cmd, Duration::from_secs(15)).unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    fn pcm(f: &Fixture, path: &Path, i: usize) -> Vec<f32> {
        stream(
            f,
            path,
            &format!("0:a:{i}"),
            &["-ac", "1", "-ar", "48000", "-f", "f32le"],
        )
        .chunks_exact(4)
        .map(|s| f32::from_le_bytes(s.try_into().unwrap()))
        .collect()
    }

    #[test]
    fn a_muted_source_never_spills_preroll_or_decoder_overlap_into_a_neighbor() {
        let f = Fixture::new();
        let make = |name: &str, signal: &str, gain_bps| {
            let id = f.add_row(name, 0, 3000, 1);
            let mut cmd = replayed_media::sidecar_command(&f.bins.ffmpeg);
            cmd.args([
                "-v",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "testsrc2=s=64x48:r=30:d=3",
            ])
            .args(["-f", "lavfi", "-i", signal])
            .args([
                "-c:v", "mpeg4", "-bf", "2", "-g", "30", "-c:a", "aac", "-ac", "2",
            ])
            .arg(f.paths.clips_dir.join(name));
            let out = run_with_timeout(cmd, Duration::from_secs(15)).unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            Cut {
                gain_bps,
                ..cut(&f, id, 1220, 1850)
            }
        };
        let quiet = make("quiet.mp4", "anullsrc=r=44100:cl=stereo:d=3", 10_000);
        let muted = make("tone.mp4", "sine=f=523:r=44100:d=3", 0);
        assert!(pcm(&f, &f.paths.clips_dir.join("tone.mp4"), 0)
            .iter()
            .any(|s| s.abs() > 0.05));
        for cuts in [[quiet, muted], [muted, quiet]] {
            let saved = assemble_sequence(&f.deps(), &cuts).unwrap();
            let samples = pcm(&f, Path::new(&saved.path), 0);
            assert!(samples.len() > 48000 && samples.iter().all(|s| *s == 0.0));
        }
    }

    #[test]
    fn a_full_timeline_applies_levels_across_repeated_pieces_without_drift() {
        let f = Fixture::new();
        let id = make_audio(&f, "game.mp4", AudioLayout::Game);
        let original = cut(&f, id, 0, 1600);
        let cuts: Vec<_> = (0..MAX_CUTS)
            .map(|i| {
                let start_ms = (i % 32) as u64 * 50;
                Cut {
                    start_ms,
                    end_ms: start_ms + 50,
                    gain_bps: [0, 5000, 10_000, 0][i / 16],
                    ..original
                }
            })
            .collect();
        let saved = assemble_sequence(&f.deps(), &cuts).unwrap();
        assert!(saved.duration_ms.abs_diff(3200) < 70);
        let samples = pcm(&f, Path::new(&saved.path), 0);
        let peak = |ms: usize| {
            samples[ms * 48..(ms + 600) * 48]
                .iter()
                .map(|s| s.abs())
                .fold(0.0, f32::max)
        };
        assert_eq!(peak(100), 0.0);
        let full = peak(1700);
        assert!(full > 0.05);
        assert!((peak(900) / full - 0.5).abs() < 0.03);
        assert_eq!(peak(2500), 0.0);
    }

    #[test]
    fn adjacent_volume_changes_keep_video_timing_and_apply_to_every_audio_role() {
        let f = Fixture::new();
        let layout = AudioLayout::MixedGameMicApp;
        let id = make_audio(&f, "tones.mp4", layout);
        let original = f.paths.clips_dir.join("tones.mp4");
        let part = |start, end, gain_bps| Cut {
            gain_bps,
            ..cut(&f, id, start, end)
        };
        let unchanged = assemble_sequence(&f.deps(), &[part(0, 2000, 10_000)]).unwrap();
        // Off-keyframe splits inside AAC packets, with 55% cut × 65% project at the end.
        let adjusted = assemble_sequence(
            &f.deps(),
            &[
                part(0, 605, 10_000),
                part(605, 1215, 0),
                part(1215, 2000, 3575),
            ],
        )
        .unwrap();
        let muted = assemble_sequence(&f.deps(), &[part(0, 2000, 0)]).unwrap();
        let digest = |path, track| stream(&f, path, track, &["-c", "copy", "-f", "md5"]);
        assert_eq!(
            digest(&original, "0:a"),
            digest(Path::new(&unchanged.path), "0:a")
        );
        for clip in [&unchanged, &adjusted, &muted] {
            let path = Path::new(&clip.path);
            assert_eq!(digest(&original, "0:v"), digest(path, "0:v"));
            let tracks = stream_layout(&f.bins, path).unwrap();
            assert_eq!(tracks.audio_layout().unwrap(), layout);
            assert_eq!(tracks.audio_count(), 4);
            assert!(clip.duration_ms.abs_diff(2000) < 70, "{}", clip.duration_ms);
        }
        let path = Path::new(&adjusted.path);
        let mut cmd = replayed_media::sidecar_command(&f.bins.ffprobe);
        cmd.args(["-v", "error", "-show_chapters", "-of", "json"])
            .arg(path);
        let out = run_with_timeout(cmd, Duration::from_secs(10)).unwrap();
        let data: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let chapters = data["chapters"].as_array().unwrap();
        let video_start = MediaInfo::probe(&f.bins, path)
            .unwrap()
            .video
            .unwrap()
            .start_ms
            .unwrap_or_default();
        assert_eq!(chapters.len(), 3);
        for (chapter, ms) in chapters
            .iter()
            .zip([0, 605 + video_start, 1215 + video_start])
        {
            let seconds = chapter["start_time"]
                .as_str()
                .unwrap()
                .parse::<f64>()
                .unwrap();
            assert_eq!((seconds * 1000.).round() as i64, ms);
        }
        for i in 0..4 {
            let silent = pcm(&f, Path::new(&muted.path), i);
            assert!(
                silent.len() >= 96_000,
                "track {i}: only {} samples",
                silent.len()
            );
            assert!(
                silent.iter().all(|s| *s == 0.0),
                "track {i}: first nonzero sample {:?}",
                silent.iter().enumerate().find(|(_, s)| **s != 0.0)
            );
            let samples = pcm(&f, path, i);
            // Check the tone for this specific role, so swapping isolated tracks also fails.
            let amplitude = |at_ms: usize| {
                let mut signal = (0.0f64, 0.0f64);
                for (n, &s) in samples[at_ms * 48..(at_ms + 200) * 48].iter().enumerate() {
                    let phase = std::f64::consts::TAU * (440 * (i + 1)) as f64 * n as f64 / 48_000.;
                    signal.0 += f64::from(s) * phase.sin();
                    signal.1 += f64::from(s) * phase.cos();
                }
                signal.0.hypot(signal.1) / 4800.
            };
            let full = amplitude(200);
            assert!(full > 0.05, "track {i}: {full}");
            assert!(samples[700 * 48..1190 * 48].iter().all(|s| *s == 0.0));
            let ratio = amplitude(1500) / full;
            assert!((ratio - 0.3575).abs() < 0.02, "track {i}: {ratio}");
        }
    }

    #[test]
    fn one_cut_keeps_the_mix_and_isolated_audio_and_incompatible_sources_cannot_be_joined() {
        let f = Fixture::new();
        let a = make_audio(&f, "app.mp4", AudioLayout::MixedGameApp);
        let b = make_audio(&f, "mic.mp4", AudioLayout::MixedGameMic);
        let input = cut(&f, a, 300, 1200);
        for gain_bps in [10_000, 0] {
            let err = assemble_sequence(
                &f.deps(),
                &[
                    Cut { gain_bps, ..input },
                    Cut {
                        gain_bps,
                        ..cut(&f, b, 0, 500)
                    },
                ],
            )
            .unwrap_err();
            assert_eq!(err.code, ErrorCode::Media);
            assert!(err.message.contains("stream layout"));
        }
        assert_eq!(f.store.list_clips().unwrap().len(), 2);
        let saved = assemble_sequence(&f.deps(), &[input]).unwrap();
        let layout = stream_layout(&f.bins, Path::new(&saved.path)).unwrap();
        assert_eq!(layout.audio_layout().unwrap(), AudioLayout::MixedGameApp);
        assert_eq!(f.store.list_clips().unwrap().len(), 3);
    }
}
