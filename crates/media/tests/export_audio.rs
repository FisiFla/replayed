//! Quantitative export checks using only generated video and distinct tones.
#![allow(clippy::unwrap_used)]

use replayed_media::edit;
use replayed_media::export::{
    clip_audio_layout, export_with_audio, ClipAudioLayout, ExportAudioMix, ExportPreset,
};
use replayed_media::{stream_layout, AudioLayout, FfmpegBinaries};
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
    let out = Command::new(&bin.ffmpeg)
        .args(["-v", "error", "-i"])
        .arg(src)
        .args([
            "-map", "0:a:0", "-ss", "0.25", "-t", "1", "-ar", "48000", "-ac", "1", "-f", "f32le",
            "-",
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
