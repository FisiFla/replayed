//! Actual FFmpeg renders of generated frames and distinct tones only.
#![allow(clippy::unwrap_used)]

use replayed_media::binaries::run_with_timeout;
use replayed_media::montage::{render, Aspect, Part};
use replayed_media::{sidecar_command, stream_layout, FfmpegBinaries, MediaInfo};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn bins() -> FfmpegBinaries {
    let dir = std::env::var_os("REPLAYED_TEST_SIDECARS").map(PathBuf::from);
    assert!(dir.as_ref().is_none_or(|d| d.is_absolute()));
    FfmpegBinaries::discover(dir).unwrap()
}

fn run(mut cmd: Command, args: &[&str]) -> Vec<u8> {
    cmd.args(args);
    let result = run_with_timeout(cmd, Duration::from_secs(30)).unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    result.stdout
}

fn source(bins: &FfmpegBinaries, dir: &Path, audio: bool) -> Part {
    let path = dir.join(if audio {
        "mixed [1] #2.mp4"
    } else {
        "portrait.mp4"
    });
    let mut cmd = sidecar_command(&bins.ffmpeg);
    cmd.args(["-v", "error", "-f", "lavfi", "-i"]);
    if audio {
        cmd.arg("color=red:s=320x180:r=24:d=3,drawbox=x=0:y=0:w=iw:h=ih:c=blue:t=fill:enable='gte(t,1)'")
            .args(["-itsoffset", "0.3", "-f", "lavfi", "-i", "sine=f=440:r=44100:d=2.7"])
            .args(["-f", "lavfi", "-i", "sine=f=1760:r=48000:d=3"])
            .args(["-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:a", "aac"])
            .args(["-metadata:s:a:0", "title=Game Audio", "-metadata:s:a:1", "title=Microphone"]);
    } else {
        cmd.arg("color=lime:s=128x256:r=15:d=3");
    }
    cmd.args([
        "-c:v",
        "mpeg4",
        "-g",
        "240",
        "-sc_threshold",
        "1000000000",
        "-metadata",
        "title=Private source",
    ])
    .arg(&path);
    run(cmd, &[]);
    Part {
        path,
        start_ms: 1050,
        end_ms: 1657,
        gain_bps: 5000,
        fill: false,
        has_audio: audio,
        title: "Blue [A] = #1".into(),
    }
}

fn frame(bins: &FfmpegBinaries, path: &Path, ms: u64) -> ([u8; 3], [u8; 3]) {
    let mut cmd = sidecar_command(&bins.ffmpeg);
    cmd.args(["-v", "error", "-ss"])
        .arg(format!("{ms}ms"))
        .arg("-i")
        .arg(path);
    let bytes = run(
        cmd,
        &[
            "-vf",
            "scale=24:24:flags=neighbor",
            "-frames:v",
            "1",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "-",
        ],
    );
    let rgb = bytes.as_chunks::<3>().0;
    (rgb[12 * 24 + 12], rgb[25])
}

fn tone(samples: &[f32], at_ms: usize, hz: f64) -> f64 {
    let mut sums = (0.0, 0.0);
    for (n, &sample) in samples[at_ms * 48..(at_ms + 300) * 48].iter().enumerate() {
        let (sin, cos) = (std::f64::consts::TAU * hz * n as f64 / 48000.).sin_cos();
        sums.0 += f64::from(sample) * sin;
        sums.1 += f64::from(sample) * cos;
    }
    sums.0.hypot(sums.1) / 7200.
}

#[test]
fn the_first_and_last_audio_frames_survive_a_whole_clip_render() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir_in(dir.path()).unwrap();
    let bins = bins();
    let path = dir.path().join("start.mp4");
    let mut cmd = sidecar_command(&bins.ffmpeg);
    cmd.args([
        "-v",
        "error",
        "-f",
        "lavfi",
        "-i",
        "color=s=128x72:r=30:d=1",
        "-f",
        "lavfi",
        "-i",
        "sine=f=990:r=48000:d=1",
        "-c:v",
        "mpeg4",
        "-c:a",
        "aac",
    ])
    .arg(&path);
    run(cmd, &[]);
    let part = Part {
        path,
        start_ms: 0,
        end_ms: 1000,
        gain_bps: 10_000,
        fill: false,
        has_audio: true,
        title: "Test".into(),
    };
    let output = render(&bins, &[part], Aspect::Square, scratch.path(), &|| false).unwrap();
    let mut cmd = sidecar_command(&bins.ffmpeg);
    cmd.args(["-v", "error", "-i"]).arg(output);
    let bytes = run(
        cmd,
        &[
            "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "f32le", "-",
        ],
    );
    let samples: Vec<_> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|s| f32::from_le_bytes(*s))
        .collect();
    assert!(samples.len() >= 48_000);
    for start in [240, 47_280] {
        let peak = samples[start..start + 480]
            .iter()
            .map(|s| s.abs())
            .fold(0.0, f32::max);
        assert!(peak > 0.06, "peak at sample {start} was {peak}");
    }
}

