//! Lossless media edits, with optional audio mixing or level changes.

pub use crate::audio::{APPLICATION_TITLE, GAME_AUDIO_TITLE, MICROPHONE_TITLE, MIX_TITLE};
use crate::AudioLayout;

use crate::binaries::{run_with_stdin, run_with_timeout, FfmpegBinaries};
use crate::probe::{stream_layout, StreamLayout, CLIP_INPUT, PROBE_FIELDS};
use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const EDIT_TIMEOUT: Duration = Duration::from_secs(60);

// Only our generated list requires the concat demuxer. Its absolute paths
// require safe=0, so restrict the protocol and each segment's format too.
const CONCAT_INPUT: [&str; 8] = [
    "-protocol_whitelist",
    "file",
    "-format_whitelist",
    "concat,mov,matroska",
    "-f",
    "concat",
    "-safe",
    "0",
];

/// The floor a lossless copy is given, on top of the time its own size implies.
pub const COPY_FLOOR: Duration = Duration::from_secs(60);

/// The throughput the size-derived part of a copy's budget assumes, in bytes/second.
///
/// A stream copy is I/O bound, so wall time scales with the bytes moved, not the media
/// duration. A fixed budget is wrong both ways: too generous for a 30-second clip, far too
/// small for a multi-gigabyte session, and the latter hurts because the copy fails only after
/// doing all the work.
///
/// Deliberately pessimistic (10 MB/s): too large costs a hung ffmpeg the caller kills, too
/// small costs a concatenation that fails after the work. A slow spinning disk clears it.
pub const COPY_MIN_BYTES_PER_SEC: u64 = 10_000_000;

/// Wall-clock budget for copying `bytes` with `-c copy`.
pub fn copy_budget(bytes: u64) -> Duration {
    // Saturating, because a budget that cannot be represented is a budget that runs out rather
    // than a panic in the middle of a copy that has already done its work.
    Duration::from_secs(bytes / COPY_MIN_BYTES_PER_SEC.max(1)).saturating_add(COPY_FLOOR)
}

/// Remux without re-encoding, moving the index to the front for fast seeking.
///
/// The budget is derived from the source's size ([`copy_budget`]) like every other copy: a
/// fixed one is far too small for a multi-gigabyte file and the copy fails only after doing the
/// work.
pub fn remux_lossless(bin: &FfmpegBinaries, src: &Path, dst: &Path) -> Result<()> {
    let audio = stream_layout(bin, src)?.audio_layout()?;
    remux_file_lossless_titled(bin, src, dst, audio)
}

/// Trim `[start_ms, end_ms)` with `-c copy`. Cuts snap to the nearest preceding keyframe,
/// inherent to stream copy.
///
/// Every video and audio stream of `src` is kept (`-map 0:v -map 0:a?`) and the audio tracks are
/// re-named from [`AudioLayout::titles`]. Without a `-map`, ffmpeg's default stream selection keeps
/// exactly one audio stream, so trimming a clip or session recorded with a microphone silently
/// dropped the microphone track with exit status 0, and a `-c copy` carries no per-stream names,
/// so the surviving track came out anonymous. Both are what the concatenation and the remuxes
/// already guard against ([`concat_lossless`], [`remux_file_lossless_titled`]).
///
/// The map is `0:v`/`0:a` rather than a bare `-map 0` on purpose: a clip that has had chapters
/// added carries a `data` stream (the MP4 muxer's chapter text track), and `-map 0` would copy
/// that track *and* regenerate it from the copied chapters, so each trim of a chaptered clip
/// would gain a second one. The chapters themselves are carried and shifted by ffmpeg regardless.
///
/// The audio map is optional (`?`) and the video map is not. A recording with audio turned off
/// has no audio stream, and ffmpeg refuses a map that matches nothing, so a required `0:a` made
/// every such clip untrimmable. A clip with no video is not a clip, and failing on it is right.
///
/// The budget scales with the size of `src` ([`copy_budget`]), not a fixed minute: a long
/// session on a busy disk takes longer than that, and the copy then fails only after doing the
/// work. A failed or timed-out trim removes its partial output, so no half-written `.mp4`
/// sits in the library with no row naming it.
pub fn trim_lossless(
    bin: &FfmpegBinaries,
    src: &Path,
    dst: &Path,
    start_ms: u64,
    end_ms: u64,
) -> Result<()> {
    trim(bin, src, dst, start_ms, end_ms, false)
}

/// Extract a playable clip from a session, copying all recorded tracks and
/// adding a playback mix only if the originals are separate.
pub fn trim_clip_lossless(
    bin: &FfmpegBinaries,
    src: &Path,
    dst: &Path,
    start_ms: u64,
    end_ms: u64,
) -> Result<()> {
    trim(bin, src, dst, start_ms, end_ms, true)
}

fn trim(
    bin: &FfmpegBinaries,
    src: &Path,
    dst: &Path,
    start_ms: u64,
    end_ms: u64,
    clip: bool,
) -> Result<()> {
    if end_ms <= start_ms {
        bail!("trim range is empty: start={start_ms}ms end={end_ms}ms");
    }
    let audio = stream_layout(bin, src)?.audio_layout()?;
    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args(["-v", "error", "-y", "-ss"])
        .arg(format!("{:.3}", start_ms as f64 / 1000.0))
        .args(CLIP_INPUT)
        .arg("-i")
        .arg(src)
        .arg("-t")
        .arg(format!("{:.3}", (end_ms - start_ms) as f64 / 1000.0));
    if clip {
        map_clip_streams(&mut cmd, audio);
    } else {
        map_originals(&mut cmd, audio);
    }
    cmd.args(["-movflags", "+faststart"]).arg(dst);
    expect_success(cmd, "trim", dst, copy_budget(file_len(src)))
}

/// Single-frame JPEG at `at_ms`, for timelines. The output must be new.
pub fn thumbnail(bin: &FfmpegBinaries, src: &Path, at_ms: u64, dst: &Path) -> Result<()> {
    std::fs::File::create_new(dst).with_context(|| format!("claiming {}", dst.display()))?;
    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args(["-v", "error", "-y", "-ss"])
        .arg(format!("{:.3}", at_ms as f64 / 1000.0))
        .args(CLIP_INPUT)
        .arg("-i")
        .arg(src)
        .args(["-frames:v", "1", "-q:v", "4", "-update", "1"])
        .arg(dst);
    expect_success(cmd, "thumbnail", dst, EDIT_TIMEOUT)
}

