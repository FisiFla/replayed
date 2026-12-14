//! Sample and search finished session footage. Only the trusted file from
//! `review_source` is read. The picker gets one size-limited JPEG via IPC. All
//! matching happens on small crops and never involves audio or a writable file.

use super::*;
use anyhow::{bail, Context, Result as MediaResult};
use replayed_events::visual::{Detector, SAMPLE_MS};
use replayed_media::binaries::{run_with_timeout, stderr_reader};
use replayed_media::{ffmpeg_reason, sidecar_command, wait_with_deadline};
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

const EDGE: usize = 64;
const TILE: usize = EDGE * EDGE;
const MAX_HITS: usize = 1_024;
const MAX_DURATION_MS: u64 = 24 * 60 * 60 * 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualRegion {
    /// Basis points on the video itself, excluding any player letterboxing.
    pub x: u16,
    pub y: u16,
    pub width: u16,
    pub height: u16,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VisualTemplate {
    pub region: VisualRegion,
    pub width: u8,
    pub height: u8,
    pub pixels: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualHit {
    pub template_index: usize,
    pub offset_ms: u64,
    pub confidence: u8,
}

fn invalid(message: &str) -> CommandError {
    CommandError::new(ErrorCode::InvalidInput, message)
}

/// Fit inside an unchanging tile, without stretching to fill it. The grid
/// ratio comes from the unrounded region so 1080p and 2160p profiles agree.
#[derive(Debug)]
struct Crop {
    filter: String,
    width: u8,
    height: u8,
}

impl VisualRegion {
    fn crop(self, (w, h): (u32, u32)) -> Result<Crop, CommandError> {
        let axis = |size: u32, start: u16, length: u16| {
            let end = u32::from(start) + u32::from(length);
            if !(1..=16_384).contains(&size) || length < 100 || end > 10_000 {
                return Err(invalid(
                    "Choose an area inside the video at least 1% wide and tall.",
                ));
            }
            let edge = |v| (v * size + 5_000) / 10_000;
            let origin = edge(u32::from(start));
            let pixels = edge(end) - origin;
            if pixels < 4 {
                return Err(invalid(
                    "Select an area at least four pixels wide and tall.",
                ));
            }
            Ok((origin, pixels, u64::from(length) * u64::from(size)))
        };
        let (x, cw, rw) = axis(w, self.x, self.width)?;
        let (y, ch, rh) = axis(h, self.y, self.height)?;
        let longest = rw.max(rh);
        let scale = |d: u64| ((d * EDGE as u64 + longest / 2) / longest) as u8;
        let (width, height) = (scale(rw), scale(rh));
        if width.min(height) < 4 {
            return Err(invalid("Choose a less narrow area around the indicator."));
        }
        Ok(Crop {
            filter: format!(
                "crop={cw}:{ch}:{x}:{y}:exact=1,scale={width}:{height}:flags=area,format=gray,setsar=1,pad={EDGE}:{EDGE}:0:0"
            ),
            width,
            height,
        })
    }
}

impl Crop {
    /// Exclude the common padding from both the reference and the score.
    fn pixels<'a>(&self, tile: &'a [u8]) -> impl Iterator<Item = u8> + 'a {
        let width = usize::from(self.width);
        tile.as_chunks::<EDGE>()
            .0
            .iter()
            .take(self.height.into())
            .flat_map(move |line| &line[..width])
            .copied()
    }
}

fn decoder(bins: &FfmpegBinaries, source: &CutSource, at: Option<u64>) -> Command {
    let mut cmd = sidecar_command(&bins.ffmpeg);
    cmd.args(["-v", "error", "-nostdin", "-xerror"]).args([
        "-filter_threads",
        "1",
        "-filter_complex_threads",
        "1",
    ]);
    if let Some(ms) = at {
        cmd.arg("-ss")
            .arg(format!("{}.{:03}", ms / 1_000, ms % 1_000));
    }
    cmd.args([
        "-protocol_whitelist",
        "file",
        "-format_whitelist",
        "mov,matroska",
    ])
    .args(["-max_pixels", "67108864", "-threads:v", "4", "-i"])
    .arg(&source.src)
    .args(["-an", "-sn", "-dn", "-threads:v", "1"]);
    cmd
}

