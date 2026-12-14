//! Import only a local, already-open MP4 file into a fresh private staging directory.
//! Seekable stdin keeps the original path and all other file protocols out of the demuxer.

use crate::{
    binaries::{stderr_reader, wait_cancellable},
    sidecar_command, FfmpegBinaries,
};
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

pub const MAX_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const MAX_MS: u64 = 2 * 60 * 60 * 1000;
const TIME_LIMIT: Duration = Duration::from_secs(300);
const REPORT_LIMIT: u64 = 32 * 1024;

#[derive(Debug)]
pub struct ImportedVideo {
    pub duration_ms: u64,
    pub size_bytes: u64,
    /// The caller checks this file's identity across the final rename.
    pub verified: File,
}

/// MP4 indexes can grow slightly on remux. Cap growth even if packet references
/// in a malformed input direct the muxer to reuse the same data many times.
pub fn output_limit(input_bytes: u64) -> u64 {
    input_bytes.saturating_add(32 * 1024 * 1024).min(MAX_BYTES)
}

fn input(cmd: &mut Command) {
    mp4_input(cmd, "h264,aac,mov_text", "8847360");
}

fn mp4_input(cmd: &mut Command, codecs: &str, pixels: &str) {
    cmd.args([
        "-v",
        "error",
        "-max_alloc",
        "67108864",
        "-max_streams",
        "8",
        "-probesize",
        "8388608",
        "-analyzeduration",
        "5000000",
        "-threads",
        "2",
        "-max_pixels",
        pixels,
        "-protocol_whitelist",
        "fd",
        "-format_whitelist",
        "mov",
        "-codec_whitelist",
        codecs,
        "-enable_drefs",
        "0",
        "-use_absolute_path",
        "0",
        "-ignore_chapters",
        "1",
        "-f",
        "mov",
        "-i",
        "fd:",
    ]);
}

/// The child's stdin is a regular file. Only small, fixed-schema probe or
/// progress records come back. Never echo diagnostics from arbitrary media.
fn run(cmd: Command, file: &mut File, deadline: Instant, cancel: &AtomicBool) -> Result<Vec<u8>> {
    run_checked(cmd, file, deadline, || cancel.load(Ordering::Acquire))
}

fn run_checked(
    mut cmd: Command,
    file: &mut File,
    deadline: Instant,
    cancelled: impl Fn() -> bool,
) -> Result<Vec<u8>> {
    ensure!(!cancelled(), "Import cancelled.");
    let timeout = deadline
        .checked_duration_since(Instant::now())
        .context("Import timed out")?;
    file.rewind()?;
    let mut child = cmd
        .stdin(file.try_clone()?)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Starting the media reader")?;
    let stdout = child.stdout.take().context("Opening the media report")?;
    let errors = stderr_reader(child.stderr.take().context("Reading media diagnostics")?);
    let output = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        stdout
            .take(REPORT_LIMIT + 1)
            .read_to_end(&mut bytes)
            .map(|_| bytes)
    });
    wait_cancellable(&mut child, timeout, cancelled)?;
    let bytes = output
        .join()
        .map_err(|_| anyhow::anyhow!("Could not read the media report"))??;
    ensure!(
        child.wait()?.success()
            && errors
                .recv_timeout(Duration::from_secs(1))
                .is_ok_and(|s| s.is_empty())
            && bytes.len() as u64 <= REPORT_LIMIT,
        "Could not read the media. Check for damage or unsupported tracks."
    );
    Ok(bytes)
}