/// Write one captured frame as a PNG.
///
/// A screenshot is the one media operation that does not involve the encoder at all: the frame is
/// already pixels, and the only question is what container they go in. PNG, because it is lossless
/// — a screenshot of a scoreboard should not have JPEG ringing on the text — and because every
/// image viewer and chat client opens it.
///
/// `bgra` is the frame exactly as the capture delivered it: `width * height * 4` bytes, BGRA,
/// top-down. The size is checked here rather than left to ffmpeg, which would read a short buffer
/// as a truncated image and exit 0.
pub fn screenshot_png(
    bin: &FfmpegBinaries,
    width: u32,
    height: u32,
    bgra: &[u8],
    dst: &Path,
) -> Result<()> {
    if width == 0 || height == 0 {
        bail!("a screenshot needs a non-empty frame, got {width}x{height}");
    }
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| anyhow::anyhow!("{width}x{height} BGRA does not fit in a buffer"))?;
    if bgra.len() != expected {
        bail!(
            "the frame is {} bytes but a {width}x{height} BGRA frame is {expected}: refusing to \
             write a truncated screenshot",
            bgra.len()
        );
    }
    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args([
        "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "bgra", "-s",
    ])
    .arg(format!("{width}x{height}"))
    .args(["-i", "pipe:0", "-frames:v", "1"])
    .arg(dst);
    with_output(dst, || {
        let out = crate::binaries::run_with_stdin(cmd, bgra.to_vec(), EDIT_TIMEOUT)?;
        if !out.status.success() {
            bail!(
                "writing the screenshot {} failed: {}",
                dst.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        Ok(())
    })
}

/// Concatenate segments into one file with `-c copy`.
///
/// Every segment must share identical codec parameters, which they do since they come from one
/// encoder invocation.
///
/// `-map 0` is what keeps this correct. Without a `-map`, ffmpeg's default stream selection
/// keeps exactly one audio stream: concatenating segments with 1 video + 2 audio streams
/// produced a 2-stream file, silently dropping the microphone track with exit status 0
/// (measured on ffmpeg 9.0.2).
pub fn concat_lossless(bin: &FfmpegBinaries, list_file: &Path, dst: &Path) -> Result<()> {
    let mut cmd = crate::sidecar_command(&bin.ffprobe);
    cmd.args(["-v", "error", "-show_entries", PROBE_FIELDS, "-of", "json"])
        .args(CONCAT_INPUT)
        .arg("-i")
        .arg(list_file);
    let probe = run_with_timeout(cmd, EDIT_TIMEOUT)?;
    if !probe.status.success() {
        bail!(
            "reading the concatenation failed: {}",
            String::from_utf8_lossy(&probe.stderr).trim()
        );
    }
    let layout = StreamLayout::from_ffprobe_json(&String::from_utf8_lossy(&probe.stdout))?;
    concat_lossless_sized(bin, list_file, dst, 0, layout.audio_layout()?)
}

/// Remux a fragmented-MP4 byte stream into an ordinary clip file with `-c copy`.
///
/// This is how a clip is saved out of an in-memory ring. The footage has only been in RAM, and
/// the file written here, named by the caller, is the only thing that touches the disk during
/// the whole buffer-and-save cycle.
///
/// `-i pipe:0` on purpose: spilling the stream to a temp file and remuxing that would
/// reintroduce the scratch churn this path exists to remove, at the moment the user is waiting.
/// [`run_with_stdin`] writes the bytes on its own thread, as the encoder does: a pipe buffer is
/// 64KiB here and as little as 4KiB for a Windows anonymous pipe, so a blocking write on this
/// thread could stall before the deadline bounding it ever ran.
///
/// The audio tracks are re-named from [`AudioLayout::titles`], since a `-c copy` to a file carries no
/// per-stream metadata and the clip's tracks would otherwise be anonymous. A clip with a
/// microphone also gets the mix of [`map_clip_streams`]; the video and the recorded tracks stay
/// copies.
pub fn remux_stream_lossless(
    bin: &FfmpegBinaries,
    bytes: Vec<u8>,
    dst: &Path,
    audio: AudioLayout,
) -> Result<()> {
    if bytes.is_empty() {
        bail!("refusing to remux an empty stream: there is no footage to write");
    }
    // The budget is derived from the bytes being moved, like the concat's: the same copy, from a
    // pipe.
    let budget = copy_budget(bytes.len() as u64);
    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args([
        "-v",
        "error",
        "-y",
        "-protocol_whitelist",
        "pipe",
        "-f",
        "mov",
        "-i",
        "pipe:0",
    ]);
    map_clip_streams(&mut cmd, audio);
    cmd.args(["-movflags", "+faststart"]).arg(dst);

    // A failed or timed-out save removes its partial file: `index_new_clip` is never reached, so
    // nothing would name it, and it would sit in the library's directory using disk the cap does
    // not count.
    let out = run_with_stdin(cmd, bytes, budget).inspect_err(|_| remove_partial(dst))?;
    if !out.status.success() {
        remove_partial(dst);
        bail!(
            "remuxing the in-memory stream into {} failed: {}",
            dst.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    if !dst.is_file() {
        bail!(
            "remuxing the in-memory stream reported success but {} does not exist",
            dst.display()
        );
    }
    Ok(())
}

/// Remux a fragmented MP4 *file* into an ordinary seekable one, without re-encoding.
///
/// The file twin of [`remux_stream_lossless`]: a session recorded off the replay buffer's encoder is
/// written as the fragments arrive, so it is a file by the time it is finished. The audio tracks are
/// re-named from [`AudioLayout::titles`] for the same reason (`-c copy` carries no per-stream names), and
/// the budget is derived from the file's size like a concatenation's.
pub fn remux_file_lossless_titled(
    bin: &FfmpegBinaries,
    src: &Path,
    dst: &Path,
    audio: AudioLayout,
) -> Result<()> {
    let bytes = src
        .metadata()
        .with_context(|| format!("statting {}", src.display()))?
        .len();
    if bytes == 0 {
        bail!(
            "refusing to remux an empty file: {} holds no footage",
            src.display()
        );
    }
    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args(["-v", "error", "-xerror", "-y"])
        .args(CLIP_INPUT)
        .arg("-i")
        .arg(src);
    map_originals(&mut cmd, audio);
    cmd.args(["-movflags", "+faststart"]).arg(dst);
    expect_success(cmd, "remux", dst, copy_budget(bytes))
}

/// One chapter mark: a named position in a clip, in ms from its first frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    pub start_ms: u64,
    pub title: String,
}

/// The title of the chapter that covers a clip's lead-in when its first mark is later than 0.
pub const LEAD_IN_TITLE: &str = "Start";

/// Render `chapters` as an ffmetadata file. Each chapter runs to the next one's start and the last
/// to `duration_ms`; one at or past `duration_ms` is dropped. `chapters` must be sorted.
///
/// A [`LEAD_IN_TITLE`] chapter is put in front of a first mark later than 0: the MP4 chapter track
/// always starts at 0, so without it the first mark would be read back at 0 and seeking to it
/// would land on the clip's start rather than the moment.
pub fn ffmetadata(chapters: &[Chapter], duration_ms: u64) -> String {
    let mut kept: Vec<(u64, &str)> = chapters
        .iter()
        .filter(|c| c.start_ms < duration_ms)
        .map(|c| (c.start_ms, c.title.as_str()))
        .collect();
    if kept.first().is_some_and(|&(start, _)| start > 0) {
        kept.insert(0, (0, LEAD_IN_TITLE));
    }
    let mut out = String::from(";FFMETADATA1\n");
    for (i, &(start, title)) in kept.iter().enumerate() {
        let end = kept.get(i + 1).map_or(duration_ms, |&(next, _)| next);
        out.push_str(&format!(
            "[CHAPTER]\nTIMEBASE=1/1000\nSTART={start}\nEND={end}\ntitle={}\n",
            escape_ffmetadata(title)
        ));
    }
    out
}

/// ffmetadata reads `=`, `;`, `#`, `\`, newlines and carriage returns as syntax, so a title must
/// escape them.
///
/// A carriage return is in the set for the same reason a newline is, and it is the one that
/// matters: ffmetadata's demuxer treats a carriage return as a line break. Measured on ffmpeg
/// 9.0.2, a title of `raw\rtitle=injected` came back with the title `injected` — the carriage
/// return ended the line and the rest of it became a key of its own, which is the chapter's own
/// title. Escaped, the same text comes back as one title.
///
/// The brackets are escaped for the same reason `=` is: `[CHAPTER]` opens a section, and a title
/// that opened one would end the chapter it belongs to.
///
/// The same writer handles game events, user-supplied clip titles and chapters
/// recovered from media when retiming an export.
fn escape_ffmetadata(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for c in value.chars() {
        if matches!(c, '=' | ';' | '#' | '\\' | '\n' | '\r' | '[' | ']') {
            out.push('\\');
        }
        // Only the writer may terminate a field. NUL is not representable in a tag.
        out.push(if c == '\0' { '\u{fffd}' } else { c });
    }
    if value.ends_with('\\') {
        // FFmpeg continues a line after even an escaped final backslash. End
        // the string before the newline so it cannot consume the next chapter.
        out.push('\0');
    }
    out
}

/// Rewrite the MP4 at `path` with `chapters` as chapter marks, which players such as VLC and mpv
/// offer for seeking. A no-op when no chapter falls inside the clip.
///
/// The original is replaced only after the remux succeeded, so an error leaves it intact. The
/// audio-track names are re-applied because `-c copy` drops them (see [`AudioLayout::titles`]). The MP4
/// muxer writes the chapters both as a `chpl` atom and as a text track, so the file gains one
/// `data` stream.
pub fn add_chapters(
    bin: &FfmpegBinaries,
    path: &Path,
    chapters: &[Chapter],
    duration_ms: u64,
) -> Result<()> {
    write_chapters(bin, path, chapters, duration_ms, None)
}

/// A staged trim can cover several touching cuts without repeating a keyframe.
/// Each level is (offset in this piece in ms, cut percent × project percent).
pub struct SequencePiece {
    pub path: PathBuf,
    pub duration_ms: u64,
    pub levels: Vec<(u64, u16)>,
}

/// Mark a staged sequence and apply one volume per chapter to every existing role.
pub fn finish_sequence(
    bin: &FfmpegBinaries,
    path: &Path,
    chapters: &[Chapter],
    duration_ms: u64,
    pieces: &[SequencePiece],
    delay_ms: u64,
) -> Result<()> {
    if !(1..=64).contains(&chapters.len())
        || pieces.iter().map(|p| p.levels.len()).sum::<usize>() != chapters.len()
        || chapters[0].start_ms != 0
        || chapters.iter().any(|c| c.start_ms >= duration_ms)
        || delay_ms >= duration_ms
        || chapters
            .windows(2)
            .any(|pair| pair[0].start_ms >= pair[1].start_ms)
        || pieces.iter().any(|p| {
            !matches!(p.levels.first(), Some((0, _)))
                || p.levels.windows(2).any(|l| l[0].0 >= l[1].0)
                || p.levels
                    .iter()
                    .any(|&(at, gain)| at >= p.duration_ms || gain > 10_000)
        })
    {
        bail!("invalid sequence chapter times or volumes");
    }
    let edited = pieces
        .iter()
        .any(|p| p.levels.iter().any(|&(_, g)| g != 10_000));
    write_chapters(
        bin,
        path,
        chapters,
        duration_ms,
        edited.then_some((pieces, delay_ms)),
    )
}

/// A split can fall inside an audio packet. Choose a level per sample, with at
/// most six comparisons for 64 cuts. Only validated integer values enter FFmpeg.
fn gain_expression(levels: &[(u64, u16)]) -> String {
    if levels.len() == 1 {
        return levels[0].1.to_string();
    }
    let midpoint = levels.len() / 2;
    let at = levels[midpoint].0;
    let before = gain_expression(&levels[..midpoint]);
    let after = gain_expression(&levels[midpoint..]);
    format!("if(lt(t,{}.{:03}),{before},{after})", at / 1000, at % 1000)
}

/// Decode each trim separately. The concat demuxer can expose negative-PTS
/// AAC preroll before the video chapter, and a shared decoder can carry audio
/// across the boundary. Apply levels before joining samples and encode once.
fn sequence_audio(
    cmd: &mut Command,
    pieces: &[SequencePiece],
    delay_ms: u64,
    audio: AudioLayout,
) -> String {
    let roles = audio.titles().len();
    let mut graph = String::new();
    let mut inputs = String::new();
    for (i, piece) in pieces.iter().enumerate() {
        cmd.args([
            "-vn",
            "-threads",
            "1",
            "-protocol_whitelist",
            "file",
            "-f",
            "mov",
            "-i",
        ])
        .arg(&piece.path);
        let level = piece.levels[0].1;
        let gain = if piece.levels.iter().all(|&(_, g)| g == level) {
            format!("volume={level}/10000")
        } else {
            format!(
                "aeval=exprs='val(ch)*{}/10000':c=same",
                gain_expression(&piece.levels)
            )
        };
        let ms = piece.duration_ms;
        for role in 0..roles {
            // Inputs 0 and 1 are the joined video and chapter metadata.
            let label = format!("[p{i}_{role}]");
            graph.push_str(&format!("[{}:a:{role}]aresample=async=1:first_pts=0,apad=whole_dur={ms}ms,atrim=duration={ms}ms,{gain}{label};\n", i+2));
            inputs.push_str(&label);
        }
    }
    graph.push_str(&format!("{inputs}concat=n={}:v=0:a={roles}", pieces.len()));
    for role in 0..roles {
        graph.push_str(&format!("[a{role}]"));
    }
    cmd.args(["-map", "0:v:0"]);
    for role in 0..roles {
        let output = if delay_ms == 0 {
            format!("[a{role}]")
        } else {
            graph.push_str(&format!(";\n[a{role}]adelay={delay_ms}:all=1[o{role}]"));
            format!("[o{role}]")
        };
        cmd.arg("-map").arg(output);
    }
    graph
}

// The sibling may belong to a prior recording or recovery attempt. Only
// remove files this operation actually created, including on an early error.
fn write_new(path: &Path, contents: &[u8]) -> Result<File> {
    let mut file = working_file(path, true)?;
    if let Err(error) = file.write_all(contents) {
        discard_owned(path, file);
        return Err(error).with_context(|| format!("writing {}", path.display()));
    }
    Ok(file)
}

struct ScratchFile(PathBuf);

impl ScratchFile {
    fn write(path: PathBuf, contents: &str) -> Result<Self> {
        write_new(&path, contents.as_bytes())?;
        Ok(Self(path))
    }
}

impl Drop for ScratchFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn write_chapters(
    bin: &FfmpegBinaries,
    path: &Path,
    chapters: &[Chapter],
    duration_ms: u64,
    levels: Option<(&[SequencePiece], u64)>,
) -> Result<()> {
    if !chapters.iter().any(|c| c.start_ms < duration_ms) {
        return Ok(());
    }
    let audio = stream_layout(bin, path)?.audio_layout()?;
    let meta = ScratchFile::write(
        path.with_extension("chapters.txt"),
        &ffmetadata(chapters, duration_ms),
    )?;
    let tmp = path.with_extension("chapters.mp4");

    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args(["-v", "error", "-y"])
        .args(CLIP_INPUT)
        .arg("-i")
        .arg(path)
        .args(["-protocol_whitelist", "file", "-f", "ffmetadata", "-i"])
        .arg(&meta.0);
    let edited = levels.filter(|_| audio != AudioLayout::Silent);
    let filters;
    let budget = if let Some((pieces, delay_ms)) = edited {
        // A 64-piece, four-role graph alone approaches the Windows command line limit.
        let graph = sequence_audio(&mut cmd, pieces, delay_ms, audio);
        filters = ScratchFile::write(path.with_extension("levels.txt"), &graph)?;
        cmd.args(["-filter_complex_threads", "1", "-/filter_complex"])
            .arg(&filters.0)
            .args(["-c:v", "copy", "-c:a", "aac", "-b:a", MIX_BITRATE]);
        name_tracks(&mut cmd, audio);
        crate::export::export_budget(duration_ms)
    } else {
        map_originals(&mut cmd, audio);
        copy_budget(std::fs::metadata(path).map(|m| m.len()).unwrap_or(0))
    };
    cmd.args(["-map_chapters", "1", "-movflags", "+faststart"])
        .arg(&tmp);
    std::fs::File::create_new(&tmp).with_context(|| format!("claiming {}", tmp.display()))?;
    expect_success(cmd, "adding chapters", &tmp, budget)?;
    std::fs::rename(&tmp, path)
        .inspect_err(|_| remove_partial(&tmp))
        .with_context(|| format!("replacing {} with its chaptered copy", path.display()))
}

/// The mix's bitrate: what the game-audio track records by default (`[audio] bitrate_kbps`).
const MIX_BITRATE: &str = "192k";

/// The game audio and the microphone summed, not averaged (`normalize=0`): averaging would
/// halve both, so a clip's mix would be quieter than its own game-audio track.
pub(crate) const MIX_FILTER: &str = "[0:a:0][0:a:1]amix=inputs=2:duration=longest:normalize=0[mix]";

const THREE_TRACK_MIX: &str =
    "[0:a:0][0:a:1][0:a:2]amix=inputs=3:duration=longest:normalize=0[mix]";

/// Set both MP4 track name and handler. A copied input handler can otherwise
/// disagree with the output title, especially when the mix displaces track 0.
fn name_tracks(cmd: &mut Command, audio: AudioLayout) {
    for (index, title) in audio.titles().iter().enumerate() {
        for key in ["title", "handler_name"] {
            cmd.arg(format!("-metadata:s:a:{index}"))
                .arg(format!("{key}={title}"));
        }
        if audio.has_mix() {
            cmd.arg(format!("-disposition:a:{index}"))
                .arg(if index == 0 { "default" } else { "0" });
        }
    }
}

fn map_originals(cmd: &mut Command, audio: AudioLayout) {
    // Chapter text tracks are regenerated by the MP4 muxer.
    cmd.args(["-map", "0:v", "-map", "0:a?", "-c", "copy"]);
    name_tracks(cmd, audio);
}

/// Create one playback mix for single-track players without losing any
/// isolated originals. A saved clip with a mix is already ready to play.
fn map_clip_streams(cmd: &mut Command, audio: AudioLayout) {
    let clip = audio.for_clip();
    if clip == audio {
        return map_originals(cmd, audio);
    }
    let filter = if audio == AudioLayout::GameMicApp {
        THREE_TRACK_MIX
    } else {
        MIX_FILTER
    };
    cmd.args(["-filter_complex", filter])
        .args(["-map", "0:v", "-map", "[mix]", "-map", "0:a", "-c", "copy"])
        .args(["-c:a:0", "aac", "-b:a:0", MIX_BITRATE]);
    name_tracks(cmd, clip);
}

/// Legacy game/microphone encoder convention, without application audio.
/// For media on disk use the probed layout instead.
pub fn audio_titles(audio_streams: usize) -> Vec<&'static str> {
    match audio_streams {
        1 => AudioLayout::Game.titles().to_vec(),
        2 => AudioLayout::GameMic.titles().to_vec(),
        3 => AudioLayout::MixedGameMic.titles().to_vec(),
        _ => Vec::new(),
    }
}

/// As [`concat_lossless`], with the copy's budget derived from the bytes being moved and the
/// audio tracks re-named.
///
/// A whole session needs the budget: at a few hundred MB the floor is fine, at several GB it is
/// not, and a copy that runs out of time fails only after doing the work. `total_bytes` is the
/// summed size of the listed segments; pass 0 for the floor.
///
/// Pass the audio layout verified by [`check_concat_layout`] to preserve stream identities.
pub fn concat_lossless_sized(
    bin: &FfmpegBinaries,
    list_file: &Path,
    dst: &Path,
    total_bytes: u64,
    audio: AudioLayout,
) -> Result<()> {
    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args(["-v", "error", "-y"])
        .args(CONCAT_INPUT)
        .arg("-i")
        .arg(list_file);
    map_originals(&mut cmd, audio);
    cmd.args(["-movflags", "+faststart"]).arg(dst);
    expect_success(cmd, "concat", dst, copy_budget(total_bytes))
}

/// Like [`concat_lossless_sized`], adding a playback mix for multi-track clips.
pub fn concat_clip_sized(
    bin: &FfmpegBinaries,
    list_file: &Path,
    dst: &Path,
    total_bytes: u64,
    audio: AudioLayout,
) -> Result<()> {
    let mut cmd = crate::sidecar_command(&bin.ffmpeg);
    cmd.args(["-v", "error", "-y"])
        .args(CONCAT_INPUT)
        .arg("-i")
        .arg(list_file);
    map_clip_streams(&mut cmd, audio);
    cmd.args(["-movflags", "+faststart"]).arg(dst);
    expect_success(cmd, "concat", dst, copy_budget(total_bytes))
}

/// Concatenate whole clips into one, losslessly, refusing clips that do not share one layout.
///
/// This is [`trim_lossless`]'s sibling for more than one input: `-c copy`, so the result is the
/// originals' own packets in order, not a re-encode. It is the same concat the replay splicer and
/// the session recorder use ([`concat_lossless_sized`], [`check_concat_layout`]), so a fix to
/// `-map 0` (a microphone track) lands in all three callers.
///
/// The layout check is what makes the result trustworthy rather than merely written: `-map 0`
/// takes the first input's streams, and ffmpeg exits 0 while silently truncating a track when a
/// later input disagrees ([`check_concat_layout`] has the measurement). Mixed codecs, sizes or
/// audio-track counts are therefore a refusal naming the offending clip, never a file with a
/// missing microphone or a frozen last clip.
///
/// The list is written beside the output and removed afterwards, as the session finaliser does,
/// so a failed concat does not leave a stray `.txt` in the library.
pub fn combine_lossless(bin: &FfmpegBinaries, sources: &[PathBuf], dst: &Path) -> Result<()> {
    if sources.len() < 2 {
        bail!(
            "combining needs at least two clips; {} was given",
            sources.len()
        );
    }
    let audio = check_concat_layout(bin, sources)?.audio_layout()?;
    let list = dst.with_extension("concat.txt");
    let (total_bytes, claim) = create_concat_list(sources, &list, &[])?;
    let concat = concat_lossless_sized(bin, &list, dst, total_bytes, audio);
    discard_owned(&list, claim);
    concat
}

/// Write a concat list naming `segments` in order; returns their total size in bytes. The size
/// is returned because this list is the authoritative statement of what will be read, and
/// [`concat_lossless_sized`] needs it for the budget.
pub fn write_concat_list(segments: &[PathBuf], list: &Path) -> Result<u64> {
    create_concat_list(segments, list, &[]).map(|(bytes, _)| bytes)
}

fn create_concat_list(
    segments: &[PathBuf],
    list: &Path,
    durations: &[Option<Duration>],
) -> Result<(u64, File)> {
    let mut entries = Vec::new();
    let mut total = 0u64;
    for (index, seg) in segments.iter().enumerate() {
        // Absolute, so the list does not depend on the working directory.
        let path =
            std::fs::canonicalize(seg).with_context(|| format!("resolving {}", seg.display()))?;
        // The total is the budget the copy will be given, so it saturates rather than
        // overflowing: a list of segments cannot hold more bytes than a `u64` can say.
        total = total.saturating_add(std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0));
        let name = path.to_str().context("segment path must be UTF-8")?;
        if name.chars().any(char::is_control) || (cfg!(unix) && name.contains('\\')) {
            bail!("segment path cannot be represented safely in a concat list");
        }
        writeln!(entries, "file '{}'", concat_list_path(&path))?;
        writeln!(entries, "option format_whitelist mov,matroska")?;
        if index + 1 < segments.len() {
            if let Some(Some(cut)) = durations.get(index) {
                writeln!(
                    entries,
                    "duration {}.{:06}",
                    cut.as_secs(),
                    cut.subsec_micros()
                )?;
            }
        }
    }
    Ok((total, write_new(list, &entries)?))
}