fn tiles(bins: &FfmpegBinaries, source: &CutSource, crops: &[Crop], at: Option<u64>) -> Command {
    let mut cmd = decoder(bins, source, at);
    let mut graph = "[0:v:0]".to_owned();
    let frames = if at.is_some() {
        1
    } else {
        graph.push_str(&format!("fps=fps={}:start_time=0,", 1_000 / SAMPLE_MS));
        source.duration_ms.div_ceil(SAMPLE_MS) + 1
    };
    // Sample once before splitting. Vertical stacking lets one bounded pipe
    // deliver all regions in order without ever exporting the surrounding frame.
    if crops.len() == 1 {
        graph.push_str(&crops[0].filter);
    } else {
        graph.push_str(&format!("split={}", crops.len()));
        for i in 0..crops.len() {
            graph.push_str(&format!("[in{i}]"));
        }
        for (i, c) in crops.iter().enumerate() {
            graph.push_str(&format!(";[in{i}]{}[out{i}]", c.filter));
        }
        graph.push(';');
        for i in 0..crops.len() {
            graph.push_str(&format!("[out{i}]"));
        }
        graph.push_str(&format!("vstack=inputs={}", crops.len()));
    }
    graph.push_str("[tiles]");
    cmd.arg("-filter_complex")
        .arg(graph)
        .args(["-map", "[tiles]", "-frames:v"])
        .arg(frames.to_string())
        .args(["-fps_mode", "passthrough", "-c:v", "rawvideo"])
        .args(["-pix_fmt", "gray", "-f", "rawvideo", "pipe:1"]);
    cmd
}

fn still_source(
    deps: &Deps<'_>,
    session_id: i64,
    started_at_ms: i64,
    at_ms: u64,
) -> Result<CutSource, CommandError> {
    let source = review_source(deps, session_id, started_at_ms)?;
    if at_ms >= source.duration_ms {
        return Err(CommandError::new(
            ErrorCode::OutOfRange,
            "Choose a frame inside the session.",
        ));
    }
    Ok(source)
}

fn read_still(cmd: Command) -> Result<Vec<u8>, CommandError> {
    let out = run_with_timeout(cmd, Duration::from_secs(30))
        .map_err(|e| CommandError::media("reading the frame", e))?;
    if !out.status.success() {
        return Err(CommandError::new(
            ErrorCode::Media,
            ffmpeg_reason(&String::from_utf8_lossy(&out.stderr)),
        ));
    }
    if out.stdout.is_empty() {
        return Err(invalid(
            "No complete video frame here. Try a slightly earlier time.",
        ));
    }
    Ok(out.stdout)
}

/// Return an uncached frame with the same seek as the indicator sampler.
/// The UI maps a selection against this image, with no letterbox padding.
pub fn preview_frame(
    deps: &Deps<'_>,
    session_id: i64,
    started_at_ms: i64,
    at_ms: u64,
) -> Result<Vec<u8>, CommandError> {
    let source = still_source(deps, session_id, started_at_ms, at_ms)?;
    let mut cmd = decoder(deps.binaries()?, &source, Some(at_ms));
    cmd.args(["-map", "0:v:0", "-frames:v", "1", "-vf"])
        .arg("scale=w='min(960,iw)':h='min(540,ih)':force_original_aspect_ratio=decrease:flags=area,setsar=1")
        .args(["-c:v", "mjpeg", "-q:v", "3", "-pix_fmt", "yuvj444p"])
        .args(["-f", "image2pipe", "pipe:1"]);
    let bytes = read_still(cmd)?;
    if bytes.len() > 2 * 1024 * 1024
        || !bytes.starts_with(&[0xff, 0xd8])
        || !bytes.ends_with(&[0xff, 0xd9])
    {
        return Err(CommandError::new(
            ErrorCode::Media,
            "Could not read a complete JPEG preview.",
        ));
    }
    Ok(bytes)
}

