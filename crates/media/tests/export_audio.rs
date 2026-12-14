//! Quantitative export checks using only generated video and distinct tones.
#![allow(clippy::unwrap_used)]

use replayed_media::edit;
use replayed_media::export::{
    clip_audio_layout, export_with_audio, export_with_edits, ClipAudioLayout, Corner,
    ExportAudioMix, ExportOptions, ExportPreset, ExportVideoEdits, Look, PictureInPicture,
};
use replayed_media::{stream_layout, AudioLayout, FfmpegBinaries, MediaInfo};
use std::path::Path;
use std::process::Command;

// Windows packaging sets this to the verified directory from the NSIS installer.
// An explicit directory is authoritative, so a missing binary fails these tests.
fn media_tools() -> FfmpegBinaries {
    let dir = std::env::var_os("REPLAYED_TEST_SIDECARS").map(std::path::PathBuf::from);
    assert!(dir.as_ref().is_none_or(|d| d.is_absolute()));
    FfmpegBinaries::discover(dir).unwrap()
}

fn recording(bin: &FfmpegBinaries, src: &Path) {
    let status = Command::new(&bin.ffmpeg)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=15:d=2",
        ])
        .args(["-f", "lavfi", "-i", "sine=f=440:r=48000:d=2"])
        .args(["-f", "lavfi", "-i", "sine=f=1760:r=48000:d=2"])
        .args([
            "-map", "0:v", "-map", "1:a", "-map", "2:a", "-c:v", "mpeg4", "-c:a", "aac",
        ])
        .args([
            "-metadata:s:a:0",
            "title=Game Audio",
            "-metadata:s:a:1",
            "title=Microphone",
        ])
        .args(["-movflags", "+faststart"])
        .arg(src)
        .status()
        .unwrap();
    assert!(status.success());
}

