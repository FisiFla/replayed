//! Native picker imports. Never expose a webview command accepting a path.

use super::{
    staging::{claim_finished, Stage},
    ClipDto, CommandError, Deps, ErrorCode,
};
use replayed_media::import::{output_limit, remux_mp4, MAX_BYTES};
use replayed_store::{
    archive::{is_local_path, open_local_file, LocalFileStamp},
    normalize_title, NewClip,
};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

const FREE_RESERVE: u64 = 128 * 1024 * 1024;

fn invalid(message: impl Into<String>) -> CommandError {
    CommandError::new(ErrorCode::InvalidInput, message)
}

fn check_cap(deps: &Deps<'_>, bytes: u64) -> Result<(), CommandError> {
    let used = deps
        .store
        .total_bytes()
        .map_err(|e| CommandError::store("Checking clip space", e))?;
    if bytes > deps.storage.max_total_bytes.saturating_sub(used) {
        return Err(invalid(
            "This import would exceed the clips limit. Free some space or raise the limit first.",
        ));
    }
    Ok(())
}

fn title(source: &Path) -> Result<String, CommandError> {
    if !source
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("mp4"))
    {
        return Err(invalid("Choose an MP4 file."));
    }
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.chars().any(char::is_control))
        .ok_or_else(|| invalid("Rename the file using a plain text name."))?;
    normalize_title(stem)
        .map_err(|e| invalid(e.to_string()))?
        .ok_or_else(|| invalid("Give the MP4 a filename before importing it."))
}

/// Called on the detached worker with the path returned by the native picker.
/// The shell holds the library transfer slot until this worker has cleaned up.
pub fn import_clip(
    deps: &Deps<'_>,
    source: &Path,
    cancel: &AtomicBool,
) -> Result<ClipDto, CommandError> {
    let bins = deps.binaries()?;
    let title = title(source)?;
    let mut input = open_local_file(source)
        .map_err(|_| invalid("Choose a local, regular MP4 file without links or network paths."))?;
    let size = input
        .metadata()
        .map_err(|_| invalid("Could not read the selected video's size."))?
        .len();
    if !(16..=MAX_BYTES).contains(&size) {
        return Err(invalid("Choose a nonempty MP4 up to 4 GiB."));
    }
    check_cap(deps, size)?;

    let clips = &deps.paths.clips_dir;
    if clips.to_str().is_none() || !is_local_path(clips) || !clips.is_dir() {
        return Err(invalid(
            "Choose a local clips folder without links to import videos.",
        ));
    }
    let available = fs4::available_space(clips)
        .map_err(|e| CommandError::io("Checking free disk space", clips, e))?;
    if available < output_limit(size) + FREE_RESERVE {
        return Err(invalid("Free more disk space for the imported copy."));
    }

    // One private, unpredictable directory on the destination volume. Its name
    // also gives the imported clip its own identity independent of the source.
    let mut stage = Stage::new(clips, "import-")?;
    let staged = stage.path().join("video.mp4");
    let destination = stage.path().with_extension("mp4");
    if !is_local_path(&staged) {
        return Err(invalid("The destination changed during import."));
    }
    let imported = remux_mp4(bins, &mut input, &staged, |p| stage.open_created(p), cancel)
        .map_err(|e| CommandError::media("Importing the MP4", e))?;
    let checked = LocalFileStamp::flush(&staged, imported.verified, imported.size_bytes)
        .map_err(|e| CommandError::media("Saving the verified MP4", e))?;
    check_cap(deps, imported.size_bytes)?;
    let copy = NewClip {
        path: destination,
        started_at_ms: 0,
        duration_ms: imported.duration_ms,
        size_bytes: imported.size_bytes,
        codec: "h264".into(),
    };
    if cancel.load(Ordering::Acquire) {
        return Err(invalid("Import cancelled."));
    }
    publish(deps, &staged, &copy, &title, &checked)
}