pub fn sample_visual(
    deps: &Deps<'_>,
    session_id: i64,
    started_at_ms: i64,
    sample_ms: u64,
    region: VisualRegion,
) -> Result<VisualTemplate, CommandError> {
    let source = still_source(deps, session_id, started_at_ms, sample_ms)?;
    let crop = region.crop(source.frame_size)?;
    let tile = read_still(tiles(
        deps.binaries()?,
        &source,
        std::slice::from_ref(&crop),
        Some(sample_ms),
    ))?;
    if tile.len() != TILE {
        return Err(CommandError::new(
            ErrorCode::Media,
            "Incomplete indicator frame.",
        ));
    }
    let pixels: Vec<_> = crop.pixels(&tile).collect();
    Detector::new(pixels.clone(), 85, 2_000).map_err(invalid)?;
    Ok(VisualTemplate {
        region,
        width: crop.width,
        height: crop.height,
        pixels,
    })
}

/// The blocking read lives off the supervisor thread. Memory stays bounded
/// regardless of session duration and no incomplete scan yields candidates.
fn match_frames(
    input: impl Read,
    mut targets: Vec<(Crop, Detector)>,
    duration_ms: u64,
    video_duration_ms: Option<u64>,
    progress: &AtomicU8,
) -> MediaResult<Vec<VisualHit>> {
    let mut input = BufReader::with_capacity(TILE * targets.len(), input);
    let mut tile = [0; TILE];
    let mut pixels = Vec::with_capacity(TILE);
    let mut hits = Vec::new();
    let mut at = 0;
    while !input.fill_buf()?.is_empty() {
        if at >= duration_ms {
            bail!("The session's video runs longer than its reported duration.");
        }
        for (template_index, (crop, detector)) in targets.iter_mut().enumerate() {
            input
                .read_exact(&mut tile)
                .context("incomplete indicator frame")?;
            pixels.clear();
            pixels.extend(crop.pixels(&tile));
            if let Some(hit) = detector.observe(at, &pixels) {
                if hits.len() == MAX_HITS {
                    bail!("More than 1,024 matches. Choose a tighter area, higher similarity or longer cooldown.");
                }
                hits.push(VisualHit {
                    template_index,
                    offset_ms: hit.offset_ms,
                    confidence: hit.confidence,
                });
            }
        }
        at += SAMPLE_MS;
        progress.store((at * 100 / duration_ms).min(99) as u8, Ordering::Relaxed);
    }
    if at == 0 {
        bail!("The session has no decodable video samples.");
    }
    // Audio can legitimately outlast video. Only a declared video duration
    // supplies a lower bound. fps rounds to the nearest sample, and ffprobe's
    // duration is rounded to the nearest millisecond.
    if video_duration_ms.is_some_and(|ms| at + SAMPLE_MS / 2 + 1 < ms.min(duration_ms)) {
        bail!("The decoder stopped before the end of the video. No matches were saved.");
    }
    Ok(hits)
}

