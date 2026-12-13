//! Export presets and optional game, microphone and application mixing.
//!
//! Original copies the video packets. Changing the frame size or producing a GIF requires a
//! video encode. Each MP4 carries at most one audio track, even when the source has four.
//!
//! Every preset writes a **new file beside the clip** and leaves the original alone. Nothing is
//! indexed: an export is an artefact meant to be uploaded, not another entry in the library, and
//! indexing it would put a derived copy of the footage under the storage policy's cap.
//!
//! The size in a label is a target. A hard byte cap (`-fs`) truncates the file mid-frame.

use crate::binaries::{run_with_timeout, FfmpegBinaries};
use crate::edit::COPY_FLOOR;
use crate::AudioLayout;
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
    /// Keep every video packet and the original resolution.
    Original,
    /// Small enough to paste into a chat: 720p at a quality-based rate, h264 + AAC.
    Discord,
    /// 9:16, cropped from the centre: what a phone-shaped feed shows. Horizontal clips lose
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
            ExportPreset::Discord => "Discord (720p, small)",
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
    let streams = crate::stream_layout(bin, src)?;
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
    if let Some(levels) = audio {
        levels.validate(preset)?;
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
    // The pinned LGPL Windows build has OpenH264 and no libx264. Keep x264 settings where
    // it runs. This selection only affects resized exports.
    let x264 = matches!(preset, ExportPreset::Discord | ExportPreset::Vertical)
        && crate::smoke_test_encoder(bin, "libx264").is_ok();
    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args(["-v", "error", "-y", "-i"])
        .arg(src)
        .args(["-map", "0:v:0"]);
    if preset != ExportPreset::Gif {
        if audio.is_some_and(ExportAudioMix::silent) {
            cmd.arg("-an");
        } else {
            // No track indices or layout supplied by the UI are trusted at export time.
            let streams = crate::stream_layout(bin, src)
                .with_context(|| format!("{describe} could not read the source's audio tracks"))?;
            map_export_audio(
                &mut cmd,
                preset,
                streams.labelled_audio_layout(),
                streams.audio_count(),
                audio,
            )?;
        }
    }
    cmd.args(preset_arguments(preset, x264)).arg(dst);
    // A timeout returns through here too: the kill leaves a truncated file at `dst`, which is
    // removed like the one a failed exit leaves.
    let out = run_with_timeout(cmd, export_budget(duration_ms)).map_err(|e| {
        crate::edit::remove_partial(dst);
        e.context(format!("running {describe}"))
    })?;
    if !out.status.success() {
        // A partial export is not a file to hand anyone; removing it keeps a failed attempt from
        // looking like a result.
        crate::edit::remove_partial(dst);
        bail!(
            "{describe} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    if !dst
        .symlink_metadata()
        .is_ok_and(|m| m.is_file() && m.len() > 0)
    {
        bail!("{describe} produced no usable output at {}", dst.display());
    }
    Ok(())
}

/// Map at most one audio stream. Exclude a muted track entirely so it can never be
/// recovered from a second stream or from the clip's pre-existing mix.
fn map_export_audio(
    cmd: &mut Command,
    preset: ExportPreset,
    layout: Option<AudioLayout>,
    count: usize,
    requested: Option<ExportAudioMix>,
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
            cmd.arg("-af").arg(format!("volume={gain}/100"));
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
        filter.push_str(&format!(
            "{inputs}amix=inputs={}:duration=longest:normalize=0[mix]",
            tracks.len()
        ));
        cmd.arg("-filter_complex")
            .arg(filter)
            .args(["-map", "[mix]"]);
    }
    if preset == ExportPreset::Original {
        cmd.args(["-c:a", "aac", "-b:a", "192k"]);
    }
    Ok(())
}

fn preset_arguments(preset: ExportPreset, x264: bool) -> Vec<&'static str> {
    const GIF_FILTER: &str =
        "fps=15,scale=480:-1:flags=lanczos,split[a][b];[a]palettegen[p];[b][p]paletteuse";
    let (filter, quality, bitrate, audio_bitrate) = match preset {
        ExportPreset::Original => return vec!["-c:v", "copy", "-movflags", "+faststart"],
        ExportPreset::Discord => (
            "scale='min(iw,1280)':'min(ih,720)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos",
            "26", "3M", "96k",
        ),
        ExportPreset::Vertical => (
            "crop='trunc(min(iw,ih*9/16)/2)*2':'trunc(min(ih,iw*16/9)/2)*2',scale=1080:1920:flags=lanczos,setsar=1",
            "23",
            "6M",
            "128k",
        ),
        ExportPreset::Gif => return vec!["-vf", GIF_FILTER, "-an", "-loop", "0"],
    };
    let mut args = vec!["-vf", filter, "-c:v"];
    if x264 {
        args.extend(["libx264", "-preset", "medium", "-crf", quality]);
    } else {
        // OpenH264 uses a target bitrate and does not accept x264's preset and CRF.
        args.extend(["libopenh264", "-b:v", bitrate]);
    }
    args.extend([
        "-pix_fmt",
        "yuv420p",
        "-c:a",
        "aac",
        "-b:a",
        audio_bitrate,
        "-movflags",
        "+faststart",
    ]);
    args
}

/// The standard preset flags on a host with libx264, excluding source-specific track maps.
pub fn export_arguments(preset: ExportPreset) -> Vec<String> {
    preset_arguments(preset, true)
        .into_iter()
        .map(str::to_string)
        .collect()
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
            let lgpl = preset_arguments(preset, false).join(" ");
            assert!(lgpl.contains("-c:v libopenh264 -b:v"), "{lgpl}");
            assert!(
                !lgpl.contains("-crf") && !lgpl.contains("-preset"),
                "{lgpl}"
            );
        }
        let gif = export_arguments(ExportPreset::Gif).join(" ");
        assert!(gif.contains("palettegen"), "{gif}");
        assert!(gif.contains("paletteuse"), "{gif}");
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
