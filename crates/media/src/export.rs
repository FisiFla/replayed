//! Export presets and optional game, microphone and application mixing.
//!
//! Unedited Original copies the video packets. Video edits, resizing and GIF require a
//! video encode. Each MP4 carries at most one audio track, even when the source has four.
//!
//! Every preset writes a **new file beside the clip** and leaves the original alone. Nothing is
//! indexed. An exported copy stays outside the library storage cap.
//!
//! The size in a label is a target. A hard byte cap (`-fs`) truncates the file mid-frame.

mod video;
pub use video::{Corner, ExportVideoEdits, Look, PictureInPicture};

use crate::binaries::{run_with_stdin, run_with_timeout, FfmpegBinaries};
use crate::edit::COPY_FLOOR;
use crate::probe::CLIP_INPUT;
use crate::{AudioLayout, MediaInfo, StreamLayout};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

/// One of the exports the window offers.
///
/// The names are the wire format, so a command and a test
/// agree on them and a UI cannot invent one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportPreset {
    /// Keep the recording resolution. Without video edits this copies the packets.
    Original,
    /// Compact 720p H.264 + AAC. The legacy wire name is preserved.
    Discord,
    /// 9:16, cropped from the centre by default: what a phone-shaped feed shows. Horizontal clips lose
    /// their sides, which is the only honest way to fill a vertical frame without letterboxing.
    Vertical,
    /// An animated GIF, muted by definition (the format has no audio), at 15fps and 480px wide.
    Gif,
}

impl ExportPreset {
    /// Every preset, in the order the panel lists them.
    pub const ALL: [ExportPreset; 4] = [
        ExportPreset::Original,
        ExportPreset::Discord,
        ExportPreset::Vertical,
        ExportPreset::Gif,
    ];

    /// The wire name, and the suffix of the file it writes.
    pub fn as_str(self) -> &'static str {
        match self {
            ExportPreset::Original => "original",
            ExportPreset::Discord => "discord",
            ExportPreset::Vertical => "vertical",
            ExportPreset::Gif => "gif",
        }
    }

    /// The preset a command names, or `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.as_str() == text)
    }

    /// What the panel shows.
    pub fn label(self) -> &'static str {
        match self {
            ExportPreset::Original => "Original resolution",
            ExportPreset::Discord => "Compact MP4 (720p)",
            ExportPreset::Vertical => "Vertical 9:16 (1080x1920)",
            ExportPreset::Gif => "GIF (480px, 15fps)",
        }
    }

    /// The file extension the export is written with.
    pub fn extension(self) -> &'static str {
        match self {
            ExportPreset::Original | ExportPreset::Discord | ExportPreset::Vertical => "mp4",
            ExportPreset::Gif => "gif",
        }
    }
}

/// One track may already contain both voice and game audio. Only the recorder's labelled
/// layouts make it safe to offer independent volume controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ClipAudioLayout {
    None,
    Single,
    Separate,
    GameApp,
    GameMicApp,
    Unknown,
}

/// Linear volume percentages. On a single track both values must agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportAudioMix {
    pub game: u8,
    pub mic: u8,
    pub application: Option<u8>,
}

impl ExportAudioMix {
    fn silent(self) -> bool {
        self.game == 0 && self.mic == 0 && self.application.unwrap_or(0) == 0
    }

    pub fn validate(self, preset: ExportPreset) -> Result<()> {
        if self.game > 100 || self.mic > 100 || self.application.is_some_and(|level| level > 100) {
            bail!("audio levels must be between 0 and 100");
        }
        if preset == ExportPreset::Gif && !self.silent() {
            bail!("GIF exports cannot include audio");
        }
        Ok(())
    }
}

/// Query the actual MP4 track names. The UI can request this by clip id and the exporter
/// always probes again before mapping any tracks.
pub fn clip_audio_layout(bin: &FfmpegBinaries, src: &Path) -> Result<ClipAudioLayout> {
    let report = MediaInfo::probe_report(bin, src, &CLIP_INPUT)?;
    let streams = StreamLayout::from_ffprobe_json(&report)?;
    Ok(
        match (streams.audio_count(), streams.labelled_audio_layout()) {
            (0, _) => ClipAudioLayout::None,
            (1, _) => ClipAudioLayout::Single,
            (_, Some(layout)) if layout.has_application() && layout.has_mic() => {
                ClipAudioLayout::GameMicApp
            }
            (_, Some(layout)) if layout.has_application() => ClipAudioLayout::GameApp,
            (_, Some(_)) => ClipAudioLayout::Separate,
            _ => ClipAudioLayout::Unknown,
        },
    )
}