/// Check a copy against the existing library entry without accepting a path,
/// external references or a second media protocol. A missing duration denotes
/// a screenshot. Older sessions carry a duration of zero (unknown).
pub fn check_reconnected(
    bins: &FfmpegBinaries,
    file: &mut File,
    duration_ms: Option<u64>,
    cancelled: impl FnMut() -> bool,
) -> Result<()> {
    let deadline = Instant::now() + Duration::from_secs(15);
    let cancel = std::cell::RefCell::new(cancelled);
    let stop = || cancel.borrow_mut()();
    let Some(duration_ms) = duration_ms else {
        let mut end = [0; 12];
        file.seek(std::io::SeekFrom::End(-12))?;
        file.read_exact(&mut end)?;
        ensure!(
            end == *b"\0\0\0\0IEND\xaeB\x60\x82",
            "Expected a complete PNG screenshot."
        );
        let mut cmd = sidecar_command(&bins.ffmpeg);
        cmd.args([
            "-v",
            "error",
            "-nostdin",
            "-xerror",
            "-abort_on",
            "empty_output",
            "-max_alloc",
            "268435456",
            "-threads",
            "1",
            "-max_pixels",
            "67108864",
            "-protocol_whitelist",
            "fd",
            "-format_whitelist",
            "png_pipe",
            "-codec_whitelist",
            "png",
            "-f",
            "png_pipe",
            "-i",
            "fd:",
            "-frames:v",
            "1",
            "-f",
            "null",
            "-",
        ]);
        run_checked(cmd, file, deadline, stop)?;
        return Ok(());
    };

    let mut cmd = sidecar_command(&bins.ffprobe);
    cmd.args([
        "-of",
        "json",
        "-show_entries",
        "stream=codec_type,codec_name,width,height:stream_disposition=attached_pic:format=duration",
    ]);
    mp4_input(
        &mut cmd,
        "h264,hevc,av1,mpeg4,aac,mov_text,bin_data",
        "33554432",
    );
    let json: Value = serde_json::from_slice(&run_checked(cmd, file, deadline, stop)?)?;
    let streams = json["streams"].as_array().context("Missing MP4 tracks.")?;
    let mut videos = streams.iter().filter(|s| s["codec_type"] == "video");
    let video = videos.next().context("Missing MP4 video.")?;
    ensure!(
        videos.next().is_none()
            && matches!(
                video["codec_name"].as_str(),
                Some("h264" | "hevc" | "av1" | "mpeg4")
            )
            && video["disposition"]["attached_pic"] == 0
            && video["width"].as_u64().unwrap_or(0) > 0
            && video["height"].as_u64().unwrap_or(0) > 0,
        "Choose a supported recording with one video track."
    );
    let seconds: f64 = json["format"]["duration"]
        .as_str()
        .context("Missing video duration.")?
        .parse()?;
    let actual = (seconds * 1000.0).round() as u64;
    ensure!(
        seconds.is_finite()
            && actual > 0
            && (duration_ms == 0 || duration_ms.abs_diff(actual) <= 250),
        "The recording duration differs from the library."
    );
    Ok(())
}

#[derive(Debug)]
struct Tracks {
    duration_ms: u64,
    frames: u64,
    width: u64,
    height: u64,
    audio: Option<Audio>,
}

#[derive(Debug, PartialEq, Eq)]
struct Audio {
    channels: u64,
    hz: u64,
    packets: u64,
}

fn number(value: &Value) -> Option<u64> {
    value.as_str()?.parse().ok()
}

fn duration(stream: &Value) -> Result<u64> {
    let seconds = |field: &str| stream[field].as_str().and_then(|v| v.parse::<f64>().ok());
    let length = seconds("duration").context("Missing MP4 track duration")?;
    ensure!(
        (0.001..=(MAX_MS / 1000) as f64).contains(&length),
        "Choose a video up to two hours long."
    );
    ensure!(
        seconds("start_time").is_some_and(|t| t.abs() <= 0.25),
        "The MP4 timeline must start near zero."
    );
    Ok((length * 1000.0).round() as u64)
}