/// Refuse a concatenation whose inputs do not all share one stream layout.
///
/// This makes `-map 0` safe. `-map 0` takes every stream of the first input, so the first
/// segment's layout decides the output's and a later disagreeing segment is silently wrong
/// (measured on ffmpeg 9.0.2): a 3-stream segment followed by a 2-stream one exits 0 and still
/// writes the file, and a 1-stream segment in the middle truncates that track (1.02s inside a
/// 2s file). ffmpeg reports neither.
///
/// Different time bases can also speed up or slow down later segments even if every packet
/// survives. Compare layouts first and refuse a mismatch, naming the position and both
/// shapes. The caller keeps its segments and loses only the automatic step: a visible failure
/// beats an invisible fragment.
pub fn check_concat_layout(bin: &FfmpegBinaries, segments: &[PathBuf]) -> Result<StreamLayout> {
    Ok(check_recording_segments(bin, segments)?.layout)
}

/// Recorder-owned segments in playback order, validated in one probe per file.
pub struct CheckedSegments<'a> {
    files: &'a [PathBuf],
    durations: Vec<Option<Duration>>,
    pub layout: StreamLayout,
}

impl CheckedSegments<'_> {
    /// Keep the list reserved while the caller copies the session or a clip from it.
    pub fn with_concat_list(
        &self,
        output: &Path,
        copy: impl FnOnce(&Path, u64) -> Result<()>,
    ) -> Result<()> {
        // A torn mdat can pass ffprobe and stream-copy a partial audio packet.
        // Only recovery may repair the tail. A damaged interior file must stop the join.
        for path in self.files {
            if crate::fragments::interrupted_prefix(&mut File::open(path)?)?.is_some() {
                bail!("incomplete recording fragment in {}", path.display());
            }
        }
        let list = output.with_extension("concat.txt");
        let (bytes, claim) = create_concat_list(self.files, &list, &self.durations)?;
        let result = copy(&list, bytes);
        discard_owned(&list, claim);
        result
    }
}