/// The supervisor can cancel a stalled decoder even when no frames arrive.
fn run_scan(
    mut cmd: Command,
    targets: Vec<(Crop, Detector)>,
    duration_ms: u64,
    video_duration_ms: Option<u64>,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(u8),
) -> MediaResult<Vec<VisualHit>> {
    // The IPC callback can signal a closed window or a recording starting
    // during the scan, including on the very first or last progress message.
    let mut report = |percent| -> MediaResult<()> {
        if !cancel.load(Ordering::Acquire) {
            on_progress(percent);
        }
        if cancel.load(Ordering::Acquire) {
            bail!("Scan cancelled.");
        }
        Ok(())
    };
    report(0)?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let result = (|| {
        let stderr = stderr_reader(child.stderr.take().context("missing decoder diagnostics")?);
        let input = child.stdout.take().context("missing decoder output")?;
        let progress = Arc::new(AtomicU8::new(0));
        let counter = progress.clone();
        let reader = std::thread::Builder::new()
            .name("replayed-visual".into())
            .spawn(move || {
                match_frames(input, targets, duration_ms, video_duration_ms, &counter)
            })?;
        // Allow four times the recording duration, with a minute for short
        // sessions and an eight-hour upper bound even on a stalled decoder.
        let deadline =
            Instant::now() + Duration::from_millis((duration_ms * 4).clamp(60_000, 28_800_000));
        let mut last = 0;
        while !reader.is_finished() {
            if cancel.load(Ordering::Acquire) {
                bail!("Scan cancelled.");
            }
            if Instant::now() >= deadline {
                bail!("The session took too long to scan.");
            }
            let current = progress.load(Ordering::Relaxed);
            if current > last {
                last = current;
                report(current)?;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let hits = reader
            .join()
            .map_err(|_| anyhow::anyhow!("The indicator reader stopped."))?;
        if cancel.load(Ordering::Acquire) {
            bail!("Scan cancelled.");
        }
        wait_with_deadline(&mut child, Duration::from_secs(2))?;
        if !child.wait()?.success() && hits.is_ok() {
            let reason = stderr
                .recv_timeout(Duration::from_millis(500))
                .unwrap_or_default();
            bail!("{}", ffmpeg_reason(&String::from_utf8_lossy(&reason)));
        }
        hits
    })();
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    } else {
        report(100)?;
    }
    result
}

pub fn scan_visual(
    deps: &Deps<'_>,
    session_id: i64,
    started_at_ms: i64,
    templates: Vec<VisualTemplate>,
    (threshold, cooldown_ms): (u8, u64),
    cancel: &AtomicBool,
    on_progress: impl FnMut(u8),
) -> Result<Vec<VisualHit>, CommandError> {
    if !(1..=8).contains(&templates.len()) {
        return Err(invalid("Select one to eight indicators."));
    }
    if cancel.load(Ordering::Acquire) {
        return Err(invalid("Scan cancelled."));
    }
    let source = review_source(deps, session_id, started_at_ms)?;
    if !(1..=MAX_DURATION_MS).contains(&source.duration_ms) {
        return Err(invalid(
            "Choose a recording up to 24 hours long with a known duration.",
        ));
    }
    let changed = || invalid("The recording changed during the scan. No results were saved.");
    let stamp = replayed_store::archive::LocalFileStamp::capture(
        source._review_file.as_ref().ok_or_else(changed)?,
    )
    .map_err(|_| changed())?;
    let mut crops = Vec::new();
    let mut detectors = Vec::new();
    for template in templates {
        let crop = template.region.crop(source.frame_size)?;
        if template.width != crop.width
            || template.height != crop.height
            || template.pixels.len() != usize::from(crop.width) * usize::from(crop.height)
        {
            return Err(invalid(
                "Indicator dimensions do not match this video. Sample it again.",
            ));
        }
        crops.push(crop);
        detectors.push(Detector::new(template.pixels, threshold, cooldown_ms).map_err(invalid)?);
    }
    let cmd = tiles(deps.binaries()?, &source, &crops, None);
    let targets = crops.into_iter().zip(detectors).collect();
    let hits = run_scan(
        cmd,
        targets,
        source.duration_ms,
        source.video_duration_ms,
        cancel,
        on_progress,
    )
    .map_err(|e| CommandError::media("scanning the session", e))?;
    // A long scan may outlive its index row. Only a change to the favourite
    // flag is independent of the reviewed recording and its timeline.
    let mut current = load_session(deps, session_id)?;
    current.favourite = source.session.favourite;
    if current != source.session || stamp.open(&source.src).is_err() {
        return Err(changed());
    }
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::sessions::tests::review_fixture;
    use crate::commands::test_support::{write_test_video_sized, Fixture, WALL_START_MS};
    use replayed_media::binaries::run_with_stdin;

    const LEFT: VisualRegion = VisualRegion {
        x: 1000,
        y: 1000,
        width: 2500,
        height: 3000,
    };
    const RIGHT: VisualRegion = VisualRegion {
        x: 6000,
        y: 5500,
        width: 3000,
        height: 3500,
    };

    #[test]
    fn regions_preserve_aspect_and_check_the_actual_video_bounds() {
        let small = LEFT.crop((1920, 1080)).unwrap();
        let large = LEFT.crop((3840, 2160)).unwrap();
        assert_eq!((small.width, small.height), (64, 43));
        assert_eq!((small.width, small.height), (large.width, large.height));
        let edge = VisualRegion {
            x: 7500,
            y: 7000,
            ..LEFT
        };
        assert!(edge
            .crop((321, 181))
            .unwrap()
            .filter
            .starts_with("crop=80:54:241:127:exact=1,"));
        for bad in [
            VisualRegion {
                x: u16::MAX,
                ..LEFT
            },
            VisualRegion { width: 0, ..LEFT },
            VisualRegion { y: 7001, ..LEFT },
            VisualRegion {
                height: 100,
                ..LEFT
            },
        ] {
            assert!(bad.crop((1920, 1080)).is_err());
        }
        assert!(LEFT.crop((10, 10)).is_err());
    }

    #[test]
    fn preview_is_a_bounded_jpeg_without_stretching_padding_or_writing_files() {
        for (w, h, expected) in [
            (320, 180, (320, 180)),
            (640, 800, (432, 540)),
            (1280, 480, (960, 360)),
        ] {
            let f = Fixture::new();
            let (id, _) = review_fixture(&f, 1, 0, |path| {
                write_test_video_sized(&f.bins, path, 1, w, h)
            });
            let bytes = preview_frame(&f.deps(), id, WALL_START_MS, 500).unwrap();
            let mut probe = sidecar_command(&f.bins.ffprobe);
            probe.args([
                "-v",
                "error",
                "-protocol_whitelist",
                "pipe",
                "-show_streams",
                "-of",
                "json",
                "pipe:0",
            ]);
            let data = run_with_stdin(probe, bytes, Duration::from_secs(10)).unwrap();
            assert!(
                data.status.success(),
                "{}",
                String::from_utf8_lossy(&data.stderr)
            );
            let streams: serde_json::Value = serde_json::from_slice(&data.stdout).unwrap();
            let frame = &streams["streams"][0];
            assert_eq!(frame["codec_name"], "mjpeg");
            assert_eq!(frame["width"], expected.0);
            assert_eq!(frame["height"], expected.1);
            assert_eq!(
                preview_frame(&f.deps(), id, WALL_START_MS, 1_000)
                    .unwrap_err()
                    .code,
                ErrorCode::OutOfRange
            );
            assert!(!f.paths.thumbnails_dir.exists());
            assert_eq!(std::fs::read_dir(f.paths.sessions_dir).unwrap().count(), 2);
        }
    }

    #[test]
    fn two_regions_on_one_timeline_ignore_background_motion_and_static_ui() {
        let f = Fixture::new();
        let (id, path) = review_fixture(&f, 8, 1_000, |path| {
            // A plus at 1s and 4s, a tall bar at 2s and 4s, a persistent
            // corner label, a dissimilar bar at 6s, and changing background.
            let mut cmd = sidecar_command(&f.bins.ffmpeg);
            cmd.args(["-v", "error", "-y", "-f", "lavfi", "-i", concat!(
                "color=c=0x343434:size=320x180:rate=20:duration=8,noise=alls=24:allf=t+u,",
                "drawbox=x=35:y=40:w=74:h=10:c=white:t=fill:enable='between(t,1,1.95)+between(t,4,4.95)',",
                "drawbox=x=67:y=20:w=10:h=50:c=white:t=fill:enable='between(t,1,1.95)+between(t,4,4.95)',",
                "drawbox=x=234:y=107:w=14:h=46:c=white:t=fill:enable='between(t,2,2.95)+between(t,4,5.45)',",
                "drawbox=x=10:y=155:w=16:h=12:c=white:t=fill,",
                "drawbox=x=37:y=23:w=70:h=9:c=white:t=fill:enable='between(t,6,6.95)'"
            ), "-c:v", "mpeg4", "-q:v", "4", "-g", "20"]).arg(path);
            let encoded = run_with_timeout(cmd, Duration::from_secs(30)).unwrap();
            assert!(
                encoded.status.success(),
                "{}",
                String::from_utf8_lossy(&encoded.stderr)
            );
        });
        let before = std::fs::read(&path).unwrap();
        let permanent = VisualRegion {
            x: 0,
            y: 8000,
            width: 2000,
            height: 2000,
        };
        let a = sample_visual(&f.deps(), id, WALL_START_MS, 1_275, LEFT).unwrap();
        let b = sample_visual(&f.deps(), id, WALL_START_MS, 2_500, RIGHT).unwrap();
        let c = sample_visual(&f.deps(), id, WALL_START_MS, 2_500, permanent).unwrap();
        assert_eq!(a.pixels.len(), 64 * 43);
        assert_eq!((b.width, b.height), (64, 42));
        let mut progress = Vec::new();
        let hits = scan_visual(
            &f.deps(),
            id,
            WALL_START_MS,
            vec![a.clone(), b, c],
            (85, 2_000),
            &AtomicBool::new(false),
            |p| progress.push(p),
        )
        .unwrap();
        assert_eq!(progress.first(), Some(&0));
        assert_eq!(progress.last(), Some(&100));
        assert!(progress.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(
            hits.iter()
                .map(|h| (h.template_index, h.offset_ms))
                .collect::<Vec<_>>(),
            [(0, 1_000), (1, 2_000), (0, 4_000), (1, 4_000)]
        );
        assert!(hits.iter().all(|h| (85..=100).contains(&h.confidence)));
        let single = scan_visual(
            &f.deps(),
            id,
            WALL_START_MS,
            vec![a],
            (85, 2_000),
            &AtomicBool::new(false),
            |_| {},
        )
        .unwrap();
        assert_eq!(single, [hits[0], hits[2]]);
        assert_eq!(before, std::fs::read(path).unwrap());
        assert!(session_events(&f.deps(), id).unwrap().is_empty());
    }

    #[test]
    fn frames_and_scans_reject_reused_rows_and_replaced_files_before_decoding() {
        let f = Fixture::new();
        let (id, path) = f.add_finished_session(1, 0);
        let template = sample_visual(&f.deps(), id, WALL_START_MS, 0, LEFT).unwrap();
        let refused = |start| {
            let deps = f.deps();
            assert_eq!(
                preview_frame(&deps, id, start, 0).unwrap_err().code,
                ErrorCode::InvalidInput
            );
            assert_eq!(
                sample_visual(&deps, id, start, 0, LEFT).unwrap_err().code,
                ErrorCode::InvalidInput
            );
            let err = scan_visual(
                &deps,
                id,
                start,
                vec![template.clone()],
                (85, 2_000),
                &AtomicBool::new(false),
                |_| panic!("unexpected decoder"),
            )
            .unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
        };
        refused(WALL_START_MS + 1);
        std::fs::hard_link(&path, path.with_file_name("other.mp4")).unwrap();
        refused(WALL_START_MS);
    }

    #[test]
    fn a_completed_scan_cannot_publish_after_retention_removed_the_recording() {
        let f = Fixture::new();
        let (id, _) = f.add_finished_session(1, 0);
        let template = sample_visual(&f.deps(), id, WALL_START_MS, 0, LEFT).unwrap();
        let result = scan_visual(
            &f.deps(),
            id,
            WALL_START_MS,
            vec![template],
            (85, 2_000),
            &AtomicBool::new(false),
            |percent| {
                if percent == 100 {
                    f.store.delete_session_returning_paths(id).unwrap().unwrap();
                }
            },
        );
        assert_eq!(result.unwrap_err().code, ErrorCode::SessionNotFound);
    }

    #[test]
    #[cfg(unix)] // Windows denies a rename while the checked handle is open.
    fn a_completed_scan_rejects_a_replacement_with_the_same_path_and_size() {
        let f = Fixture::new();
        let (id, path) = f.add_finished_session(1, 0);
        let template = sample_visual(&f.deps(), id, WALL_START_MS, 0, LEFT).unwrap();
        let result = scan_visual(
            &f.deps(),
            id,
            WALL_START_MS,
            vec![template],
            (85, 2_000),
            &AtomicBool::new(false),
            |percent| {
                if percent == 100 {
                    let original = path.with_extension("prior");
                    std::fs::rename(&path, &original).unwrap();
                    std::fs::copy(&original, &path).unwrap();
                }
            },
        );
        assert_eq!(result.unwrap_err().code, ErrorCode::InvalidInput);
    }

    #[test]
    fn only_a_finished_recording_and_consistent_templates_can_be_scanned() {
        let f = Fixture::new();
        let (running, _) = f.add_running_session(replayed_store::SESSION_MODE_SESSION);
        assert_eq!(
            sample_visual(&f.deps(), running, WALL_START_MS, 0, LEFT)
                .unwrap_err()
                .code,
            ErrorCode::SessionStillRecording
        );
        let (id, _) = f.add_finished_session(2, 0);
        assert_eq!(
            sample_visual(&f.deps(), id, WALL_START_MS, 2_000, LEFT)
                .unwrap_err()
                .code,
            ErrorCode::OutOfRange
        );
        let template = sample_visual(&f.deps(), id, WALL_START_MS, 500, LEFT).unwrap();
        let mut wrong = template.clone();
        wrong.pixels.pop();
        for templates in [vec![], vec![template.clone(); 9], vec![wrong]] {
            let err = scan_visual(
                &f.deps(),
                id,
                WALL_START_MS,
                templates,
                (85, 2_000),
                &AtomicBool::new(false),
                |_| panic!("unexpected decoder"),
            )
            .unwrap_err();
            assert_eq!(err.code, ErrorCode::InvalidInput);
        }
        let err = scan_visual(
            &f.deps(),
            id,
            WALL_START_MS,
            vec![template],
            (85, 2_000),
            &AtomicBool::new(true),
            |_| panic!("unexpected decoder"),
        )
        .unwrap_err();
        assert!(err.message.contains("cancelled"));
    }

    fn target() -> (Crop, Detector) {
        let crop = LEFT.crop((320, 180)).unwrap();
        let mut icon = [0; TILE];
        icon[..TILE / 4].fill(200);
        let detector = Detector::new(crop.pixels(&icon).collect(), 85, 500).unwrap();
        (crop, detector)
    }

    #[test]
    fn malformed_or_oversized_results_never_yield_partial_hits() {
        let progress = AtomicU8::new(0);
        let short = [0_u8; TILE - 1];
        assert!(match_frames(&short[..], vec![target()], 1_000, None, &progress).is_err());
        let mut burst = vec![0_u8; 4 * TILE];
        for tile in burst[2 * TILE..].chunks_mut(TILE) {
            tile[..TILE / 4].fill(200);
        }
        // Even a cleanly closed pipe can be missing complete frames.
        assert!(match_frames(&burst[..], vec![target()], 4_000, Some(4_000), &progress).is_err());
        // The exact same video with a longer audio tail is complete.
        assert_eq!(
            match_frames(&burst[..], vec![target()], 4_000, Some(1_000), &progress)
                .unwrap()
                .len(),
            1
        );
        let input = burst.repeat(MAX_HITS + 1);
        let err =
            match_frames(&input[..], vec![target()], MAX_DURATION_MS, None, &progress).unwrap_err();
        assert!(err.to_string().contains("1,024"));
    }

    #[test]
    fn cancellation_interrupts_the_decoder_and_does_not_report_completion() {
        let f = Fixture::new();
        let mut cmd = sidecar_command(&f.bins.ffmpeg);
        cmd.args([
            "-v",
            "error",
            "-re",
            "-f",
            "lavfi",
            "-i",
            "color=size=64x64:rate=4:duration=10",
            "-threads:v",
            "1",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "gray",
            "pipe:1",
        ]);
        let cancel = AtomicBool::new(false);
        let error = run_scan(
            cmd,
            vec![target()],
            10_000,
            Some(10_000),
            &cancel,
            |progress| {
                assert_ne!(progress, 100);
                if progress > 0 {
                    cancel.store(true, Ordering::Release);
                }
            },
        )
        .unwrap_err();
        assert!(error.to_string().contains("cancelled"));
    }

    #[test]
    fn a_disconnected_progress_channel_at_either_boundary_discards_the_scan() {
        let f = Fixture::new();
        let (id, _) = f.add_finished_session(2, 0);
        let template = sample_visual(&f.deps(), id, WALL_START_MS, 500, LEFT).unwrap();
        for boundary in [0, 100] {
            let cancel = AtomicBool::new(false);
            let mut last = None;
            let outcome = scan_visual(
                &f.deps(),
                id,
                WALL_START_MS,
                vec![template.clone()],
                (85, 2_000),
                &cancel,
                |progress| {
                    last = Some(progress);
                    if progress == boundary {
                        cancel.store(true, Ordering::Release);
                    }
                },
            );
            assert_eq!(last, Some(boundary));
            assert!(outcome.unwrap_err().message.contains("cancelled"));
        }
    }
}