fn tracks(info: &Value, imported: bool) -> Result<Tracks> {
    let streams = info["streams"].as_array().context("Missing MP4 tracks")?;
    let videos: Vec<_> = streams
        .iter()
        .filter(|s| s["codec_type"] == "video")
        .collect();
    let audio: Vec<_> = streams
        .iter()
        .filter(|s| s["codec_type"] == "audio")
        .collect();
    ensure!(
        videos.len() == 1 && audio.len() <= 1,
        "Choose one video with at most one audio track."
    );
    ensure!(
        streams.iter().all(
            |s| matches!(s["codec_type"].as_str(), Some("audio" | "video"))
                || (!imported && s["codec_type"] == "subtitle" && s["codec_name"] == "mov_text")
        ),
        "This MP4 contains unsupported tracks."
    );

    let video = videos[0];
    ensure!(
        video["codec_name"] == "h264"
            && video["codec_tag_string"] == "avc1"
            && matches!(
                video["profile"].as_str(),
                Some("Constrained Baseline" | "Baseline" | "Main" | "High")
            )
            && matches!(video["level"].as_u64(), Some(9..=52))
            && video["pix_fmt"] == "yuv420p"
            && video["field_order"] == "progressive"
            && video["disposition"]["attached_pic"] == 0,
        "Choose a progressive 8-bit H.264 MP4."
    );
    let width = video["width"].as_u64().unwrap_or_default();
    let height = video["height"].as_u64().unwrap_or_default();
    ensure!(
        width.min(height) >= 16
            && width.min(height) <= 2160
            && width.max(height) <= 4096
            && width.is_multiple_of(2)
            && height.is_multiple_of(2),
        "Choose an even-sized video up to 4K."
    );
    ensure!(
        (video["sample_aspect_ratio"].is_null() || video["sample_aspect_ratio"] == "1:1")
            && video
                .get("side_data_list")
                .is_none_or(|list| list.as_array().is_some_and(Vec::is_empty)),
        "Use square pixels with no display rotation or other display transforms."
    );
    let duration_ms = duration(video)?;
    let format_ms = duration(&info["format"])?;
    let frames = number(&video["nb_frames"]).context("The MP4 needs an indexed video track")?;
    ensure!(
        duration_ms.abs_diff(format_ms) <= 250
            && frames >= 2
            && frames <= (duration_ms * 240).div_ceil(1000),
        "Choose a complete video up to 240 fps with matching track lengths."
    );
    let audio = if let Some(track) = audio.first() {
        let channels = track["channels"].as_u64().unwrap_or_default();
        let hz = number(&track["sample_rate"]).unwrap_or_default();
        let packets = number(&track["nb_frames"]).unwrap_or_default();
        ensure!(
            track["codec_name"] == "aac"
                && track["codec_tag_string"] == "mp4a"
                && track["profile"] == "LC"
                && matches!(channels, 1 | 2)
                && matches!(hz, 44100 | 48000)
                && packets > 0
                && duration(track)?.abs_diff(duration_ms) <= 250,
            "Choose mono or stereo AAC-LC audio at 44.1 or 48 kHz aligned with the video."
        );
        Some(Audio {
            channels,
            hz,
            packets,
        })
    } else {
        None
    };
    Ok(Tracks {
        duration_ms: format_ms,
        frames,
        width,
        height,
        audio,
    })
}

fn probe(
    bins: &FfmpegBinaries,
    file: &mut File,
    imported: bool,
    deadline: Instant,
    cancel: &AtomicBool,
) -> Result<Tracks> {
    let mut cmd = sidecar_command(&bins.ffprobe);
    cmd.args([
        "-of",
        "json",
        "-show_entries",
        concat!(
            "stream=codec_type,codec_name,codec_tag_string,width,height,pix_fmt,profile,level,",
            "sample_aspect_ratio,field_order,duration,start_time,nb_frames,channels,sample_rate:",
            "stream_disposition=attached_pic:stream_side_data=side_data_type,rotation:",
            "format=duration,start_time"
        ),
    ]);
    input(&mut cmd);
    let report = run(
        cmd,
        file,
        deadline.min(Instant::now() + Duration::from_secs(20)),
        cancel,
    )?;
    tracks(&serde_json::from_slice(&report)?, imported)
}

fn ffmpeg(bins: &FfmpegBinaries, decode: bool) -> Command {
    let mut cmd = sidecar_command(&bins.ffmpeg);
    cmd.args([
        "-nostdin",
        "-n",
        "-xerror",
        "-abort_on",
        "empty_output+empty_output_stream",
    ]);
    if decode {
        cmd.args([
            "-err_detect",
            "explode",
            "-nostats",
            "-stats_period",
            "999999",
            "-progress",
            "pipe:1",
        ]);
    }
    input(&mut cmd);
    cmd.args(["-map", "0:v:0", "-map", "0:a:0?"]);
    cmd
}