/// Validate layouts as for any lossless join. Only recorder segments share a
/// continuous audio timeline, so keep the boundary corrections local to them.
pub fn check_recording_segments<'a>(
    bin: &FfmpegBinaries,
    segments: &'a [PathBuf],
) -> Result<CheckedSegments<'a>> {
    let mut durations = Vec::with_capacity(segments.len());
    let mut inspect = |path: &Path| {
        let probe = crate::probe::probe_segment(bin, path)
            .with_context(|| format!("reading the stream layout of {}", path.display()))?
            .map_err(anyhow::Error::msg)?;
        durations.push(probe.duration);
        Ok::<_, anyhow::Error>(probe.layout)
    };
    let Some((first, rest)) = segments.split_first() else {
        bail!("cannot check the stream layout of an empty segment list");
    };
    let expected = inspect(first)?;
    expected
        .validate_for_concat()
        .with_context(|| format!("checking stream layout of {}", first.display()))?;
    for (i, seg) in rest.iter().enumerate() {
        let got = inspect(seg)?;
        if got != expected {
            bail!(
                "segment {} of {} differs in stream layout from the first segment, so \
                 concatenating them could change timing or lose a track: first is [{}] \
                 ({}) but this one is [{}] ({}). Refused; the segments are left in place",
                i + 2,
                segments.len(),
                describe(&expected),
                expected.counts_summary(),
                describe(&got),
                got.counts_summary(),
            );
        }
    }
    Ok(CheckedSegments {
        files: segments,
        durations,
        layout: expected,
    })
}