/// How long an export of `duration_ms` of media may take.
///
/// A re-encode is slower than a copy by an order of magnitude or two, and a long clip on a slow
/// CPU is minutes of work; the budget scales with the media rather than being a fixed ceiling
/// that a two-minute clip would exceed. The floor covers encoder start-up.
pub fn export_budget(duration_ms: u64) -> Duration {
    let media = Duration::from_millis(duration_ms);
    // Three times the media length, plus the copy floor for the encoder's own start-up.
    media.saturating_mul(3).saturating_add(COPY_FLOOR)
}

/// Preserve the existing preset defaults. A saved clip leads with a mix. A session with
/// two tracks needs a mix made here.
pub fn export(
    bin: &FfmpegBinaries,
    src: &Path,
    dst: &Path,
    preset: ExportPreset,
    duration_ms: u64,
) -> Result<()> {
    export_with_audio(bin, src, dst, preset, duration_ms, None)
}

/// Write a new file, optionally replacing the default audio with a user-selected mix.
pub fn export_with_audio(
    bin: &FfmpegBinaries,
    src: &Path,
    dst: &Path,
    preset: ExportPreset,
    duration_ms: u64,
    audio: Option<ExportAudioMix>,
) -> Result<()> {
    export_with_edits(
        bin,
        src,
        dst,
        ExportOptions {
            preset,
            duration_ms,
            audio,
            video: ExportVideoEdits::default(),
            overlay: None,
        },
    )
}

pub struct ExportOptions<'a> {
    pub preset: ExportPreset,
    pub duration_ms: u64,
    pub audio: Option<ExportAudioMix>,
    pub video: ExportVideoEdits,
    /// Resolved from the library id by the desktop. Never accepted as an IPC path.
    pub overlay: Option<&'a Path>,
}