#[test]
fn mixed_sizes_rates_and_layouts_obey_framing_edges_volume_and_chapters() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir_in(dir.path()).unwrap();
    let bins = bins();
    let mixed = source(&bins, dir.path(), true);
    let portrait = source(&bins, dir.path(), false);
    let before = std::fs::read(&mixed.path).unwrap();
    let parts = [
        mixed.clone(),
        Part {
            start_ms: 200,
            end_ms: 809,
            // The chapter after a trailing backslash must stay distinct.
            title: "Quiet \\\\".into(),
            ..portrait
        },
        Part {
            start_ms: 200,
            end_ms: 808,
            gain_bps: 10_000,
            title: "Red".into(),
            fill: true,
            ..mixed.clone()
        },
        Part {
            end_ms: 1655,
            gain_bps: 0,
            title: "Muted".into(),
            fill: true,
            ..mixed.clone()
        },
    ];
    let path = render(&bins, &parts, Aspect::Square, scratch.path(), &|| false).unwrap();
    assert_eq!(path.parent(), Some(scratch.path()));
    assert_eq!(std::fs::read(&mixed.path).unwrap(), before);
    let mut probe = sidecar_command(&bins.ffprobe);
    probe
        .args([
            "-v",
            "error",
            "-show_streams",
            "-show_format",
            "-show_chapters",
            "-of",
            "json",
        ])
        .arg(&path);
    let json: serde_json::Value = serde_json::from_slice(&run(probe, &[])).unwrap();
    assert!(!json.to_string().contains("Private source"));
    let video = &json["streams"][0];
    assert_eq!(video["codec_name"], "h264");
    assert_eq!(video["avg_frame_rate"], "30/1");
    assert_eq!(video["nb_frames"], "73");
    assert_eq!(video["width"], 1080);
    assert_eq!(video["height"], 1080);
    assert_eq!(stream_layout(&bins, &path).unwrap().audio_count(), 1);
    let audio = &json["streams"][1];
    assert_eq!(audio["codec_name"], "aac");
    assert_eq!(audio["channels"], 2);
    assert_eq!(audio["sample_rate"], "48000");
    assert_eq!(audio["disposition"]["default"], 1);
    let chapters = json["chapters"].as_array().unwrap();
    assert_eq!(chapters.len(), parts.len());
    for (i, expected_ms) in [0, 600, 1200, 1833].into_iter().enumerate() {
        let actual_ms = chapters[i]["start_time"]
            .as_str()
            .unwrap()
            .parse::<f64>()
            .unwrap()
            * 1000.;
        assert!((actual_ms - f64::from(expected_ms)).abs() < 1.0);
        assert_eq!(chapters[i]["tags"]["title"], parts[i].title);
    }

    // Cut one starts inside a GOP after the entire frame turns blue. The
    // earlier keyframe was red. Fit adds black bars and fill covers the canvas.
    let (blue, bar) = frame(&bins, &path, 0);
    assert!(blue[2] > 200 && blue[0] < 30 && bar.iter().all(|&c| c < 25));
    let (green, bar) = frame(&bins, &path, 800);
    assert!(green[1] > 200 && bar.iter().all(|&c| c < 25));
    let (red, corner) = frame(&bins, &path, 1500);
    assert!(red[0] > 200 && corner[0] > 200);
    let mut cmd = sidecar_command(&bins.ffmpeg);
    cmd.args(["-v", "error", "-i"]).arg(path);
    let bytes = run(
        cmd,
        &[
            "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "f32le", "-",
        ],
    );
    let pcm: Vec<_> = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    let full = tone(&pcm, 1350, 440.);
    assert!(full > 0.04);
    // The third cut starts at 200 ms, 100 ms before the default track begins.
    let audible = pcm
        .iter()
        .skip(1200 * 48)
        .position(|v| v.abs() > 0.015)
        .unwrap();
    assert!(
        (90 * 48..110 * 48).contains(&audible),
        "onset at sample {audible}"
    );
    assert!((tone(&pcm, 150, 440.) / full - 0.5).abs() < 0.03);
    for at in [150, 1350] {
        assert!(tone(&pcm, at, 1760.) < 0.001, "isolated audio leaked");
    }
    for at in [750, 2000] {
        assert!(pcm[at * 48..(at + 300) * 48].iter().all(|s| *s == 0.0));
    }
}

