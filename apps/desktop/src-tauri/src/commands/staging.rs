//! A private working directory in a user-selected library. It may be
//! renamed or populated by other software during a long remux or render.

use super::{clips::choose_output_path, CommandError, ErrorCode, Store};
use replayed_store::archive::{
    is_local_path, local_directory_id, local_file_id, open_local_file, LocalFileStamp,
};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use tempfile::TempPath;

/// Atomically claim a destination by publishing the completed file. Leave
/// failed attempts to the stage's identity-checked cleanup.
pub(super) fn claim_finished(
    staged: &Path,
    destination: &Path,
    stamp: &LocalFileStamp,
) -> Result<bool, CommandError> {
    stamp
        .open(staged)
        .map_err(|e| CommandError::media("checking the staged file", e))?;
    let mut pending = TempPath::try_from_path(staged)
        .map_err(|e| CommandError::io("preparing the completed file", staged, e))?;
    pending.disable_cleanup(true);
    match pending.persist_noclobber(destination) {
        Ok(()) => Ok(true),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(CommandError::io(
            "saving the completed file",
            destination,
            e.error,
        )),
    }
}

pub(super) struct Stage {
    path: PathBuf,
    id: (u64, u64),
    parent_id: (u64, u64),
    files: BTreeMap<PathBuf, LocalFileStamp>,
}

