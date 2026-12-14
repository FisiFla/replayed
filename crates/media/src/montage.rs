//! Explicit mixed-source rendering. One bounded decoder/encoder pass per cut,
//! then copy H.264 and encode the assembled stereo PCM only once.

use crate::binaries::{stderr_reader, wait_cancellable};
use crate::edit::{ffmetadata, Chapter};
use crate::export::export_budget;
use crate::{ffmpeg_reason, sidecar_command, FfmpegBinaries};
use anyhow::{ensure, Context, Result};
use serde::Deserialize;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const FPS: u64 = 30;
const MAX_MS: u64 = 30 * 60 * 1000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Aspect {
    Landscape,
    Portrait,
    Square,
}

impl Aspect {
    fn size(self) -> (u32, u32) {
        match self {
            Self::Landscape => (1920, 1080),
            Self::Portrait => (1080, 1920),
            Self::Square => (1080, 1080),
        }
    }

    fn filters(self, fill: bool, frames: u64, lead_ms: u64) -> String {
        let (w, h) = self.size();
        // Crop before scaling so an ultrawide input never needs an enormous
        // intermediate image to fill a portrait frame. Respect non-square pixels.
        let framing = if fill {
            format!("crop=w='min(iw,ih*{w}/{h}/sar)':h='min(ih,iw*{h}/{w}*sar)',scale={w}:{h}")
        } else {
            format!("scale={w}:{h}:force_original_aspect_ratio=decrease:force_divisible_by=2:reset_sar=1,\
                pad={w}:{h}:(ow-iw)/2:(oh-ih)/2:black")
        };
        format!("setpts=PTS-{lead_ms}/1000/TB,fps=30:start_time=0:round=up:eof_action=pass,\
            tpad=stop_mode=clone:stop={frames},trim=end_frame={frames},{framing},setsar=1,format=yuv420p")
    }
}

/// Resolved by the library, never deserialized from the webview.
#[derive(Clone, Debug)]
pub struct Part {
    pub path: PathBuf,
    pub start_ms: u64,
    pub end_ms: u64,
    pub gain_bps: u16,
    pub fill: bool,
    pub has_audio: bool,
    pub title: String,
}

fn local(path: &Path) -> bool {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if !matches!(path.components().next(), Some(Component::Prefix(p))
            if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
        {
            return false;
        }
    }
    path.is_absolute()
}

fn millis(frames: u64) -> u64 {
    (frames * 1000 + FPS / 2) / FPS
}

/// Round cumulative time instead of independently rounding every cut. A cut
/// shorter than a frame still gets one frame and its own distinct chapter.
fn timeline(parts: &[Part]) -> Result<Vec<u64>> {
    ensure!((1..=64).contains(&parts.len()), "Choose 1 to 64 cuts.");
    let mut ticks = 0u64;
    let mut boundaries = vec![0];
    for part in parts {
        ensure!(
            part.start_ms < part.end_ms
                && part.end_ms <= (i64::MAX as u64) / 1000
                && part.gain_bps <= 10_000
                && part.title.len() <= 512
                && !part.title.is_empty()
                && !part.title.chars().any(char::is_control),
            "Invalid cut range, volume or chapter."
        );
        ensure!(
            local(&part.path) && part.path.symlink_metadata()?.is_file(),
            "Choose a local clip."
        );
        ticks = ticks.saturating_add(((part.end_ms - part.start_ms) * FPS).max(1000));
        ensure!(
            ticks <= MAX_MS * FPS,
            "Keep the render within 30 minutes at 30 fps."
        );
        boundaries.push((ticks + 500) / 1000);
    }
    Ok(boundaries)
}

fn ffmpeg(bins: &FfmpegBinaries) -> Command {
    let mut cmd = sidecar_command(&bins.ffmpeg);
    cmd.stdout(Stdio::null())
        .args(["-v", "error", "-nostdin", "-n", "-xerror"])
        .args(["-abort_on", "empty_output+empty_output_stream"])
        .args(["-filter_threads", "2"]);
    cmd
}

fn run(cmd: &mut Command, deadline: Instant, cancelled: &dyn Fn() -> bool) -> Result<()> {
    ensure!(!cancelled(), "Render cancelled.");
    let timeout = deadline
        .checked_duration_since(Instant::now())
        .context("Render timed out")?;
    let mut child = cmd
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("Starting render tool")?;
    let errors = stderr_reader(child.stderr.take().context("Reading render diagnostics")?);
    let waited = wait_cancellable(&mut child, timeout, cancelled);
    ensure!(!cancelled(), "Render cancelled.");
    waited?;
    let status = child.wait()?;
    let text = errors
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    ensure!(
        status.success(),
        "{}",
        ffmpeg_reason(&String::from_utf8_lossy(&text))
    );
    Ok(())
}