#[test]
fn subframe_ranges_show_the_visible_frame_even_at_the_end_of_the_source() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir_in(dir.path()).unwrap();
    let bins = bins();
    let clip = source(&bins, dir.path(), true);
    let cuts = [999, 1000, 2999].map(|start_ms| Part {
        start_ms,
        end_ms: start_ms + 1,
        title: format!("At {start_ms}"),
        ..clip.clone()
    });
    // At 21 single-frame cuts, rounding each duration to 33,333 µs drifts by
    // a full 90 kHz tick. Require exact frame positions through the last cut.
    let cuts: Vec<_> = cuts.into_iter().cycle().take(21).collect();
    let path = render(&bins, &cuts, Aspect::Square, scratch.path(), &|| false).unwrap();
    assert_eq!(MediaInfo::probe(&bins, &path).unwrap().duration_ms, 700);
    let (red, _) = frame(&bins, &path, 0);
    let (blue, _) = frame(&bins, &path, 32);
    let (last, _) = frame(&bins, &path, 65);
    assert!(red[0] > 200 && blue[2] > 200 && last[2] > 200);
}

#[test]
fn video_only_renders_both_other_canvases_without_adding_audio() {
    let dir = tempfile::tempdir().unwrap();
    let bins = bins();
    let part = source(&bins, dir.path(), false);
    for (aspect, size, fill) in [
        (Aspect::Portrait, (1080, 1920), true),
        (Aspect::Landscape, (1920, 1080), false),
    ] {
        let scratch = tempfile::tempdir_in(dir.path()).unwrap();
        let cut = Part {
            fill,
            ..part.clone()
        };
        let result = render(&bins, &[cut], aspect, scratch.path(), &|| false).unwrap();
        let info = MediaInfo::probe(&bins, &result).unwrap();
        assert!(info.audio.is_none());
        let video = info.video.unwrap();
        assert_eq!((video.width, video.height), size);
        assert!(info.duration_ms.abs_diff(600) <= 1);
    }
}

#[test]
fn rejects_stale_scratch_and_invalid_sources_and_cancels_active_work() {
    let dir = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir_in(dir.path()).unwrap();
    let bins = bins();
    let part = source(&bins, dir.path(), true);
    let one = std::slice::from_ref(&part);
    assert!(render(&bins, one, Aspect::Square, dir.path(), &|| false).is_err());
    let never = &|| false;
    for invalid in [
        Part {
            gain_bps: 10_001,
            ..part.clone()
        },
        Part {
            start_ms: part.end_ms,
            ..part.clone()
        },
        Part {
            end_ms: u64::MAX,
            ..part.clone()
        },
        Part {
            path: "file:local.mp4".into(),
            ..part.clone()
        },
    ] {
        assert!(render(&bins, &[invalid], Aspect::Square, scratch.path(), never).is_err());
    }
    assert!(render(
        &bins,
        &vec![part.clone(); 65],
        Aspect::Square,
        scratch.path(),
        never
    )
    .is_err());
    assert!(render(&bins, one, Aspect::Square, scratch.path(), &|| true).is_err());
    assert_eq!(scratch.path().read_dir().unwrap().count(), 0);
    let fake = dir.path().join("playlist.mp4");
    std::fs::write(&fake, b"ffconcat version 1.0\nfile 'portrait.mp4'\n").unwrap();
    let _local = source(&bins, dir.path(), false);
    let rejected = tempfile::tempdir_in(dir.path()).unwrap();
    assert!(render(
        &bins,
        &[Part {
            path: fake,
            has_audio: false,
            ..part.clone()
        }],
        Aspect::Square,
        rejected.path(),
        never
    )
    .is_err());
    let in_progress = || scratch.path().join("0.mov").exists();
    let result = render(&bins, one, Aspect::Square, scratch.path(), &in_progress);
    assert!(format!("{:#}", result.unwrap_err()).contains("cancelled"));
    assert!(!scratch.path().join("render.mp4").exists());
}