/// What [`check_concat_layout_tolerating_tail`] decided about a session's segments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecoverableSegments {
    /// The segments to concatenate, in the order given: all of them except a dropped tail.
    pub kept: Vec<PathBuf>,
    /// The layout every kept segment shares; its [`StreamLayout::audio_layout`] is what
    /// [`concat_lossless_sized`] needs to name the tracks.
    pub layout: StreamLayout,
    /// The trailing segment that was left out because ffprobe could not read it, with ffprobe's
    /// reason; `None` when every segment was readable. The file is not touched here: the caller
    /// decides whether to keep it beside the output, and should say so.
    pub dropped_tail: Option<(PathBuf, String)>,
}

/// As [`check_concat_layout`], but a **final** segment that ffprobe cannot read is dropped and
/// reported instead of failing the whole session.
///
/// A crash can interrupt a plain MP4 (video-only or older recordings) before its closing index,
/// or a fragmented recording before its first fragment. Either can leave the newest segment
/// unreadable while every earlier segment is whole. [`check_concat_layout`]
/// propagates that one probe error, so `finalise` refused to run, the session row stayed `running`
/// and every later launch retried and failed the same way. The concat of the readable prefix is
/// a perfectly good session, and recovery after a crash is the one case this exists for.
///
/// What is and is not tolerated is narrow on purpose:
///
/// * only the **last** segment. A crash truncates the segment being written, which is the newest;
///   an unreadable segment in the middle is damage nothing here explains, and dropping it would
///   splice a hole into the recording without a word. That stays an error.
/// * only a file ffprobe *rejected* ([`crate::probe::probe_layout`]'s inner `Err`). A probe that
///   could not run at all (spawn failure, timeout) says nothing about the file and stays an error.
/// * a session with no readable segment is an error: there is nothing to recover.
/// * a readable final segment whose layout disagrees with the first stays the refusal
///   [`check_concat_layout`] makes: that is a different problem, not a truncation.
pub fn check_concat_layout_tolerating_tail(
    bin: &FfmpegBinaries,
    segments: &[PathBuf],
) -> Result<RecoverableSegments> {
    let Some((last, head)) = segments.split_last() else {
        bail!("cannot check the stream layout of an empty segment list");
    };
    if head.is_empty() {
        // A lone segment cannot be dropped: that would leave nothing.
        let layout = check_concat_layout(bin, segments)?;
        return Ok(RecoverableSegments {
            kept: segments.to_vec(),
            layout,
            dropped_tail: None,
        });
    }
    // Everything before the tail is strict, with the same refusal messages.
    let layout = check_concat_layout(bin, head)?;
    match crate::probe::probe_layout(bin, last)
        .with_context(|| format!("reading the stream layout of {}", last.display()))?
    {
        Ok(got) if got == layout => Ok(RecoverableSegments {
            kept: segments.to_vec(),
            layout,
            dropped_tail: None,
        }),
        // Readable but different: `check_concat_layout` words the refusal.
        Ok(_) => {
            check_concat_layout(bin, segments)?;
            bail!(
                "the last segment {} differs in stream layout from the first",
                last.display()
            )
        }
        Err(reason) => Ok(RecoverableSegments {
            kept: head.to_vec(),
            layout,
            dropped_tail: Some((last.clone(), reason)),
        }),
    }
}