impl Stage {
    pub(super) fn new(parent: &Path, prefix: &str) -> Result<Self, CommandError> {
        let parent_id = local_directory_id(parent)
            .map_err(|e| CommandError::media("checking clips folder", e))?;
        let mut builder = tempfile::Builder::new();
        builder.prefix(prefix).rand_bytes(16);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(0o700));
        }
        // Never allow TempDir's recursive destructor to run on a path that
        // may no longer be ours, even if identifying the new directory fails.
        let path = builder
            .tempdir_in(parent)
            .map_err(|e| CommandError::io("creating working folder", parent, e))?
            .keep();
        let id = local_directory_id(&path)
            .map_err(|e| CommandError::media("checking working folder", e))?;
        Ok(Self {
            path,
            id,
            parent_id,
            files: BTreeMap::new(),
        })
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn attached(&self) -> bool {
        local_directory_id(&self.path).is_ok_and(|id| id == self.id)
            && self.path.parent().is_some_and(|parent| {
                local_directory_id(parent).is_ok_and(|id| id == self.parent_id)
            })
    }

    /// Called only for a freshly generated file. Keep its identity and
    /// modification stamp, never a list of whatever happens to be on disk.
    pub(super) fn open_created(&mut self, path: &Path) -> anyhow::Result<File> {
        anyhow::ensure!(
            path.parent() == Some(self.path()) && self.attached(),
            "The working folder changed."
        );
        let file = open_local_file(path)?;
        self.files
            .insert(path.into(), LocalFileStamp::capture(&file)?);
        Ok(file)
    }

    pub(super) fn track(&mut self, path: &Path) -> Result<(), CommandError> {
        self.open_created(path)
            .map(drop)
            .map_err(|e| CommandError::media("checking generated file", e))
    }

    /// Accept ownership from the verified copy without resolving a fresh
    /// file from the path if the copy was replaced after verification.
    pub(super) fn adopt(
        &mut self,
        path: &Path,
        stamp: LocalFileStamp,
    ) -> Result<&LocalFileStamp, CommandError> {
        if path.parent() != Some(self.path()) || !self.attached() {
            return Err(CommandError::new(
                ErrorCode::Media,
                "The working folder changed.",
            ));
        }
        Ok(self.files.entry(path.to_owned()).or_insert(stamp))
    }

    /// The lossless media helpers write into a caller-owned output, so
    /// reserve it exclusively before giving them a path.
    pub(super) fn reserve(&mut self, name: &str) -> Result<PathBuf, CommandError> {
        self.create(name, &[])
    }

    pub(super) fn write_list(&mut self, list: &str) -> Result<PathBuf, CommandError> {
        self.create("cuts.txt", list.as_bytes())
    }

    fn create(&mut self, name: &str, data: &[u8]) -> Result<PathBuf, CommandError> {
        let (path, mut file) = self.claim(name)?;
        file.write_all(data)
            .map_err(|e| CommandError::io("writing a working file", &path, e))?;
        drop(file);
        self.track(&path)?;
        Ok(path)
    }

    fn claim(&self, name: &str) -> Result<(PathBuf, File), CommandError> {
        let path = self.path.join(name);
        if path.parent() != Some(self.path()) || !self.attached() || !is_local_path(&path) {
            return Err(CommandError::new(
                ErrorCode::Media,
                "The working folder changed.",
            ));
        }
        let file = File::create_new(&path)
            .map_err(|e| CommandError::io("creating a working file", &path, e))?;
        local_file_id(&file).map_err(|e| CommandError::media("checking a working file", e))?;
        Ok((path, file))
    }

    /// FFmpeg can overwrite an output or remove a failed one. Give it only a
    /// private location on the destination volume, never the public filename.
    pub(super) fn render(
        store: &Store,
        candidate: PathBuf,
        render: impl FnOnce(&Path) -> Result<(), CommandError>,
    ) -> Result<(PathBuf, File), CommandError> {
        let parent = candidate.parent().ok_or_else(|| {
            CommandError::new(ErrorCode::InvalidInput, "Missing output directory.")
        })?;
        fs::create_dir_all(parent)
            .map_err(|e| CommandError::io("creating the clips directory", parent, e))?;
        let mut stage = Stage::new(parent, "edit-")?;
        let ext = candidate
            .extension()
            .and_then(|s| s.to_str())
            .unwrap_or("mp4");
        let (staged, claim) = stage.claim(&format!("output.{ext}"))?;
        let result = render(&staged);
        // Even when a source check or the render fails, remove a partial
        // output only if the original file is still at the working path.
        let checked = stage.check_render(&staged, claim);
        result?;
        checked.map_err(|e| CommandError::media("checking the completed edit", e))?;
        stage.publish(store, &staged, candidate)
    }

    fn check_render(&mut self, staged: &Path, claim: File) -> anyhow::Result<()> {
        // Keep the reservation handle through the entire render. Close it
        // before opening with read-only sharing on Windows.
        let id = local_file_id(&claim)?;
        #[cfg(windows)]
        drop(claim);
        anyhow::ensure!(self.attached(), "The working folder changed.");
        let file = open_local_file(staged)?;
        anyhow::ensure!(local_file_id(&file)? == id, "The working file changed.");
        self.files
            .insert(staged.into(), LocalFileStamp::capture(&file)?);
        anyhow::ensure!(
            file.metadata()?.len() > 0,
            "The edit produced an empty file."
        );
        Ok(())
    }

    /// Keep a checked read handle through indexing. On Windows this also
    /// prevents replacement while the database or media probe is busy.
    pub(super) fn publish(
        &self,
        store: &Store,
        staged: &Path,
        candidate: PathBuf,
    ) -> Result<(PathBuf, File), CommandError> {
        let stamp = self
            .files
            .get(staged)
            .ok_or_else(|| CommandError::new(ErrorCode::Media, "Unknown working file."))?;
        let path = choose_output_path(store, candidate, |path| {
            if path.parent() != self.path.parent() || !self.attached() {
                return Err(CommandError::new(
                    ErrorCode::Media,
                    "The working folder changed.",
                ));
            }
            claim_finished(staged, path, stamp)
        })?;
        let file = stamp
            .open(&path)
            .map_err(|e| CommandError::media("checking the published file", e))?;
        Ok((path, file))
    }

    pub(super) fn discard(&mut self, path: &Path) {
        if self.attached()
            && self
                .files
                .get(path)
                .is_some_and(|stamp| stamp.open(path).is_ok())
        {
            if let Err(error) = fs::remove_file(path) {
                tracing::warn!(%error, "could not remove a generated file");
            }
        }
        self.files.remove(path);
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        while let Some(path) = self.files.keys().next().cloned() {
            self.discard(&path);
        }
        if self.attached() {
            if let Err(error) = fs::remove_dir(&self.path) {
                tracing::warn!(%error, folder = ?self.path.file_name(), "preserved a working folder with unverified contents");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::test_support::Fixture;

    #[test]
    fn a_name_reserved_while_rendering_is_skipped_before_publication() {
        let f = Fixture::new();
        let target = f.paths.clips_dir.join("clip.mp4");
        let (output, _handle) = Stage::render(&f.store, target.clone(), |staged| {
            assert!(!target.exists());
            fs::write(staged, b"edited").unwrap();
            f.store
                .insert_clip(&replayed_store::NewClip {
                    path: target.clone(),
                    started_at_ms: 0,
                    duration_ms: 1_000,
                    size_bytes: 10,
                    codec: "h264".into(),
                })
                .unwrap();
            Ok(())
        })
        .unwrap();
        assert_eq!(output, f.paths.clips_dir.join("clip-2.mp4"));
        assert_eq!(fs::read(output).unwrap(), b"edited");
        assert!(!target.exists());
    }

    #[test]
    fn linked_working_files_are_neither_published_nor_removed() {
        let f = Fixture::new();
        let target = f.paths.clips_dir.join("clip.mp4");
        let mut working = PathBuf::new();
        let result = Stage::render(&f.store, target.clone(), |staged| {
            working = staged.into();
            fs::write(staged, b"saved").unwrap();
            fs::hard_link(staged, f.paths.clips_dir.join("linked.mp4")).unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert!(!target.exists());
        assert_eq!(fs::read(working).unwrap(), b"saved");
    }

    #[cfg(unix)]
    #[test]
    fn moving_the_working_directory_to_a_replacement_library_does_not_transfer_ownership() {
        let f = Fixture::new();
        let root = &f.paths.clips_dir;
        let target = root.join("clip.mp4");
        let moved = root.with_file_name("previous");
        let mut working = PathBuf::new();
        let result = Stage::render(&f.store, target.clone(), |staged| {
            working = staged.into();
            fs::write(staged, b"saved").unwrap();
            let stage = staged.parent().unwrap();
            fs::rename(root, &moved).unwrap();
            fs::create_dir(root).unwrap();
            fs::rename(moved.join(stage.file_name().unwrap()), stage).unwrap();
            Ok(())
        });
        assert!(result.is_err());
        assert!(!target.exists());
        assert_eq!(fs::read(working).unwrap(), b"saved");
    }

    #[test]
    fn finished_edit_skips_reserved_names_and_claims_without_clobbering_files() {
        let f = Fixture::new();
        let mut stage = Stage::new(&f.paths.clips_dir, "sequence-").unwrap();
        let edited = stage.path().join("render.mp4");
        fs::write(&edited, b"sequence").unwrap();
        stage.track(&edited).unwrap();
        let target = f.paths.clips_dir.join("edit.mp4");
        fs::write(&target, b"another writer").unwrap();
        let missing = f.paths.clips_dir.join("edit-2.mp4");
        f.store
            .insert_clip(&replayed_store::NewClip {
                path: missing.clone(),
                started_at_ms: 0,
                duration_ms: 1_000,
                size_bytes: 10,
                codec: "h264".into(),
            })
            .unwrap();
        let (output, _handle) = stage.publish(&f.store, &edited, target.clone()).unwrap();
        drop(stage);
        assert_eq!(output, f.paths.clips_dir.join("edit-3.mp4"));
        assert_eq!(fs::read(output).unwrap(), b"sequence");
        assert_eq!(fs::read(target).unwrap(), b"another writer");
        assert!(!missing.exists());
        assert!(!edited.exists());
    }

    #[test]
    fn cleanup_removes_known_outputs_but_preserves_edits_and_untracked_files() {
        let f = Fixture::new();
        for changed in [false, true] {
            let mut stage = Stage::new(&f.paths.clips_dir, "sequence-").unwrap();
            let folder = stage.path().to_owned();
            let list = stage.write_list("file 0.mp4\n").unwrap();
            let cut = stage.reserve("0.mp4").unwrap();
            let unrelated = folder.join("notes.txt");
            fs::write(&cut, b"recorded").unwrap();
            stage.track(&cut).unwrap();
            if changed {
                fs::write(&cut, b"manual edit").unwrap();
                fs::write(&unrelated, b"notes").unwrap();
                assert!(stage.reserve("notes.txt").is_err());
                let dst = f.paths.clips_dir.join("edit.mp4");
                assert!(stage.publish(&f.store, &cut, dst.clone()).is_err());
                assert!(!dst.exists());
            }
            drop(stage);
            assert!(!list.exists());
            if changed {
                assert_eq!(fs::read(&cut).unwrap(), b"manual edit");
                assert_eq!(fs::read(&unrelated).unwrap(), b"notes");
            } else {
                assert!(!folder.exists());
            }
        }
    }
}
