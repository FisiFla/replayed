//! Video edits are a small typed vocabulary. No path, expression or filter text comes
//! from the window. An inset clip is resolved and checked separately by the desktop.

use super::ExportPreset;
use anyhow::{bail, Context, Result};
use serde::Deserialize;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Look {
    #[default]
    Natural,
    Vivid,
    Mono,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PictureInPicture {
    pub clip_id: i64,
    /// The library row's creation timestamp, distinct from its media timeline.
    pub created_at_ms: i64,
    pub corner: Corner,
    /// Maximum width as a percentage of the rendered frame.
    pub width: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExportVideoEdits {
    /// Percent of the original scale. 100 fills the frame without extra cropping.
    pub zoom: u16,
    /// Percent of the available travel on each axis, from left/top to right/bottom.
    pub pan_x: u8,
    pub pan_y: u8,
    /// Playback speed in percent. 100 preserves the original timing.
    pub speed: u16,
    pub look: Look,
    /// Fade in and out in output time, capped at half of the exported duration.
    pub fade_ms: u16,
    pub overlay: Option<PictureInPicture>,
}

impl Default for ExportVideoEdits {
    fn default() -> Self {
        Self {
            zoom: 100,
            pan_x: 50,
            pan_y: 50,
            speed: 100,
            look: Look::Natural,
            fade_ms: 0,
            overlay: None,
        }
    }
}

impl ExportVideoEdits {
    pub fn validate(self) -> Result<()> {
        if !(100..=300).contains(&self.zoom) || self.pan_x > 100 || self.pan_y > 100 {
            bail!("zoom must be 100–300% and framing must be 0–100%");
        }
        if !(50..=200).contains(&self.speed) {
            bail!("speed must be 50–200%");
        }
        if self.fade_ms > 2_000 {
            bail!("fades must be at most two seconds");
        }
        if let Some(inset) = self.overlay {
            if inset.clip_id <= 0 || inset.created_at_ms < 0 || !(10..=45).contains(&inset.width) {
                bail!("choose a library clip and an inset width of 10–45%");
            }
        }
        Ok(())
    }

    pub fn output_ms(self, duration_ms: u64) -> u64 {
        duration_ms.saturating_mul(100) / u64::from(self.speed.max(1))
    }

    /// Rebuild the MP4 chapter track on the new clock. Only the original start
    /// and title are carried over, using the same escaping as the sequence editor.
    pub(super) fn retime_chapters(self, report: &str, duration_ms: u64) -> Result<Option<Vec<u8>>> {
        #[derive(Deserialize)]
        struct Report {
            chapters: Vec<Mark>,
        }
        #[derive(Deserialize)]
        struct Mark {
            start_time: String,
            #[serde(default)]
            tags: std::collections::BTreeMap<String, String>,
        }
        let source: Report = serde_json::from_str(report)?;
        if source.chapters.is_empty() {
            return Ok(None);
        }
        let mut chapters = Vec::with_capacity(source.chapters.len());
        for mut mark in source.chapters {
            let time = mark
                .start_time
                .parse::<f64>()
                .context("reading chapter time")?;
            if !time.is_finite() {
                bail!("invalid chapter time");
            }
            chapters.push(crate::edit::Chapter {
                start_ms: (time * 100_000.0 / f64::from(self.speed)).round() as u64,
                title: mark.tags.remove("title").unwrap_or_default(),
            });
        }
        chapters.sort_by_key(|chapter| chapter.start_ms);
        chapters.dedup_by_key(|chapter| chapter.start_ms);
        Ok(Some(
            crate::edit::ffmetadata(&chapters, self.output_ms(duration_ms)).into_bytes(),
        ))
    }

    fn fades(self, duration_ms: u64, prefix: &str) -> Option<String> {
        let duration = self.output_ms(duration_ms);
        let fade = u64::from(self.fade_ms).min(duration / 2);
        (fade > 0).then(|| {
            let start = duration - fade;
            format!("{prefix}fade=in:d={fade}ms,{prefix}fade=out:st={start}ms:d={fade}ms")
        })
    }

    pub(super) fn audio_filters(self, duration_ms: u64) -> Vec<String> {
        let mut filters = Vec::new();
        if self.speed != 100 {
            // atempo retimes samples without changing pitch but keeps the initial
            // offset. Scale just that offset on the same clock as the picture.
            filters.push(format!("atempo={:.2}", f64::from(self.speed) / 100.0));
            filters.push(format!("asetpts=PTS-STARTPTS+STARTPTS*100/{}", self.speed));
        }
        filters.extend(self.fades(duration_ms, "a"));
        filters
    }

    /// The composition uses the source clock. Change speed only after combining the two
    /// pictures, so the inset exits at its own end even on a slow-motion export.
    pub(super) fn video_filters(
        self,
        preset: ExportPreset,
        duration_ms: u64,
        source: Option<(u32, u32)>,
    ) -> String {
        let mut filters = Vec::new();
        let vertical = preset == ExportPreset::Vertical;
        if self.zoom != 100 || vertical {
            let (w, h) = if vertical {
                ("min(iw,ih*9/16)", "min(ih,iw*16/9)")
            } else {
                ("iw", "ih")
            };
            // Even crop dimensions keep 4:2:0 samples aligned.
            let (zoom, x, y) = (self.zoom, self.pan_x, self.pan_y);
            filters.push(format!(
                "crop='trunc({w}*50/{zoom})*2':'trunc({h}*50/{zoom})*2':(iw-ow)*{x}/100:(ih-oh)*{y}/100"
            ));
        }
        let size = source.map(|(w, h)| match preset {
            ExportPreset::Original => (w, h),
            ExportPreset::Vertical => (1080, 1920),
            ExportPreset::Discord => {
                let ratio = (1280.0 / f64::from(w)).min(720.0 / f64::from(h)).min(1.0);
                let scaled = |n| (f64::from(n) * ratio / 2.0).floor() as u32 * 2;
                (scaled(w), scaled(h))
            }
            ExportPreset::Gif => (480, (480.0 * f64::from(h) / f64::from(w)).round() as u32),
        });
        match (preset, size) {
            (_, Some((w, h))) if self.zoom > 100 => {
                filters.push(format!("scale={w}:{h}:flags=lanczos,setsar=1"));
            }
            (ExportPreset::Discord, _) => filters.push(
                "scale='min(iw,1280)':'min(ih,720)':force_original_aspect_ratio=decrease:force_divisible_by=2:flags=lanczos".into(),
            ),
            (ExportPreset::Vertical, _) => filters.push("scale=1080:1920:flags=lanczos,setsar=1".into()),
            (ExportPreset::Gif, _) => filters.push("scale=480:-1:flags=lanczos".into()),
            _ => {}
        }
        match self.look {
            Look::Natural => {}
            Look::Mono => filters.push("hue=s=0".into()),
            Look::Vivid => filters.push("hue=s=1.35".into()),
        }
        if let (Some(inset), Some((w, h))) = (self.overlay, size) {
            // Fit tall videos too. Both scale bounds and margins mirror the muted preview.
            let width = (w.saturating_mul(u32::from(inset.width)) / 100).max(2);
            let height = (h.saturating_mul(45) / 100).max(2);
            let x = match inset.corner {
                Corner::TopLeft | Corner::BottomLeft => "W*0.03",
                Corner::TopRight | Corner::BottomRight => "W*0.97-w",
            };
            let y = match inset.corner {
                Corner::TopLeft | Corner::TopRight => "H*0.03",
                Corner::BottomLeft | Corner::BottomRight => "H*0.97-h",
            };
            let base = if filters.is_empty() {
                "null".into()
            } else {
                filters.join(",")
            };
            filters = vec![format!(
                "[0:v:0]{base}[base];[1:v:0]setpts=PTS-STARTPTS,scale={width}:{height}:force_original_aspect_ratio=decrease:force_divisible_by=2,setsar=1[inset];[base][inset]overlay=x={x}:y={y}:eof_action=pass:repeatlast=0"
            )];
        }
        if self.speed != 100 {
            filters.push(format!("setpts=PTS*100/{}", self.speed));
        }
        filters.extend(self.fades(duration_ms, ""));
        if preset == ExportPreset::Gif {
            // A whole-video palette arrives only at EOF and buffers the other branch's
            // decoded frames until then. Generate and consume one palette per frame.
            filters.push(
                "fps=15,split[a][b];[a]palettegen=stats_mode=single[p];[b][p]paletteuse=new=1"
                    .into(),
            );
        }
        filters.join(",")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_bounded_controls_and_library_ids_cross_the_wire() {
        let wire = json!({
            "zoom": 100, "pan_x": 50, "pan_y": 50, "speed": 100,
            "look": "natural", "fade_ms": 0, "overlay": null,
        });
        let read = |value| serde_json::from_value::<ExportVideoEdits>(value);
        assert_eq!(read(wire.clone()).unwrap(), ExportVideoEdits::default());
        for (field, value) in [
            ("zoom", json!(99)),
            ("zoom", json!(301)),
            ("pan_x", json!(101)),
            ("pan_y", json!(-1)),
            ("speed", json!(0)),
            ("speed", json!(201)),
            ("speed", json!(100.5)),
            ("fade_ms", json!(2001)),
            ("look", json!("movie=x")),
            ("filter", json!("null")),
            (
                "overlay",
                json!({"clip_id": 3, "created_at_ms": 1,
                "width": 20, "corner": "top_left", "path": "other.mp4"}),
            ),
            (
                "overlay",
                json!({"clip_id": 0, "created_at_ms": 1, "width": 20, "corner": "top_left"}),
            ),
            (
                "overlay",
                json!({"clip_id": 3, "created_at_ms": 1, "width": 46, "corner": "top_left"}),
            ),
            (
                "overlay",
                json!({"clip_id": 3, "width": 20, "corner": "top_left"}),
            ),
            (
                "overlay",
                json!({"clip_id": 3, "created_at_ms": -1, "width": 20, "corner": "top_left"}),
            ),
        ] {
            let mut bad = wire.clone();
            bad[field] = value;
            assert!(
                !read(bad.clone()).is_ok_and(|edits| edits.validate().is_ok()),
                "{bad}"
            );
        }
    }
}