/// `video/h264 64x48, audio/aac 48000Hz 2ch`: the shapes, for a refusal message.
fn describe(layout: &StreamLayout) -> String {
    let streams = layout
        .streams
        .iter()
        .map(|s| s.summary())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "{streams}, audio roles {:?}",
        layout.labelled_audio_layout()
    )
}

/// Run `cmd` and check it wrote `dst`.
///
/// On any failure (a non-zero exit, a timeout that killed ffmpeg, a spawn error, or a "success"
/// that left no file) `dst` is removed: a partial `.mp4` is not a clip, no row names it, and it
/// would otherwise occupy the disk unaccounted for until the user found it. A failure is the
/// only time this deletes, and only the path the caller asked ffmpeg to write.
fn expect_success(cmd: Command, what: &str, dst: &Path, budget: Duration) -> Result<()> {
    with_output(dst, || run_expecting_file(cmd, what, dst, budget))
}

/// A recovery input keeps its original path unless its last media box was
/// interrupted. A temporary copy holds just the complete fragments and stays
/// reserved until the remux has finished. The original is never truncated.
pub struct RecoveryInput {
    path: PathBuf,
    copy: Option<File>,
}

impl RecoveryInput {
    /// None means the interruption came before even one complete fragment.
    pub fn open(src: &Path, output: &Path) -> Result<Option<Self>> {
        use std::io::{Read, Seek};
        anyhow::ensure!(src.symlink_metadata()?.is_file(), "not a regular recording");
        let mut file = File::open(src)?;
        let Some(complete) = crate::fragments::interrupted_prefix(&mut file)? else {
            return Ok(Some(Self {
                path: src.to_owned(),
                copy: None,
            }));
        };
        if complete == 0 {
            return Ok(None);
        }
        let path = output.with_extension("recover.tmp");
        file.rewind()?;
        let mut copy = working_file(&path, true)?;
        let copied = std::io::copy(&mut file.take(complete), &mut copy);
        let guard = Self {
            path,
            copy: Some(copy),
        };
        anyhow::ensure!(copied? == complete, "recording changed during recovery");
        Ok(Some(guard))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for RecoveryInput {
    fn drop(&mut self) {
        if let Some(copy) = self.copy.take() {
            discard_owned(&self.path, copy);
        }
    }
}

/// Keep the actual reservation alive while FFmpeg runs. A name alone is
/// insufficient authority to remove a partial file after a timeout.
fn working_file(path: &Path, create: bool) -> Result<File> {
    let mut options = File::options();
    options.read(true).write(create).create_new(create);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE allows FFmpeg to write and
        // reopen for faststart. Withhold FILE_SHARE_DELETE until it exits.
        const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        options.share_mode(1 | 2).custom_flags(OPEN_REPARSE_POINT);
    }
    options
        .open(path)
        .with_context(|| format!("claiming {}", path.display()))
}

fn still_owned(path: &Path, handle: &File) -> bool {
    let (Ok(named), Ok(own)) = (path.symlink_metadata(), handle.metadata()) else {
        return false;
    };
    if !named.is_file() || !own.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        own.nlink() == 1 && (own.dev(), own.ino()) == (named.dev(), named.ino())
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        // The live handle denies replacement. Refuse any reparse point too.
        (own.file_attributes() | named.file_attributes()) & REPARSE_POINT == 0
            && own.creation_time() == named.creation_time()
    }
    #[cfg(not(any(unix, windows)))]
    false
}