fn packets(bin: &FfmpegBinaries, src: &Path, stream: &str) -> Vec<u8> {
    let out = Command::new(&bin.ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(src)
        .args(["-map", stream, "-c", "copy", "-f", "md5", "-"])
        .output()
        .unwrap();
    assert!(out.status.success());
    out.stdout
}

// Measure each tone's amplitude over exactly one second of decoded mono PCM. Comparing
// amplitudes catches silent tracks, the wrong track, and a mixer that normalises away gain.
fn levels(bin: &FfmpegBinaries, src: &Path) -> [f64; 2] {
    tone_levels(bin, src, [440.0, 1760.0])
}

fn tone_levels<const N: usize>(bin: &FfmpegBinaries, src: &Path, hz: [f64; N]) -> [f64; N] {
    tone_levels_at(bin, src, hz, "0.25")
}

fn tone_levels_at<const N: usize>(
    bin: &FfmpegBinaries,
    src: &Path,
    hz: [f64; N],
    from: &str,
) -> [f64; N] {
    let out = Command::new(&bin.ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(src)
        .args([
            "-map", "0:a:0", "-ss", from, "-t", "1", "-ar", "48000", "-ac", "1", "-f", "f32le", "-",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout.len(), 48_000 * 4);
    hz.map(|hz| {
        let mut re = 0.0;
        let mut im = 0.0;
        for (i, bytes) in out.stdout.as_chunks::<4>().0.iter().enumerate() {
            let sample = f64::from(f32::from_le_bytes(*bytes));
            let (sin, cos) = (std::f64::consts::TAU * hz * i as f64 / 48_000.0).sin_cos();
            re += sample * cos;
            im += sample * sin;
        }
        re.hypot(im) * 2.0 / 48_000.0
    })
}

#[test]
fn export_gains_and_track_exclusion_work_with_and_without_a_leading_mix() {
    let dir = tempfile::tempdir().unwrap();
    let bin = media_tools();
    let two = dir.path().join("two.mp4");
    let three = dir.path().join("three.mp4");
    recording(&bin, &two);
    edit::remux_stream_lossless(
        &bin,
        std::fs::read(&two).unwrap(),
        &three,
        replayed_media::AudioLayout::GameMic,
    )
    .unwrap();
    for (n, src) in [&two, &three].into_iter().enumerate() {
        let before = std::fs::read(src).unwrap();
        assert_eq!(
            clip_audio_layout(&bin, src).unwrap(),
            ClipAudioLayout::Separate
        );
        for (preset, game, mic) in [
            (ExportPreset::Original, 100, 100),
            (ExportPreset::Original, 100, 0),
            (ExportPreset::Original, 0, 100),
            (ExportPreset::Original, 20, 75),
            (ExportPreset::Original, 0, 0),
            (ExportPreset::Discord, 50, 0),
            (ExportPreset::Vertical, 0, 25),
            (ExportPreset::Vertical, 0, 0),
        ] {
            let dst = dir.path().join(format!("{n}-{preset:?}-{game}-{mic}.mp4"));
            export_with_audio(
                &bin,
                src,
                &dst,
                preset,
                2_000,
                Some(ExportAudioMix {
                    game,
                    mic,
                    application: None,
                }),
            )
            .unwrap();
            let layout = stream_layout(&bin, &dst).unwrap();
            assert_eq!(layout.video_count(), 1);
            if preset != ExportPreset::Original {
                let video = &layout.streams[0];
                assert_eq!(video.codec, "h264");
                let size = if preset == ExportPreset::Vertical {
                    (1080, 1920)
                } else {
                    (320, 180)
                };
                assert_eq!((video.width, video.height), size);
            }
            if preset == ExportPreset::Original {
                assert_eq!(packets(&bin, src, "0:v"), packets(&bin, &dst, "0:v"));
                if game == 100 && mic == 100 {
                    if n == 1 {
                        assert_eq!(packets(&bin, src, "0:a:0"), packets(&bin, &dst, "0:a"));
                    }
                } else if game == 100 || mic == 100 {
                    let index = n + usize::from(mic == 100);
                    assert_eq!(
                        packets(&bin, src, &format!("0:a:{index}")),
                        packets(&bin, &dst, "0:a")
                    );
                }
            }
            if game == 0 && mic == 0 {
                assert_eq!(layout.audio_count(), 0);
                assert_eq!(
                    clip_audio_layout(&bin, &dst).unwrap(),
                    ClipAudioLayout::None
                );
                continue;
            }
            assert_eq!(layout.audio_count(), 1, "no hidden tracks");
            let measured = levels(&bin, &dst);
            for (gain, level) in [game, mic].into_iter().zip(measured) {
                let expected = 0.125 * f64::from(gain) / 100.0;
                let tolerance = if gain == 0 { 0.001 } else { expected * 0.1 };
                assert!(
                    (level - expected).abs() < tolerance,
                    "{dst:?} measured {measured:?}, expected {expected}"
                );
            }
        }
        assert_eq!(std::fs::read(src).unwrap(), before);
    }
}

#[test]
fn a_replaced_clip_cannot_silently_substitute_a_mixed_or_reversed_track() {
    let dir = tempfile::tempdir().unwrap();
    let bin = media_tools();
    let two = dir.path().join("two.mp4");
    let src = dir.path().join("source.mp4");
    let dst = dir.path().join("out.mp4");
    let original = ExportPreset::Original;
    recording(&bin, &two);
    std::fs::copy(&two, &src).unwrap();
    assert_eq!(
        clip_audio_layout(&bin, &src).unwrap(),
        ClipAudioLayout::Separate
    );
    let game_only = Some(ExportAudioMix {
        game: 100,
        mic: 0,
        application: None,
    });

    // The source changed after the app showed the independent volume controls.
    let single = dir.path().join("single.mp4");
    export_with_audio(&bin, &two, &single, original, 2_000, None).unwrap();
    std::fs::copy(&single, &src).unwrap();
    assert_eq!(
        clip_audio_layout(&bin, &src).unwrap(),
        ClipAudioLayout::Single
    );
    assert!(export_with_audio(&bin, &src, &dst, original, 2_000, game_only).is_err());
    assert!(!dst.exists());
    let half = Some(ExportAudioMix {
        game: 50,
        mic: 50,
        application: None,
    });
    export_with_audio(&bin, &src, &dst, original, 2_000, half).unwrap();
    for level in levels(&bin, &dst) {
        assert!((level - 0.0625).abs() < 0.006, "{level}");
    }

    let status = Command::new(&bin.ffmpeg)
        .args(["-v", "error", "-y", "-i"])
        .arg(&two)
        .args([
            "-map", "0:v", "-map", "0:a:1", "-map", "0:a:0", "-c", "copy",
        ])
        .arg(&src)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(
        clip_audio_layout(&bin, &src).unwrap(),
        ClipAudioLayout::Unknown
    );
    let safe = dir.path().join("safe.mp4");
    assert!(export_with_audio(&bin, &src, &safe, original, 2_000, game_only).is_err());
    assert!(!safe.exists());
    let silent = Some(ExportAudioMix {
        game: 0,
        mic: 0,
        application: None,
    });
    export_with_audio(&bin, &src, &safe, original, 2_000, silent).unwrap();
    assert_eq!(stream_layout(&bin, &safe).unwrap().audio_count(), 0);
    assert!(export_with_audio(&bin, &src, &src, original, 2_000, silent).is_err());
    assert!(export_with_audio(&bin, &src, &safe, original, 2_000, None).is_err());
    assert_eq!(stream_layout(&bin, &src).unwrap().audio_count(), 2);
}

#[test]
fn application_volume_and_mutes_are_isolated_after_the_clip_mix_is_added() {
    let dir = tempfile::tempdir().unwrap();
    let bin = media_tools();
    let base = dir.path().join("base.mp4");
    recording(&bin, &base);
    for mic in [false, true] {
        let session = dir.path().join(format!("session-{mic}.mp4"));
        let clip = dir.path().join(format!("mixed-{mic}.mp4"));
        let mut cmd = Command::new(&bin.ffmpeg);
        cmd.args(["-v", "error", "-i"]).arg(&base).args([
            "-f",
            "lavfi",
            "-i",
            "sine=f=3520:r=48000:d=2",
            "-map",
            "0:v",
            "-map",
            "0:a:0",
            "-metadata:s:a:0",
            "title=Game Audio",
        ]);
        if mic {
            cmd.args(["-map", "0:a:1", "-metadata:s:a:1", "title=Microphone"]);
        }
        let status = cmd
            .args(["-map", "1:a", "-c:v", "copy", "-c:a", "aac"])
            .arg(format!("-metadata:s:a:{}", if mic { 2 } else { 1 }))
            .arg("title=Application")
            .args(["-movflags", "+faststart"])
            .arg(&session)
            .status()
            .unwrap();
        assert!(status.success());
        let roles = if mic {
            AudioLayout::GameMicApp
        } else {
            AudioLayout::GameApp
        };
        edit::remux_stream_lossless(&bin, std::fs::read(&session).unwrap(), &clip, roles).unwrap();
        for (i, src) in [&session, &clip].into_iter().enumerate() {
            assert_eq!(
                clip_audio_layout(&bin, src).unwrap(),
                if mic {
                    ClipAudioLayout::GameMicApp
                } else {
                    ClipAudioLayout::GameApp
                }
            );
            let export = |dst: &Path, game, voice, application| {
                export_with_audio(
                    &bin,
                    src,
                    dst,
                    ExportPreset::Original,
                    2000,
                    Some(ExportAudioMix {
                        game,
                        mic: voice,
                        application,
                    }),
                )
            };
            // A stale two-track selection cannot unexpectedly include an application.
            let bad = dir.path().join("stale.mp4");
            assert!(export(&bad, 100, 0, None).is_err());
            assert!(export(&bad, 0, 0, Some(101)).is_err());
            assert!(!bad.exists());
            let voice = if mic { 45 } else { 0 };
            for gains in [[75, voice, 0], [0, 0, 100], [40, 0, 65], [100, voice, 60]] {
                let [game, mic_gain, app] = gains;
                let dst = dir.path().join(format!("{mic}-{i}-{game}-{app}.mp4"));
                export(&dst, game, mic_gain, Some(app)).unwrap();
                assert_eq!(stream_layout(&bin, &dst).unwrap().audio_count(), 1);
                assert_eq!(packets(&bin, src, "0:v"), packets(&bin, &dst, "0:v"));
                let measured = tone_levels(&bin, &dst, [440., 1760., 3520.]);
                for (gain, level) in gains.into_iter().zip(measured) {
                    let expected = 0.125 * f64::from(gain) / 100.;
                    let tolerance = if gain == 0 { 0.001 } else { expected * 0.1 };
                    assert!(
                        (level - expected).abs() < tolerance,
                        "{dst:?} measured {measured:?} for {gains:?}"
                    );
                }
            }
        }
    }
}

fn coloured_clip(bin: &FfmpegBinaries, path: &Path) {
    // Red on the left, blue on the right, with a different tone from either original track.
    let output = Command::new(&bin.ffmpeg)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "color=red:s=320x180:r=30:d=1,drawbox=x=160:y=0:w=160:h=180:color=blue:t=fill",
        ])
        .args(["-f", "lavfi", "-i", "sine=f=880:r=48000:d=1"])
        .args(["-c:v", "mpeg4", "-c:a", "aac"])
        .arg(path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

// The sampled area is inside a top-left inset and clear of the 3% margin.
fn pixel(bin: &FfmpegBinaries, path: &Path, time: &str) -> [u8; 3] {
    let output = Command::new(&bin.ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(path)
        .args([
            "-ss",
            time,
            "-frames:v",
            "1",
            "-vf",
            "crop=4:4:24:20,scale=1:1",
            "-pix_fmt",
            "rgb24",
            "-f",
            "rawvideo",
            "-",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    output.stdout.try_into().unwrap()
}

fn chapter_marks(bin: &FfmpegBinaries, path: &Path) -> Vec<(u64, String)> {
    let output = Command::new(&bin.ffprobe)
        .args(["-v", "error", "-of", "json", "-show_chapters"])
        .arg(path)
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    json["chapters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|chapter| {
            (
                (chapter["start_time"]
                    .as_str()
                    .unwrap()
                    .parse::<f64>()
                    .unwrap()
                    * 1000.0)
                    .round() as u64,
                chapter["tags"]["title"].as_str().unwrap().to_string(),
            )
        })
        .collect()
}

#[test]
fn speed_retimes_a_delayed_audio_start_and_preserves_sync_and_pitch() {
    let dir = tempfile::tempdir().unwrap();
    let bin = media_tools();
    let src = dir.path().join("late.mp4");
    // Both streams end together. The AAC encoder's first packet precedes the
    // requested start by one frame, so use the measured offset below.
    let result = Command::new(&bin.ffmpeg)
        .args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:d=3",
        ])
        .args([
            "-itsoffset",
            "0.245",
            "-f",
            "lavfi",
            "-i",
            "sine=f=440:r=48000:d=2.755",
        ])
        .args(["-c:v", "mpeg4", "-c:a", "aac"])
        .arg(&src)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let source = MediaInfo::probe_recording(&bin, &src).unwrap();
    let offset = source.av_drift().unwrap().audio_start_ms.unwrap();
    assert!((190..=250).contains(&offset), "{source:?}");
    for speed in [50, 100, 200] {
        let dst = dir.path().join(format!("speed-{speed}.mp4"));
        export_with_edits(
            &bin,
            &src,
            &dst,
            ExportOptions {
                preset: ExportPreset::Original,
                duration_ms: source.duration_ms,
                audio: None,
                video: ExportVideoEdits {
                    speed,
                    ..Default::default()
                },
                overlay: None,
            },
        )
        .unwrap();
        let info = MediaInfo::probe_recording(&bin, &dst).unwrap();
        let drift = info.av_drift().unwrap();
        let expected = offset * 100 / i64::from(speed);
        assert!(
            drift.audio_start_ms.unwrap().abs_diff(expected) <= 45,
            "{speed}% {drift:?}"
        );
        assert!(drift.delta_ms.unsigned_abs() <= 120, "{speed}% {drift:?}");
        assert!(
            info.duration_ms.abs_diff(300_000 / u64::from(speed)) <= 120,
            "{speed}% {info:?}"
        );
        let [pitch] = tone_levels_at(
            &bin,
            &dst,
            [440.0],
            if speed == 50 { "0.60" } else { "0.25" },
        );
        assert!(pitch > 0.06, "{speed}% lost the original tone ({pitch})");
    }
}

#[test]
fn speed_scales_only_main_chapters_even_with_an_inset() {
    let dir = tempfile::tempdir().unwrap();
    let bin = media_tools();
    let src = dir.path().join("source.mp4");
    let inset = dir.path().join("inset.mp4");
    recording(&bin, &src);
    coloured_clip(&bin, &inset);
    edit::add_chapters(
        &bin,
        &inset,
        &[edit::Chapter {
            start_ms: 0,
            title: "Hidden title".into(),
        }],
        1_000,
    )
    .unwrap();
    // A final backslash must survive both the metadata file and the retimed pipe.
    let title = "Part #2 = [CHAPTER]; goal\\";
    for (speed, offset) in [(100, None), (50, Some(1_500)), (200, Some(375))] {
        let dst = dir.path().join(format!("chapters-{speed}.mp4"));
        if speed == 50 {
            edit::add_chapters(
                &bin,
                &src,
                &[edit::Chapter {
                    start_ms: 750,
                    title: title.into(),
                }],
                2_000,
            )
            .unwrap();
        }
        let video = ExportVideoEdits {
            speed,
            overlay: (speed != 200).then_some(PictureInPicture {
                clip_id: 7,
                created_at_ms: 123,
                width: 25,
                corner: Corner::TopRight,
            }),
            ..Default::default()
        };
        export_with_edits(
            &bin,
            &src,
            &dst,
            ExportOptions {
                preset: ExportPreset::Original,
                duration_ms: 2_000,
                audio: None,
                video,
                overlay: (speed != 200).then_some(inset.as_path()),
            },
        )
        .unwrap();
        let actual = chapter_marks(&bin, &dst);
        let expected = offset
            .map(|ms| vec![(0, "Start".into()), (ms, title.into())])
            .unwrap_or_default();
        assert_eq!(actual, expected, "speed {speed}");
    }
}

#[test]
fn picture_in_picture_and_fades_follow_speed_without_copying_hidden_audio() {
    let dir = tempfile::tempdir().unwrap();
    let bin = media_tools();
    let src = dir.path().join("source.mp4");
    let inset = dir.path().join("small.mp4");
    recording(&bin, &src);
    coloured_clip(&bin, &inset);
    let before = std::fs::read(&src).unwrap();

    for preset in [
        ExportPreset::Original,
        ExportPreset::Discord,
        ExportPreset::Gif,
    ] {
        let dst = dir
            .path()
            .join(format!("edited-{preset:?}.{}", preset.extension()));
        let video = ExportVideoEdits {
            zoom: 150,
            pan_y: 35,
            speed: 50,
            fade_ms: 200,
            look: Look::Mono,
            overlay: Some(PictureInPicture {
                clip_id: 7,
                created_at_ms: 123,
                width: 30,
                corner: Corner::TopLeft,
            }),
            ..Default::default()
        };
        let audio = (preset != ExportPreset::Gif).then_some(ExportAudioMix {
            game: 100,
            mic: if preset == ExportPreset::Original {
                0
            } else {
                50
            },
            application: None,
        });
        export_with_edits(
            &bin,
            &src,
            &dst,
            ExportOptions {
                preset,
                duration_ms: 2_000,
                audio,
                video,
                overlay: Some(&inset),
            },
        )
        .unwrap();
        let info = MediaInfo::probe(&bin, &dst).unwrap();
        assert!(info.duration_ms.abs_diff(4_000) <= 135, "{info:?}");
        let shape = info.video.as_ref().unwrap();
        assert_eq!(
            (shape.width, shape.height),
            if preset == ExportPreset::Gif {
                (480, 270)
            } else {
                (320, 180)
            }
        );
        if preset == ExportPreset::Gif {
            assert!(info.audio.is_none());
        } else {
            assert!(info.av_drift().unwrap().delta_ms.abs() < 130, "{info:?}");
            assert_eq!(stream_layout(&bin, &dst).unwrap().audio_count(), 1);
            let [game, camera, voice] = tone_levels(&bin, &dst, [440.0, 880.0, 1760.0]);
            assert!(
                game > 0.02 && camera < 0.002,
                "game {game}, camera {camera}"
            );
            if preset == ExportPreset::Original {
                assert!(voice < 0.002, "voice {voice}");
            } else {
                assert!(voice > 0.01, "voice {voice}");
            }
        }
        let black = pixel(&bin, &dst, "0");
        assert!(black.iter().all(|c| *c < 18), "{preset:?}: {black:?}");
        let red = pixel(&bin, &dst, "0.5");
        assert!(
            red[0] > 170 && red[1] < 40 && red[2] < 40,
            "{preset:?}: {red:?}"
        );
        let mono = pixel(&bin, &dst, "2.5");
        assert!(
            mono[0].abs_diff(mono[1]) < 12 && mono[1].abs_diff(mono[2]) < 12,
            "the inset should have ended, {preset:?}: {mono:?}"
        );
    }
    assert_eq!(std::fs::read(src).unwrap(), before);
}

#[test]
fn vertical_reframing_selects_the_requested_edge_and_keeps_fast_audio_in_sync() {
    let dir = tempfile::tempdir().unwrap();
    let bin = media_tools();
    let src = dir.path().join("two colours.mp4");
    coloured_clip(&bin, &src);
    for pan_x in [0, 100] {
        let dst = dir.path().join(format!("vertical-{pan_x}.mp4"));
        let video = ExportVideoEdits {
            pan_x,
            speed: 200,
            look: Look::Vivid,
            ..Default::default()
        };
        export_with_edits(
            &bin,
            &src,
            &dst,
            ExportOptions {
                preset: ExportPreset::Vertical,
                duration_ms: 1_000,
                audio: None,
                video,
                overlay: None,
            },
        )
        .unwrap();
        let info = MediaInfo::probe(&bin, &dst).unwrap();
        assert!(info.duration_ms.abs_diff(500) < 100, "{info:?}");
        assert!(info.av_drift().unwrap().delta_ms.abs() < 100, "{info:?}");
        let sample = pixel(&bin, &dst, "0.25");
        assert!(
            sample[if pan_x == 0 { 0 } else { 2 }] > 190,
            "{pan_x}: {sample:?}"
        );
    }
}

#[test]
fn a_manifest_cannot_supply_a_movie_or_an_inset() {
    let dir = tempfile::tempdir().unwrap();
    let bin = media_tools();
    let src = dir.path().join("footage.mp4");
    let dst = dir.path().join("result.mp4");
    let list = dir.path().join("manifest.mp4");
    recording(&bin, &src);
    std::fs::write(&list, b"ffconcat version 1.0\nfile 'footage.mp4'\n").unwrap();
    assert!(MediaInfo::probe_recording(&bin, &list).is_err());
    assert!(clip_audio_layout(&bin, &list).is_err());
    let video = ExportVideoEdits {
        overlay: Some(PictureInPicture {
            clip_id: 2,
            created_at_ms: 123,
            width: 30,
            corner: Corner::BottomRight,
        }),
        ..Default::default()
    };
    for overlay in [None, Some(src.as_path()), Some(list.as_path())] {
        assert!(export_with_edits(
            &bin,
            &src,
            &dst,
            ExportOptions {
                preset: ExportPreset::Original,
                duration_ms: 2_000,
                audio: None,
                video,
                overlay,
            }
        )
        .is_err());
        assert!(!dst.exists());
    }
}