fn piece(
    bins: &FfmpegBinaries,
    part: &Part,
    aspect: Aspect,
    frames: u64,
    audio: bool,
    x264: bool,
    dst: &Path,
) -> Command {
    let mut cmd = ffmpeg(bins);
    // A seek between frames discards the frame visible at the in-point. Decode
    // up to a second of context, then start the fps grid and PCM at the exact
    // chosen instant. This also covers a cut inside the last displayed frame.
    let lead_ms = part.start_ms.min(1000);
    let seek_ms = part.start_ms - lead_ms;
    let read_ms = part.end_ms - seek_ms;
    // Seeking to zero makes FFmpeg 9.0.2 skip the first AAC frame. Let
    // the demuxer consume the priming packet for cuts near the beginning.
    if seek_ms > 0 {
        cmd.arg("-ss").arg(format!("{seek_ms}ms"));
    }
    cmd.arg("-t")
        .arg(format!("{read_ms}ms"))
        .args([
            "-threads",
            "2",
            "-max_pixels",
            "35389440",
            "-max_streams",
            "8",
        ])
        .args(["-protocol_whitelist", "file", "-format_whitelist", "mov"])
        .args(["-enable_drefs", "0", "-use_absolute_path", "0"])
        .args(["-ignore_chapters", "1", "-f", "mov", "-i"])
        .arg(&part.path)
        .args(["-map", "0:v:0", "-vf"])
        .arg(aspect.filters(part.fill, frames, lead_ms));
    if audio {
        let samples = frames * (48_000 / FPS);
        if part.has_audio && part.gain_bps > 0 {
            // The first track is the library's playback mix. Never map a mic
            // or application stem alongside it or backfill from another track.
            cmd.args(["-map", "0:a:0", "-af"]).arg(format!(
                "aresample=48000:async=1:first_pts=0,aformat=sample_fmts=fltp:channel_layouts=stereo,\
                atrim=start_sample={}:end_sample={},volume={}/10000,apad=whole_len={samples},\
                atrim=end_sample={samples},asetpts=N/SR/TB",
                lead_ms*48,read_ms*48,part.gain_bps
            ));
        } else {
            cmd.arg("-filter_complex")
                .arg(format!(
                    "anullsrc=r=48000:cl=stereo,atrim=end_sample={samples}[silence]"
                ))
                .args(["-map", "[silence]"]);
        }
        cmd.args(["-c:a", "pcm_s16le", "-ar", "48000", "-ac", "2"]);
    } else {
        cmd.arg("-an");
    }
    if x264 {
        cmd.args(["-c:v", "libx264", "-preset", "medium", "-crf", "18"]);
    } else {
        cmd.args(["-c:v", "libopenh264", "-b:v", "20M"]);
    }
    cmd.args(["-threads", "2", "-bf", "0", "-g", "60"])
        .args(["-pix_fmt", "yuv420p", "-fps_mode", "passthrough"])
        .args([
            "-video_track_timescale",
            "90000",
            "-movie_timescale",
            "90000",
        ])
        .args(["-map_metadata", "-1", "-map_metadata:s", "-1"])
        .args(["-map_chapters", "-1", "-sn", "-dn", "-f", "mov"])
        .arg(dst);
    cmd
}