/// The destination must be a new path in a private local staging directory
/// owned by the caller. Reopen it through the same local-only, no-follow
/// checks as the source. The caller publishes it only after this returns Ok.
pub fn remux_mp4(
    bins: &FfmpegBinaries,
    source: &mut File,
    staged: &Path,
    open_local: impl FnOnce(&Path) -> Result<File>,
    cancel: &AtomicBool,
) -> Result<ImportedVideo> {
    let deadline = Instant::now() + TIME_LIMIT;
    ensure!(
        staged.is_absolute()
            && staged
                .symlink_metadata()
                .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound),
        "Import needs a new, empty staging location."
    );
    let original = source.metadata()?;
    ensure!(
        original.is_file() && (16..=MAX_BYTES).contains(&original.len()),
        "Choose one local MP4 up to 4 GiB."
    );
    source.rewind()?;
    let mut header = [0; 12];
    source.read_exact(&mut header)?;
    ensure!(
        &header[4..8] == b"ftyp"
            && matches!(
                &header[8..12],
                b"isom"
                    | b"mp41"
                    | b"mp42"
                    | b"avc1"
                    | b"iso2"
                    | b"iso3"
                    | b"iso4"
                    | b"iso5"
                    | b"iso6"
            ),
        "Choose an MP4 file with an MP4 file-type header."
    );
    let before = probe(bins, source, false, deadline, cancel)?;
    let limit = output_limit(original.len());
    let mut copy = ffmpeg(bins, false);
    copy.args([
        "-map_metadata",
        "-1",
        "-map_metadata:s",
        "-1",
        "-map_chapters",
        "-1",
        "-c",
        "copy",
        "-disposition:v:0",
        "default",
        "-disposition:a:0",
        "default",
        "-fflags",
        "+bitexact",
        "-movflags",
        "+faststart",
        "-fs",
    ])
    .arg(limit.to_string())
    .args(["-protocol_whitelist", "file", "-f", "mp4"])
    .arg(staged);
    run(copy, source, deadline, cancel).context("Copying the selected MP4")?;
    let after = source.metadata()?;
    ensure!(
        after.len() == original.len() && after.modified()? == original.modified()?,
        "The source changed during import. Choose a finished recording."
    );

    let mut output = open_local(staged)?;
    let copied = output.metadata()?;
    let size_bytes = copied.len();
    ensure!(
        (1..=limit).contains(&size_bytes),
        "The imported file exceeded the size limit."
    );
    let checked = probe(bins, &mut output, true, deadline, cancel)?;
    ensure!(
        checked.frames == before.frames
            && checked.width == before.width
            && checked.height == before.height
            && checked.audio == before.audio
            && checked.duration_ms.abs_diff(before.duration_ms) <= 100,
        "The copied video or audio did not match the source."
    );

    // A readable index alone does not establish that the referenced packets
    // are present and decodable. Check both tracks through the final frame.
    let mut decode = ffmpeg(bins, true);
    decode.args(["-f", "null", "-"]);
    let report = run(decode, &mut output, deadline, cancel)
        .context("Checking all video and audio frames")?;
    let report = std::str::from_utf8(&report)?;
    let verified = output.metadata()?;
    ensure!(
        verified.len() == size_bytes && verified.modified()? == copied.modified()?,
        "The imported file changed during verification."
    );
    let last = |key: &str| report.lines().rev().find_map(|line| line.strip_prefix(key));
    ensure!(
        last("progress=") == Some("end")
            && last("frame=").and_then(|v| v.trim().parse::<u64>().ok()) == Some(before.frames)
            && last("out_time_us=")
                .and_then(|v| v.parse::<u64>().ok())
                .is_some_and(|v| (v / 1000).abs_diff(checked.duration_ms) <= 250),
        "The imported file did not decode through the final frame."
    );
    Ok(ImportedVideo {
        duration_ms: checked.duration_ms,
        size_bytes,
        verified: output,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn report() -> Value {
        json!({
            "format": {"duration":"2.00", "start_time":"0.0"},
            "streams": [{
                "codec_type":"video", "codec_name":"h264", "codec_tag_string":"avc1",
                "profile":"High", "level":41, "field_order":"progressive", "pix_fmt":"yuv420p",
                "width":1920, "height":1080, "sample_aspect_ratio":"1:1",
                "duration":"2.00", "start_time":"0", "nb_frames":"120",
                "disposition":{"attached_pic":0}
            }, {
                "codec_type":"audio", "codec_name":"aac", "codec_tag_string":"mp4a",
                "profile":"LC", "channels":2, "sample_rate":"48000", "duration":"2.00",
                "start_time":"0", "nb_frames":"95"
            }]
        })
    }

    #[test]
    fn rejects_ambiguous_audio_layout_unsupported_video_and_inconsistent_timestamps() {
        assert_eq!(
            tracks(&report(), false).unwrap().audio,
            Some(Audio {
                channels: 2,
                hz: 48000,
                packets: 95
            })
        );
        for (field, invalid) in [
            ("/streams/0/nb_frames", json!("99999999")),
            ("/streams/0/disposition/attached_pic", json!(1)),
            ("/streams/0/codec_name", json!("hevc")),
            ("/streams/0/width", json!(12288)),
            ("/streams/0/profile", json!("High 4:4:4 Predictive")),
            ("/streams/0/pix_fmt", json!("yuv420p10le")),
            ("/streams/0/duration", json!("NaN")),
            ("/streams/0/sample_aspect_ratio", json!("4:3")),
            ("/streams/1/codec_name", json!("mp3")),
            ("/streams/1/channels", json!(6)),
            ("/streams/1/nb_frames", json!("0")),
            ("/streams/1/start_time", json!("1.5")),
            ("/streams/1/duration", json!("1.0")),
            ("/format/duration", json!("7200.1")),
        ] {
            let mut r = report();
            *r.pointer_mut(field).unwrap() = invalid;
            assert!(tracks(&r, false).is_err(), "{field}");
        }
        let mut rotated = report();
        rotated["streams"][0]["side_data_list"] = json!([{"rotation":90}]);
        assert!(tracks(&rotated, false).is_err());
        for extra in [
            report()["streams"][1].clone(),
            report()["streams"][0].clone(),
        ] {
            let mut r = report();
            r["streams"].as_array_mut().unwrap().push(extra);
            assert!(tracks(&r, false).is_err());
        }
    }

    #[test]
    fn a_real_silent_mp4_survives_lossless_import_but_a_damaged_one_cannot_publish() {
        let bins = FfmpegBinaries::discover(None).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("silent.mp4");
        let staged = dir.path().join("staged.mp4");
        let mut cmd = sidecar_command(&bins.ffmpeg);
        cmd.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=160x90:r=15:duration=1",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-movflags",
            "+faststart",
        ])
        .arg(&src);
        assert!(
            crate::binaries::run_with_timeout(cmd, Duration::from_secs(30))
                .unwrap()
                .status
                .success()
        );
        let mut input = File::open(&src).unwrap();
        let open = |path: &Path| Ok(File::open(path)?);
        assert_eq!(
            remux_mp4(&bins, &mut input, &staged, open, &AtomicBool::new(false))
                .unwrap()
                .duration_ms,
            1000
        );
        let saved = std::fs::read(&staged).unwrap();
        // Cancel after FFmpeg finished writing the private copy, before verification.
        let cancelled = AtomicBool::new(false);
        let err = remux_mp4(
            &bins,
            &mut input,
            &dir.path().join("cancelled.mp4"),
            |path| {
                cancelled.store(true, Ordering::Release);
                open(path)
            },
            &cancelled,
        )
        .unwrap_err();
        assert!(format!("{err:#}").contains("cancelled"));
        assert!(
            remux_mp4(&bins, &mut input, &staged, open, &AtomicBool::new(false)).is_err(),
            "never overwrite an existing output"
        );
        assert_eq!(std::fs::read(&staged).unwrap(), saved);
        let truncated = dir.path().join("incomplete.mp4");
        std::fs::write(&truncated, &saved[..saved.len() / 2]).unwrap();
        assert!(remux_mp4(
            &bins,
            &mut File::open(truncated).unwrap(),
            &dir.path().join("bad.mp4"),
            open,
            &AtomicBool::new(false),
        )
        .is_err());
    }

    #[test]
    fn cancellation_reaps_a_reader_even_when_it_is_waiting_on_input() {
        let bins = FfmpegBinaries::discover(None).unwrap();
        let mut child = sidecar_command(&bins.ffmpeg)
            .args([
                "-v", "error", "-f", "s16le", "-i", "pipe:0", "-f", "null", "-",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("start the media reader with an open, empty pipe");
        let err = wait_cancellable(&mut child, Duration::from_secs(5), || true).unwrap_err();
        assert!(err.to_string().contains("cancelled"));
        assert!(!child.try_wait().unwrap().expect("child reaped").success());
    }

    #[test]
    fn only_a_seekable_file_descriptor_can_be_read_and_expired_runs_never_start() {
        let bins = FfmpegBinaries::discover(None).unwrap();
        let mut cmd = ffmpeg(&bins, false);
        let args = cmd
            .get_args()
            .map(|s| s.to_str().unwrap())
            .collect::<Vec<_>>();
        for pair in [
            ["-protocol_whitelist", "fd"],
            ["-format_whitelist", "mov"],
            ["-enable_drefs", "0"],
            ["-use_absolute_path", "0"],
            ["-i", "fd:"],
        ] {
            assert!(args.windows(2).any(|s| s == pair));
        }
        cmd.arg("-version");
        let err = run(
            cmd,
            &mut tempfile::tempfile().unwrap(),
            Instant::now() - Duration::from_secs(1),
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert!(err.to_string().contains("timed out"));
        assert_eq!(output_limit(u64::MAX), MAX_BYTES);
    }
}