pub fn export_with_edits(
    bin: &FfmpegBinaries,
    src: &Path,
    dst: &Path,
    options: ExportOptions<'_>,
) -> Result<()> {
    let ExportOptions {
        preset,
        duration_ms,
        audio,
        video,
        overlay,
    } = options;
    video.validate()?;
    if let Some(levels) = audio {
        levels.validate(preset)?;
    }
    if overlay.is_some() != video.overlay.is_some() || overlay == Some(src) || overlay == Some(dst)
    {
        bail!("an inset needs a different, resolved video clip");
    }
    // The desktop reserves its name with create_new. Never overwrite an existing clip or
    // follow a link when called directly, including on an error path that removes a partial.
    if src == dst
        || dst
            .symlink_metadata()
            .is_ok_and(|m| !m.is_file() || m.len() != 0)
    {
        bail!("an export needs a new destination file");
    }
    let describe = format!("the {} export of {}", preset.as_str(), src.display());
    let retime = preset != ExportPreset::Gif && video.speed != 100;
    let mut options = CLIP_INPUT.to_vec();
    if retime {
        options.extend(["-show_entries", "chapter=start_time:chapter_tags=title"]);
    }
    let report = MediaInfo::probe_report(bin, src, &options)
        .with_context(|| format!("{describe} could not read the source tracks"))?;
    let streams = StreamLayout::from_ffprobe_json(&report)?;
    let info = MediaInfo::from_ffprobe_json(&report)?;
    // Base fades and chapters on the current media, even after a recovered clip
    // replaced an incomplete recording in the index.
    let duration_ms = if info.duration_ms > 0 {
        info.duration_ms
    } else {
        duration_ms
    };
    let chapters = if retime {
        video.retime_chapters(&report, duration_ms)?
    } else {
        None
    };
    let frame = info.video.context("this clip has no video")?;
    let size = (frame.width, frame.height);
    if size.0 == 0 || size.1 == 0 {
        bail!("this clip has no usable frame size");
    }

    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args(["-v", "error", "-nostdin", "-y"])
        .args(CLIP_INPUT)
        .arg("-i")
        .arg(src);
    if let Some(path) = overlay {
        cmd.args(CLIP_INPUT).arg("-i").arg(path);
    }
    // Never let FFmpeg borrow chapters from an inset when the main clip has none.
    // Retime via an in-memory metadata input, leaving the library files untouched.
    let chapter_input = if chapters.is_some() {
        cmd.args([
            "-f",
            "ffmetadata",
            "-protocol_whitelist",
            "pipe",
            "-i",
            "pipe:0",
        ]);
        if overlay.is_some() {
            "2"
        } else {
            "1"
        }
    } else {
        "0"
    };
    cmd.args(["-map_chapters", chapter_input]);
    let filters = video.video_filters(preset, duration_ms, Some(size));
    if overlay.is_some() {
        // Only the inset's video participates in the graph. Every audio map uses input 0.
        cmd.arg("-filter_complex")
            .arg(format!("{filters}[picture]"))
            .args(["-map", "[picture]"]);
    } else {
        cmd.args(["-map", "0:v:0"]);
        if !filters.is_empty() {
            cmd.arg("-vf").arg(&filters);
        }
    }
    if preset != ExportPreset::Gif {
        if audio.is_some_and(ExportAudioMix::silent) {
            cmd.arg("-an");
        } else {
            // No track indices or layout supplied by the UI are trusted at export time.
            map_export_audio(
                &mut cmd,
                preset,
                streams.labelled_audio_layout(),
                streams.audio_count(),
                audio,
                video.audio_filters(duration_ms),
            )?;
        }
    }
    // The pinned LGPL Windows build has OpenH264 and no libx264.
    let x264 = !filters.is_empty()
        && preset != ExportPreset::Gif
        && crate::smoke_test_encoder(bin, "libx264").is_ok();
    cmd.args(codec_arguments(preset, x264, !filters.is_empty()))
        .arg(dst);
    // A timeout returns through here too: the kill leaves a truncated file at `dst`, which is
    // removed like the one a failed exit leaves.
    let budget = export_budget(duration_ms.max(video.output_ms(duration_ms)));
    crate::edit::with_output(dst, || {
        let out = match chapters {
            Some(bytes) => run_with_stdin(cmd, bytes, budget),
            None => run_with_timeout(cmd, budget),
        }
        .with_context(|| format!("running {describe}"))?;
        if !out.status.success() {
            bail!(
                "{describe} failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    })
}

/// Map at most one audio stream. Exclude a muted track entirely so it can never be
/// recovered from a second stream or from the clip's pre-existing mix.
fn map_export_audio(
    cmd: &mut Command,
    preset: ExportPreset,
    layout: Option<AudioLayout>,
    count: usize,
    requested: Option<ExportAudioMix>,
    mut effects: Vec<String>,
) -> Result<()> {
    if count == 0 {
        if requested.is_some() {
            bail!("this clip has no audio");
        }
        cmd.arg("-an");
        return Ok(());
    }

    // A single stream can be attenuated without assigning it a role. An
    // unrecognized multi-track file may only use its first (default) track.
    let layout = match layout {
        _ if count == 1 => AudioLayout::Game,
        Some(layout) => layout,
        None if requested.is_none() => AudioLayout::Game,
        None => bail!("cannot identify the source audio tracks"),
    };
    let levels = requested.unwrap_or(ExportAudioMix {
        game: 100,
        mic: if layout.has_mic() || count == 1 {
            100
        } else {
            0
        },
        application: layout.has_application().then_some(100),
    });
    if count == 1 && levels.game != levels.mic {
        bail!("this clip has one audio track and cannot isolate the microphone");
    }
    if levels.application.is_some() != layout.has_application()
        || (count > 1 && !layout.has_mic() && levels.mic != 0)
    {
        bail!("the audio tracks changed. Reopen this clip before adjusting levels");
    }

    // Build the mix from isolated tracks. A pre-existing mix is usable only at
    // full volume for every source, otherwise it could reintroduce a muted voice.
    let first = usize::from(layout.has_mix());
    let mut tracks = vec![(first, levels.game)];
    if layout.has_mic() {
        tracks.push((first + 1, levels.mic));
    }
    if let Some(level) = levels.application {
        tracks.push((first + tracks.len(), level));
    }
    if layout.has_mix() && tracks.iter().all(|&(_, gain)| gain == 100) {
        tracks = vec![(0, 100)];
    }
    tracks.retain(|&(_, gain)| gain != 0);
    if let [(index, gain)] = tracks.as_slice() {
        cmd.arg("-map").arg(format!("0:a:{index}"));
        if *gain != 100 {
            effects.insert(0, format!("volume={gain}/100"));
        }
        if !effects.is_empty() {
            cmd.arg("-af").arg(effects.join(","));
        } else if preset == ExportPreset::Original {
            cmd.args(["-c:a", "copy"]);
            return Ok(());
        }
    } else {
        let mut filter = String::new();
        let mut inputs = String::new();
        for (index, gain) in &tracks {
            filter.push_str(&format!("[0:a:{index}]volume={gain}/100[a{index}];"));
            inputs.push_str(&format!("[a{index}]"));
        }
        effects.insert(
            0,
            format!(
                "{inputs}amix=inputs={}:duration=longest:normalize=0",
                tracks.len()
            ),
        );
        filter.push_str(&effects.join(","));
        filter.push_str("[mix]");
        cmd.arg("-filter_complex")
            .arg(filter)
            .args(["-map", "[mix]"]);
    }
    if preset == ExportPreset::Original {
        cmd.args(["-c:a", "aac", "-b:a", "192k"]);
    }
    Ok(())
}

fn codec_arguments(preset: ExportPreset, x264: bool, encode: bool) -> Vec<&'static str> {
    let (quality, bitrate, audio_bitrate) = match preset {
        ExportPreset::Original if !encode => {
            return vec!["-c:v", "copy", "-movflags", "+faststart"]
        }
        ExportPreset::Original => ("18", "20M", None),
        ExportPreset::Discord => ("26", "3M", Some("96k")),
        ExportPreset::Vertical => ("23", "6M", Some("128k")),
        ExportPreset::Gif => return vec!["-an", "-loop", "0"],
    };
    let mut args = vec!["-c:v"];
    if x264 {
        args.extend(["libx264", "-preset", "medium", "-crf", quality]);
    } else {
        // OpenH264 uses a target bitrate and does not accept x264's preset and CRF.
        args.extend(["libopenh264", "-b:v", bitrate]);
    }
    args.extend(["-pix_fmt", "yuv420p"]);
    if let Some(rate) = audio_bitrate {
        args.extend(["-c:a", "aac", "-b:a", rate]);
    }
    args.extend(["-movflags", "+faststart"]);
    args
}

/// The standard preset flags on a host with libx264, excluding source-specific track maps.
pub fn export_arguments(preset: ExportPreset) -> Vec<String> {
    let filters = ExportVideoEdits::default().video_filters(preset, 0, None);
    let mut args = Vec::new();
    if !filters.is_empty() {
        args.extend(["-vf".to_owned(), filters]);
    }
    args.extend(
        codec_arguments(preset, true, preset != ExportPreset::Original)
            .into_iter()
            .map(str::to_string),
    );
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_preset_round_trips_through_its_wire_name() {
        for preset in ExportPreset::ALL {
            assert_eq!(ExportPreset::parse(preset.as_str()), Some(preset));
            assert!(!preset.label().is_empty());
        }
        assert_eq!(ExportPreset::parse("ultrawide"), None);
        assert_eq!(ExportPreset::parse(""), None);
        assert_eq!(ExportPreset::Original.extension(), "mp4");
        assert_eq!(ExportPreset::Discord.extension(), "mp4");
        assert_eq!(ExportPreset::Vertical.extension(), "mp4");
        assert_eq!(ExportPreset::Gif.extension(), "gif");
    }

    #[test]
    fn the_export_budget_grows_with_the_media_and_has_a_floor() {
        // Short clip: the floor, not a budget derived from a few hundred milliseconds.
        assert!(export_budget(0) >= COPY_FLOOR);
        assert!(export_budget(1_000) >= COPY_FLOOR);
        // A long clip gets more, not the same ceiling.
        assert!(export_budget(600_000) > export_budget(60_000));
        assert_eq!(
            export_budget(600_000),
            Duration::from_secs(1_800) + COPY_FLOOR
        );
    }

    #[test]
    fn only_original_copies_the_video() {
        for preset in ExportPreset::ALL {
            let args = export_arguments(preset).join(" ");
            assert!(!args.contains("-c copy"), "{:?} copies: {args}", preset);
            assert_eq!(
                args.contains("-c:v copy"),
                preset == ExportPreset::Original,
                "{args}"
            );
        }
        // The two video presets name h264 explicitly; the GIF lets the extension choose the gif
        // encoder, and its palette filter is what makes it an encode rather than a re-mux.
        for preset in [ExportPreset::Discord, ExportPreset::Vertical] {
            assert!(
                export_arguments(preset).join(" ").contains("-c:v libx264"),
                "{:?} does not name an encoder",
                preset
            );
            let lgpl = codec_arguments(preset, false, true).join(" ");
            assert!(lgpl.contains("-c:v libopenh264 -b:v"), "{lgpl}");
            assert!(
                !lgpl.contains("-crf") && !lgpl.contains("-preset"),
                "{lgpl}"
            );
        }
        let gif = export_arguments(ExportPreset::Gif).join(" ");
        assert!(gif.contains("palettegen=stats_mode=single"), "{gif}");
        assert!(gif.contains("paletteuse=new=1"), "{gif}");
        // A GIF cannot carry audio, so it must drop it rather than fail on a missing codec.
        assert!(gif.contains("-an"), "{gif}");
    }

    #[test]
    fn invalid_or_incomplete_level_selections_are_rejected() {
        for json in [
            r#"{"game":100}"#,
            r#"{"game":-1,"mic":0}"#,
            r#"{"game":0.5,"mic":0}"#,
            r#"{"game":100,"mic":100,"mute":true}"#,
        ] {
            assert!(serde_json::from_str::<ExportAudioMix>(json).is_err());
        }
        for levels in [
            ExportAudioMix {
                game: 101,
                mic: 0,
                application: None,
            },
            ExportAudioMix {
                game: 0,
                mic: 101,
                application: None,
            },
        ] {
            assert!(levels.validate(ExportPreset::Original).is_err());
        }
        assert!(ExportAudioMix {
            game: 1,
            mic: 0,
            application: None
        }
        .validate(ExportPreset::Gif)
        .is_err());
    }
}