fn discard_owned(path: &Path, handle: File) {
    if still_owned(path, &handle) {
        drop(handle);
        let _ = std::fs::remove_file(path);
    }
}

pub(crate) fn with_output(path: &Path, render: impl FnOnce() -> Result<()>) -> Result<()> {
    // The caller can supply its own empty reservation. Otherwise reserve
    // exclusively, including for direct users of the media crate.
    let create = match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Ok(m) if m.is_file() && m.len() == 0 => false,
        _ => bail!("expected a new output file at {}", path.display()),
    };
    let file = working_file(path, create)?;
    if !still_owned(path, &file) || file.metadata()?.len() != 0 {
        bail!("the output reservation changed");
    }
    let result = render().and_then(|_| {
        anyhow::ensure!(
            still_owned(path, &file) && file.metadata()?.len() > 0,
            "the output is empty or changed"
        );
        Ok(())
    });
    if result.is_err() {
        discard_owned(path, file);
    }
    result
}

fn run_expecting_file(cmd: Command, what: &str, dst: &Path, budget: Duration) -> Result<()> {
    let out =
        run_with_timeout(cmd, budget).with_context(|| format!("{what} of {}", dst.display()))?;
    if !out.status.success() {
        bail!(
            "{what} failed writing {}: {}",
            dst.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    if !dst.is_file() {
        bail!(
            "{what} reported success but {} does not exist",
            dst.display()
        );
    }
    if dst.metadata()?.len() == 0 {
        bail!("{what} produced an empty file at {}", dst.display());
    }
    Ok(())
}

/// Best-effort removal of a half-written output; the error being reported is the one that matters.
pub(crate) fn remove_partial(dst: &Path) {
    // Only a regular file: a directory squatting on the name (a test does this to force a
    // failure) is not something this wrote and not something to recurse into.
    if dst.is_file() {
        let _ = std::fs::remove_file(dst);
    }
}

/// The size of `path` in bytes, 0 when it cannot be read: the budget then falls to its floor.
fn file_len(path: &Path) -> u64 {
    path.metadata().map(|m| m.len()).unwrap_or(0)
}

/// Render `path` as the path field of one `file '...'` line of an ffmpeg concat list.
///
/// The concat demuxer parses the list itself, so an OS-native path cannot be written as-is.
///
/// * Verbatim prefixes. On Windows `std::fs::canonicalize` returns `\\?\C:\Users\...` (or
///   `\\?\UNC\server\share\...`), a prefix ffmpeg cannot open, so it is stripped. The UNC form
///   keeps its meaning by becoming `//server/share/...`.
/// * Backslashes. The list is parsed as an escaped string and a backslash next to a quote
///   mangles the field (on ffmpeg 9.0.2 a `file '.../it's dir/...'` line truncated at the
///   quote and a `\'` spelling resolved to neither). The separator is converted to `/`, which
///   ffmpeg also accepts on Windows.
/// * Single quotes end the quoted path early. The demuxer's spelling for a literal quote is the
///   shell's `'\''` (`file '.../it'\''s.mp4'` opens the file; a bare quote and `\'` fail).
///
/// Order is load-bearing: backslashes are converted before quote escaping, so the backslash the
/// escape introduces is not rewritten into a slash (which would end the path at the quote).
///
/// On Unix a backslash is an ordinary filename byte, so the conversion is a Windows-shaped
/// choice; scratch-segment paths generated here contain none.
///
/// It lives beside the concat invocation whose list it renders because the replay splicer and
/// the recorder's session finalise both build lists, and a second copy of this escaping is a
/// second place for the Windows handling to go wrong. [`crate::edit::write_concat_list`] is the
/// only caller that should exist.
pub fn concat_list_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let unverbatim = match raw.strip_prefix(r"\\?\UNC\") {
        // `\\?\UNC\server\share\dir` — a UNC path in verbatim guise.
        Some(rest) => format!("//{rest}"),
        None => raw.strip_prefix(r"\\?\").unwrap_or(&raw).to_string(),
    };
    unverbatim.replace('\\', "/").replace('\'', r"'\''")
}

#[cfg(test)]
mod tests {
    use super::{
        concat_list_path, copy_budget, ffmetadata, trim_lossless, Chapter, COPY_FLOOR,
        COPY_MIN_BYTES_PER_SEC, LEAD_IN_TITLE,
    };
    use std::path::Path;
    use std::time::Duration;

    #[test]
    fn a_partial_output_is_cleaned_only_when_the_reservation_is_intact() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("clip.mp4");
        std::fs::File::create_new(&dst).unwrap();
        assert!(super::with_output(&dst, || {
            std::fs::write(&dst, b"partial")?;
            anyhow::bail!("cancelled")
        })
        .is_err());
        assert!(!dst.exists());
        std::fs::write(&dst, b"saved").unwrap();
        assert!(
            super::with_output(&dst, || panic!("existing media must not be overwritten")).is_err()
        );
        assert_eq!(std::fs::read(&dst).unwrap(), b"saved");
    }

    #[cfg(unix)]
    #[test]
    fn replaced_outputs_and_concat_lists_survive_failure_cleanup() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("clip.mp4");
        let list = dst.with_extension("concat.txt");
        let guard = super::write_new(&list, b"generated").unwrap();
        assert!(super::with_output(&dst, || {
            for path in [&dst, &list] {
                std::fs::rename(path, path.with_added_extension("moved"))?;
                std::fs::write(path, b"saved")?;
            }
            anyhow::bail!("cancelled")
        })
        .is_err());
        super::discard_owned(&list, guard);
        assert_eq!(std::fs::read(dst).unwrap(), b"saved");
        assert_eq!(std::fs::read(list).unwrap(), b"saved");
    }

    #[cfg(unix)]
    #[test]
    fn an_empty_link_is_not_an_output_reservation() {
        let dir = tempfile::tempdir().unwrap();
        let original = dir.path().join("original");
        std::fs::File::create_new(&original).unwrap();
        let hard = dir.path().join("hard");
        let soft = dir.path().join("soft");
        std::fs::hard_link(&original, &hard).unwrap();
        std::os::unix::fs::symlink(&original, &soft).unwrap();
        for path in [&hard, &soft] {
            assert!(super::with_output(path, || panic!("links are not writable outputs")).is_err());
            assert!(path.exists());
        }
    }

    // These paths are never canonicalised here: on the Unix host a Windows path is just a string,
    // which makes the prefix and backslash handling (the part that breaks on Windows) testable off
    // Windows.

    #[test]
    fn a_verbatim_windows_path_loses_its_prefix_and_its_backslashes() {
        assert_eq!(
            concat_list_path(Path::new(r"\\?\C:\Users\a\videos\seg-000001.mp4")),
            "C:/Users/a/videos/seg-000001.mp4"
        );
    }

    #[test]
    fn a_verbatim_unc_path_becomes_a_plain_unc_path() {
        assert_eq!(
            concat_list_path(Path::new(r"\\?\UNC\server\share\videos\seg-000001.mp4")),
            "//server/share/videos/seg-000001.mp4"
        );
    }

    #[test]
    fn a_plain_unix_path_is_untouched() {
        assert_eq!(
            concat_list_path(Path::new("/tmp/a/seg.mp4")),
            "/tmp/a/seg.mp4"
        );
    }

    #[test]
    fn a_single_quote_is_escaped_so_the_list_stays_valid() {
        assert_eq!(
            concat_list_path(Path::new("/tmp/it's a dir/seg.mp4")),
            r"/tmp/it'\''s a dir/seg.mp4"
        );
    }

    #[test]
    fn quote_escaping_survives_backslash_conversion() {
        // The escape `'\''` contains a backslash: converted in the other order it would become `/` and
        // the demuxer would read the path as ending at the quote.
        let rendered = concat_list_path(Path::new(r"\\?\C:\a b\it's\seg.mp4"));
        assert_eq!(rendered, r"C:/a b/it'\''s/seg.mp4");
        // The only backslashes left are the ones inside the quote escape; any other
        // one would be read by the demuxer as an escape character.
        assert!(
            !rendered.replace(r"'\''", "").contains('\\'),
            "a path separator survived as a backslash: {rendered}"
        );
    }

    #[test]
    fn a_copy_budget_grows_with_the_bytes_and_never_drops_below_the_floor() {
        // The failure this prevents is a multi-gigabyte session copy killed at 60s, so the budget must
        // never be smaller than the floor and must rise with size.
        assert_eq!(copy_budget(0), COPY_FLOOR, "no bytes means the floor alone");
        assert_eq!(copy_budget(1), COPY_FLOOR, "a byte is not a second");
        assert!(
            copy_budget(COPY_MIN_BYTES_PER_SEC) > COPY_FLOOR,
            "10MB buys a second"
        );

        // 4 GB is ~429 seconds on top of the floor. Asserted as a range so the test does not restate
        // the arithmetic it checks.
        let four_gb = 4_000_000_000u64;
        let budget = copy_budget(four_gb);
        assert!(
            (Duration::from_secs(460)..=Duration::from_secs(500)).contains(&budget),
            "4GB should buy ~429s on top of the 60s floor, got {budget:?}"
        );
    }

    fn chapter(start_ms: u64, title: &str) -> Chapter {
        Chapter {
            start_ms,
            title: title.to_string(),
        }
    }

    #[test]
    fn each_chapter_runs_to_the_next_and_the_last_to_the_clip_end() {
        let meta = ffmetadata(&[chapter(0, "Kill"), chapter(1500, "Death")], 4000);
        assert_eq!(
            meta,
            ";FFMETADATA1\n\
             [CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=Kill\n\
             [CHAPTER]\nTIMEBASE=1/1000\nSTART=1500\nEND=4000\ntitle=Death\n"
        );
    }

    #[test]
    fn a_first_mark_after_zero_gets_a_lead_in_chapter() {
        let meta = ffmetadata(&[chapter(1000, "Kill")], 4000);
        assert!(
            meta.contains(&format!("START=0\nEND=1000\ntitle={LEAD_IN_TITLE}\n")),
            "{meta}"
        );
        assert!(
            meta.contains("START=1000\nEND=4000\ntitle=Kill\n"),
            "{meta}"
        );
    }

    #[test]
    fn a_chapter_past_the_clip_end_is_dropped_and_does_not_extend_the_last() {
        let meta = ffmetadata(&[chapter(0, "Kill"), chapter(4000, "Late")], 4000);
        assert!(meta.contains("START=0\nEND=4000\n"), "{meta}");
        assert!(!meta.contains("Late"), "{meta}");
    }

    #[test]
    fn ffmetadata_syntax_in_a_title_is_escaped() {
        let meta = ffmetadata(&[chapter(0, "a=b;c#d\\e\nf\rg[h]i\0j")], 10);
        assert!(
            meta.contains("title=a\\=b\\;c\\#d\\\\e\\\nf\\\rg\\[h\\]i\u{fffd}j\n"),
            "{meta}"
        );
    }

    /// A trim range that is not strictly positive is refused before anything is spawned.
    ///
    /// The range's length is `end_ms - start_ms`, so a range that is not positive would
    /// underflow. The check is what keeps an extreme pair of timestamps — the largest a `u64`
    /// can hold — from wrapping into an enormous duration instead of being refused.
    #[test]
    fn an_empty_trim_range_is_refused_before_anything_is_spawned() {
        // The binaries do not exist: the refusal must come before they are used.
        let bin = crate::FfmpegBinaries {
            ffmpeg: "/nonexistent/ffmpeg".into(),
            ffprobe: "/nonexistent/ffprobe".into(),
        };
        for (start_ms, end_ms) in [(u64::MAX, u64::MAX), (u64::MAX, 0), (10, 10)] {
            let err = trim_lossless(
                &bin,
                Path::new("/nonexistent/in.mp4"),
                Path::new("/nonexistent/out.mp4"),
                start_ms,
                end_ms,
            )
            .expect_err("an empty range is refused");
            assert!(
                err.to_string().contains("trim range is empty"),
                "the refusal must name the case: {err}"
            );
        }
    }
}