/// The caller supplies a fresh private staging directory and owns its cleanup.
/// Only the verified MP4 returned here should be published into the library.
pub fn render(
    bins: &FfmpegBinaries,
    parts: &[Part],
    aspect: Aspect,
    scratch: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<PathBuf> {
    render_tracked(bins, parts, aspect, scratch, cancelled, |_| Ok(()))
}

/// Register each generated file as soon as its writer closes. The desktop
/// uses those identities to clean up without recursively deleting a directory.
pub fn render_tracked(
    bins: &FfmpegBinaries,
    parts: &[Part],
    aspect: Aspect,
    scratch: &Path,
    cancelled: &dyn Fn() -> bool,
    mut created: impl FnMut(&Path) -> Result<()>,
) -> Result<PathBuf> {
    ensure!(!cancelled(), "Render cancelled.");
    ensure!(
        local(scratch)
            && scratch.symlink_metadata()?.is_dir()
            && scratch.read_dir()?.next().is_none(),
        "A render needs an empty private staging directory."
    );
    let boundaries = timeline(parts)?;
    let total = boundaries[parts.len()];
    let deadline = Instant::now() + export_budget(millis(total));
    let audio = parts.iter().any(|p| p.has_audio);
    // The pinned LGPL sidecars include OpenH264 instead of x264. Exercise the
    // encoder once per render, with the same cancellation as a real cut.
    let x264 = run(
        ffmpeg(bins)
            .args(["-f", "lavfi", "-i", "color=s=320x240:d=0.1"])
            .args(["-frames:v", "1", "-c:v", "libx264", "-f", "null", "-"]),
        Instant::now() + Duration::from_secs(10),
        cancelled,
    )
    .is_ok();
    let mut list = String::new();
    let mut chapters = Vec::with_capacity(parts.len());
    for (i, (part, window)) in parts.iter().zip(boundaries.windows(2)).enumerate() {
        let frames = window[1] - window[0];
        let path = scratch.join(format!("{i}.mov"));
        let mut cmd = piece(bins, part, aspect, frames, audio, x264, &path);
        run(
            &mut cmd,
            deadline.min(Instant::now() + export_budget(millis(frames))),
            cancelled,
        )
        .with_context(|| format!("Rendering cut {}", i + 1))?;
        created(&path)?;
        chapters.push(Chapter {
            start_ms: millis(window[0]),
            title: part.title.clone(),
        });
        // Only generated names enter the manifest. FFconcat times are in
        // microseconds. Round absolute positions to keep the 90 kHz clock exact.
        let micros = |frame| (frame * 1_000_000 + FPS / 2) / FPS;
        let us = micros(window[1]) - micros(window[0]);
        list.push_str(&format!(
            "file {i}.mov\nduration {}.{:06}\n",
            us / 1_000_000,
            us % 1_000_000
        ));
    }
    let manifest = scratch.join("cuts.txt");
    let metadata = scratch.join("chapters.txt");
    File::create_new(&manifest)?.write_all(list.as_bytes())?;
    created(&manifest)?;
    File::create_new(&metadata)?.write_all(ffmetadata(&chapters, millis(total)).as_bytes())?;
    created(&metadata)?;
    let output = scratch.join("render.mp4");
    let mut cmd = ffmpeg(bins);
    cmd.args(["-protocol_whitelist", "file", "-f", "concat"])
        .args(["-safe", "1", "-i"])
        .arg(manifest)
        .args(["-protocol_whitelist", "file", "-f", "ffmetadata", "-i"])
        .arg(metadata)
        .args(["-map_chapters", "1", "-map", "0:v:0", "-c:v", "copy"]);
    if audio {
        cmd.args(["-map", "0:a:0", "-c:a", "aac", "-ac", "2", "-ar", "48000"])
            .args(["-b:a", "192k", "-disposition:a:0", "default"]);
    } else {
        cmd.arg("-an");
    }
    cmd.args([
        "-video_track_timescale",
        "90000",
        "-movie_timescale",
        "90000",
    ])
    .args(["-movflags", "+faststart", "-f", "mp4"])
    .arg(&output);
    run(&mut cmd, deadline, cancelled).context("Joining the rendered cuts")?;
    created(&output)?;
    let mut probe = sidecar_command(&bins.ffprobe);
    let report = scratch.join("render.json");
    probe
        .stdout(File::create_new(&report)?)
        .args([
            "-v",
            "error",
            "-protocol_whitelist",
            "file",
            "-f",
            "mov",
            "-show_entries",
        ])
        .arg(
            "stream=codec_type,codec_name,width,height,avg_frame_rate,nb_frames,\
            duration,sample_rate,channels:chapter=start_time:chapter_tags=title",
        )
        .args(["-of", "json"])
        .arg(&output);
    let inspected = run(
        &mut probe,
        deadline.min(Instant::now() + Duration::from_secs(15)),
        cancelled,
    );
    drop(probe);
    created(&report)?;
    inspected?;
    verify(&fs::read(report)?, aspect, total, audio, &chapters)?;
    ensure!(!cancelled(), "Render cancelled.");
    Ok(output)
}

fn verify(
    report: &[u8],
    aspect: Aspect,
    frames: u64,
    audio: bool,
    chapters: &[Chapter],
) -> Result<()> {
    let data: serde_json::Value = serde_json::from_slice(report)?;
    let streams = data["streams"]
        .as_array()
        .context("Missing rendered streams")?;
    let (width, height) = aspect.size();
    let video = &data["streams"][0];
    ensure!(
        streams
            .iter()
            .filter(|s| s["codec_type"] == "video")
            .count()
            == 1
            && video["codec_name"] == "h264"
            && video["width"] == width
            && video["height"] == height
            && video["avg_frame_rate"] == "30/1"
            && video["nb_frames"]
                .as_str()
                .and_then(|n| n.parse::<u64>().ok())
                == Some(frames),
        "The rendered video has an unexpected size, frame rate or frame count."
    );
    let tracks: Vec<_> = streams
        .iter()
        .filter(|s| s["codec_type"] == "audio")
        .collect();
    ensure!(
        tracks.len() == usize::from(audio)
            && tracks.iter().all(|t| t["codec_name"] == "aac"
                && t["channels"] == 2
                && t["sample_rate"] == "48000"
                && t["duration"]
                    .as_str()
                    .and_then(|v| v.parse::<f64>().ok())
                    .is_some_and(|s| (s * 1000.0 - millis(frames) as f64).abs() <= 25.0)),
        "The rendered audio does not match the project."
    );
    let marks = data["chapters"]
        .as_array()
        .context("Missing render chapters")?;
    ensure!(
        marks.len() == chapters.len()
            && marks
                .iter()
                .zip(chapters)
                .all(|(m, c)| m["tags"]["title"] == c.title
                    && m["start_time"]
                        .as_str()
                        .and_then(|v| v.parse::<f64>().ok())
                        .is_some_and(|s| (s * 1000.0 - c.start_ms as f64).abs() <= 1.0)),
        "The rendered chapters do not match the cuts."
    );
    Ok(())
}