fn publish(
    deps: &Deps<'_>,
    staged: &Path,
    copy: &NewClip,
    title: &str,
    checked: &LocalFileStamp,
) -> Result<ClipDto, CommandError> {
    let destination = &copy.path;
    if !is_local_path(staged) || !is_local_path(destination) {
        return Err(invalid("The destination changed during import."));
    }
    if !claim_finished(staged, destination, checked)? {
        return Err(CommandError::new(
            ErrorCode::Io,
            "The import destination is already taken.",
        ));
    }

    // Keep the checked handle through indexing. On Windows this also prevents
    // replacement while the database is busy. Release it before any rollback.
    let result = (|| {
        let _owned = checked
            .open(destination)
            .map_err(|e| CommandError::media("Checking the published MP4", e))?;
        #[cfg(unix)]
        std::fs::File::open(&deps.paths.clips_dir)
            .and_then(|dir| dir.sync_all())
            .map_err(|e| {
                CommandError::io("Saving the import directory", &deps.paths.clips_dir, e)
            })?;
        let clip = deps
            .store
            .insert_imported_clip(copy, title)
            .map_err(|e| CommandError::store("Indexing the imported clip", e))?;
        Ok(ClipDto::from(&clip))
    })();
    if result.is_err() && checked.open(destination).is_ok() {
        if let Err(error) = std::fs::remove_file(destination) {
            tracing::warn!(%error, "could not remove an unindexed import");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{
        clip_audio_layout, delete_clip, list_clips, set_clip_trashed,
        test_support::{stream_md5, Fixture},
        thumbnail, trim_clip,
    };
    use replayed_media::{binaries::run_with_timeout, export::ClipAudioLayout, sidecar_command};
    use std::{fs, path::PathBuf, time::Duration};

    fn fixture() -> Fixture {
        let mut f = Fixture::new();
        if let Some(dir) = std::env::var_os("REPLAYED_TEST_SIDECARS") {
            let dir = PathBuf::from(dir);
            assert!(dir.is_absolute());
            f.bins = replayed_media::FfmpegBinaries::discover(Some(dir)).unwrap();
        }
        f
    }

    fn media(f: &Fixture) -> PathBuf {
        let dir = f.paths.clips_dir.parent().unwrap();
        let mp4 = dir.join("My championship.MP4");
        let srt = dir.join("subtitles.srt");
        let chapter = dir.join("chapters.txt");
        fs::write(&srt, "1\n00:00:00,000 --> 00:00:01,000\nPrivate subtitle\n").unwrap();
        fs::write(
            &chapter,
            ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=1500\ntitle=Private chapter\n",
        )
        .unwrap();
        let mut cmd = sidecar_command(&f.bins.ffmpeg);
        cmd.args([
            "-v",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=s=320x180:r=30:duration=2",
            "-f",
            "lavfi",
            "-i",
            "sine=sample_rate=48000:duration=2",
            "-i",
        ])
        .arg(srt)
        .arg("-i")
        .arg(chapter)
        .args([
            "-map",
            "0:v",
            "-map",
            "1:a",
            "-map",
            "2:s",
            "-map_chapters",
            "3",
            "-c:v",
            // The installed LGPL pair uses OpenH264 for test video.
            if std::env::var_os("REPLAYED_TEST_SIDECARS").is_some() {
                "libopenh264"
            } else {
                "libx264"
            },
            "-b:v",
            "512k",
            "-pix_fmt",
            "yuv420p",
            "-g",
            "15",
            "-c:a",
            "aac",
            "-ac",
            "2",
            "-c:s",
            "mov_text",
            "-metadata",
            "title=Private video",
            "-metadata",
            "comment=Private comment",
            "-metadata",
            "creation_time=2020-03-15T13:59:17",
            "-metadata:s:v:0",
            "handler_name=Private camera",
            "-metadata:s:a:0",
            "handler_name=Microphone",
            "-movflags",
            "+faststart",
        ])
        .arg(&mp4);
        let result = run_with_timeout(cmd, Duration::from_secs(30)).unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        mp4
    }

    #[test]
    fn only_a_generated_tagged_copy_is_managed_and_it_is_playable_and_trimmable() {
        let f = fixture();
        let source = media(&f);
        let original = fs::read(&source).unwrap();
        let size = original.len();
        let modified = source.metadata().unwrap().modified().unwrap();
        let deps = f.deps();
        let cancelled = AtomicBool::new(true);
        assert!(import_clip(&deps, &source, &cancelled)
            .unwrap_err()
            .message
            .contains("cancelled"));
        assert!(list_clips(&deps).unwrap().is_empty());
        assert_eq!(fs::read_dir(&f.paths.clips_dir).unwrap().count(), 0);
        let clip = import_clip(&deps, &source, &AtomicBool::new(false)).unwrap();
        assert_eq!(clip.title.as_deref(), Some("My championship"));
        assert_eq!(clip.tags, ["imported"]);
        assert_eq!(clip.codec, "h264");
        assert_eq!(clip.duration_ms, 2000);
        let copy = Path::new(&clip.path);
        assert_eq!(copy.parent(), Some(f.paths.clips_dir.as_path()));
        assert_ne!(copy.file_name(), source.file_name());
        assert_eq!(copy.metadata().unwrap().len(), clip.size_bytes);
        assert_eq!(
            stream_md5(&f.bins, &source, 0, None),
            stream_md5(&f.bins, copy, 0, None)
        );
        assert_eq!(
            clip_audio_layout(&deps, clip.id, clip.created_at_ms).unwrap(),
            ClipAudioLayout::Single
        );
        let raw = fs::read(copy).unwrap();
        let atom = |key| raw.windows(4).position(|bytes| bytes == key).unwrap();
        assert!(atom(b"moov") < atom(b"mdat"));
        let mut probe = sidecar_command(&f.bins.ffprobe);
        probe
            .args([
                "-v",
                "error",
                "-of",
                "json",
                "-show_streams",
                "-show_format",
                "-show_chapters",
            ])
            .arg(copy);
        let report = run_with_timeout(probe, Duration::from_secs(10)).unwrap();
        assert!(report.status.success());
        let json: serde_json::Value = serde_json::from_slice(&report.stdout).unwrap();
        assert_eq!(json["streams"].as_array().unwrap().len(), 2);
        assert_eq!(json["chapters"], serde_json::json!([]));
        for removed in ["Private", "Microphone", "2020-03-15"] {
            assert!(!json.to_string().contains(removed));
        }
        thumbnail(&deps, clip.id, 500).unwrap();
        let trimmed = trim_clip(&deps, clip.id, clip.created_at_ms, 500, 1500).unwrap();
        assert_eq!(trimmed.tags, ["imported"]);
        let another = import_clip(&deps, &source, &AtomicBool::new(false)).unwrap();
        assert_ne!(another.path, clip.path);
        assert_eq!(fs::read(copy).unwrap(), raw);
        set_clip_trashed(&deps, clip.id, clip.created_at_ms, true).unwrap();
        assert!(
            delete_clip(&deps, clip.id, clip.created_at_ms)
                .unwrap()
                .file_removed
        );
        assert!(!copy.exists());
        assert!(Path::new(&another.path).exists());
        assert!(Path::new(&trimmed.path).exists());
        assert_eq!(source.metadata().unwrap().modified().unwrap(), modified);
        assert_eq!(source.metadata().unwrap().len(), size as u64);
        assert_eq!(fs::read(&source).unwrap(), original);
    }

    #[test]
    fn refuses_unsupported_inputs_without_leaving_a_row_or_a_partial_file() {
        let f = fixture();
        let deps = f.deps();
        let input = media(&f);
        let dir = input.parent().unwrap();
        let fake = dir.join("playlist.mp4");
        fs::write(&fake, b"#EXTM3U\n#EXTINF:2,\nfile:other.mp4\n").unwrap();
        assert_eq!(
            import_clip(&deps, &fake, &AtomicBool::new(false))
                .unwrap_err()
                .code,
            ErrorCode::Media
        );
        for (name, options) in [
            ("rotated.mp4", &["-display_rotation:v:0", "90"][..]),
            ("two-audio.mp4", &[][..]),
        ] {
            let file = dir.join(name);
            let mut cmd = sidecar_command(&f.bins.ffmpeg);
            cmd.args(["-v", "error"])
                .args(options)
                .arg("-i")
                .arg(&input)
                .args(["-map", "0:v", "-map", "0:a"]);
            if options.is_empty() {
                cmd.args(["-map", "0:a"]);
            }
            cmd.args(["-c", "copy", "-map_chapters", "-1"]).arg(&file);
            assert!(run_with_timeout(cmd, Duration::from_secs(30))
                .unwrap()
                .status
                .success());
            assert_eq!(
                import_clip(&deps, &file, &AtomicBool::new(false))
                    .unwrap_err()
                    .code,
                ErrorCode::Media
            );
        }
        assert_eq!(
            import_clip(&f.deps_without_ffmpeg(), &input, &AtomicBool::new(false))
                .unwrap_err()
                .code,
            ErrorCode::FfmpegUnavailable
        );
        let limited = super::super::StorageConfigView {
            max_total_bytes: 1,
            ..f.storage
        };
        let limited_deps = Deps {
            storage: &limited,
            ..f.deps()
        };
        assert_eq!(
            import_clip(&limited_deps, &input, &AtomicBool::new(false))
                .unwrap_err()
                .code,
            ErrorCode::InvalidInput
        );
        assert!(list_clips(&deps).unwrap().is_empty());
        assert_eq!(fs::read_dir(&f.paths.clips_dir).unwrap().count(), 0);
    }

    #[test]
    fn a_replacement_between_verification_and_publication_is_never_indexed() {
        let f = fixture();
        let mut stage = Stage::new(&f.paths.clips_dir, "import-").unwrap();
        let staged = stage.path().join("video.mp4");
        let copy = NewClip {
            path: f.paths.clips_dir.join("import-test.mp4"),
            started_at_ms: 0,
            duration_ms: 1000,
            size_bytes: 6,
            codec: "h264".into(),
        };
        fs::write(&staged, b"import").unwrap();
        let checked =
            LocalFileStamp::flush(&staged, stage.open_created(&staged).unwrap(), 6).unwrap();
        let original = staged.with_extension("prior");
        fs::rename(&staged, &original).unwrap();
        fs::write(&staged, b"second").unwrap();
        assert!(publish(&f.deps(), &staged, &copy, "New", &checked).is_err());
        drop(stage);
        assert_eq!(fs::read(&staged).unwrap(), b"second");
        assert_eq!(fs::read(&original).unwrap(), b"import");
        assert!(!copy.path.exists());
        assert!(list_clips(&f.deps()).unwrap().is_empty());
    }

    #[test]
    fn import_cleanup_must_leave_an_unrelated_file_and_a_replaced_directory_alone() {
        let f = fixture();
        let stage = Stage::new(&f.paths.clips_dir, "import-").unwrap();
        let extra = stage.path().join("unrelated.txt");
        fs::write(&extra, b"unrelated").unwrap();
        drop(stage);
        assert_eq!(fs::read(&extra).unwrap(), b"unrelated");

        let mut stage = Stage::new(&f.paths.clips_dir, "import-").unwrap();
        let path = stage.path().to_owned();
        fs::rename(&path, path.with_extension("moved")).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(stage.write_list("file 0.mp4\n").is_err());
        drop(stage);
        assert!(path.is_dir(), "even an empty replacement must survive");
    }

    #[test]
    fn existing_files_and_rows_cannot_be_overwritten_or_claimed() {
        let f = fixture();
        let deps = f.deps();
        let staged = f.paths.clips_dir.join("stage.mp4");
        let copy = NewClip {
            path: f.paths.clips_dir.join("import-test.mp4"),
            started_at_ms: 0,
            duration_ms: 1000,
            size_bytes: 6,
            codec: "h264".into(),
        };
        let row = f.store.insert_clip(&copy).unwrap();
        let check =
            || LocalFileStamp::flush(&staged, open_local_file(&staged).unwrap(), 6).unwrap();
        fs::write(&staged, b"import").unwrap();
        assert_eq!(
            publish(&deps, &staged, &copy, "New", &check())
                .unwrap_err()
                .code,
            ErrorCode::Store
        );
        assert!(
            !copy.path.exists(),
            "an indexing failure rolls back only the new file"
        );
        assert!(f.store.get_clip(row).unwrap().is_some());

        fs::write(&copy.path, b"previous").unwrap();
        fs::write(&staged, b"import").unwrap();
        assert_eq!(
            publish(&deps, &staged, &copy, "New", &check())
                .unwrap_err()
                .code,
            ErrorCode::Io
        );
        assert_eq!(fs::read(&copy.path).unwrap(), b"previous");
    }

    #[test]
    fn paths_links_and_non_files_are_rejected_before_any_media_process() {
        let f = fixture();
        let deps = f.deps();
        let dir = f.paths.clips_dir.parent().unwrap();
        let folder = dir.join("folder.mp4");
        fs::create_dir(&folder).unwrap();
        let file = dir.join("source.mp4");
        fs::write(&file, b"The original bytes must survive").unwrap();
        let alias = dir.join("link.mp4");
        let another = dir.join("other.mp4");
        fs::write(&another, b"The linked source").unwrap();
        fs::hard_link(&another, &alias).unwrap();
        // A verbatim Windows path normalises ".." during Path::join.
        // Pass the exact untrusted spelling through to the validator.
        let mut traversal = dir.join("clips").into_os_string();
        traversal.push(std::path::MAIN_SEPARATOR_STR);
        traversal.push("..");
        traversal.push(std::path::MAIN_SEPARATOR_STR);
        traversal.push("source.mp4");
        let mut refused = vec![
            folder,
            alias,
            traversal.into(),
            "https://example.invalid/video.mp4".into(),
            "data:video.mp4".into(),
            r"\\server\share\movie.mp4".into(),
            "relative.mp4".into(),
            "control\n.mp4".into(),
            format!("{}.mp4", "x".repeat(121)).into(),
            dir.join("movie.avi"),
        ];
        #[cfg(unix)]
        {
            let link = dir.join("symbolic.mp4");
            std::os::unix::fs::symlink(&file, &link).unwrap();
            refused.push(link);
            let parent = dir.join("linked-parent");
            std::os::unix::fs::symlink(dir, &parent).unwrap();
            refused.push(parent.join("source.mp4"));
        }
        #[cfg(windows)]
        refused.push(r"C:\Users\person\source.mp4:stream.mp4".into());
        for path in refused {
            assert_eq!(
                import_clip(&deps, &path, &AtomicBool::new(false))
                    .unwrap_err()
                    .code,
                ErrorCode::InvalidInput,
                "{path:?}"
            );
        }
        assert_eq!(fs::read(&file).unwrap(), b"The original bytes must survive");
        assert!(list_clips(&deps).unwrap().is_empty());
    }
}
