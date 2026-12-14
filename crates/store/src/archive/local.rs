//! Local-only media I/O, shared with the desktop's file importer.

use crate::roots::is_link_or_reparse_point;
use anyhow::{ensure, Context, Result};
use std::fs::{self, File, Metadata};
use std::path::{Component, Path};

/// Check every existing component. The last component alone may be absent
/// for a new file or directory. Always open media through [`open_local_file`].
pub fn is_local_path(path: &Path) -> bool {
    check_path(path).is_ok()
}

fn check_path(path: &Path) -> Result<()> {
    ensure!(
        crate::cleanup::is_absolute_and_clean(path),
        "Choose an absolute local path."
    );
    platform::check_volume(path)?;
    let mut entry = std::path::PathBuf::new();
    for component in path.components() {
        entry.push(component);
        match component {
            Component::Prefix(_) => continue,
            Component::Normal(name) => {
                let name = name.to_str().context("Unsupported file name.")?;
                ensure!(
                    !name.contains([':', '\\', '/']) && !name.chars().any(char::is_control),
                    "Unsafe path component."
                );
                #[cfg(windows)]
                ensure!(!name.ends_with([' ', '.']), "Ambiguous Windows path.");
            }
            Component::RootDir => {}
            _ => anyhow::bail!("Ambiguous path component."),
        }
        let metadata = match fs::symlink_metadata(&entry) {
            Err(error) if entry == path && error.kind() == std::io::ErrorKind::NotFound => break,
            result => result?,
        };
        check_metadata(&metadata)?;
        ensure!(
            entry == path || metadata.is_dir(),
            "A parent is not a directory."
        );
        #[cfg(unix)]
        platform::check_mount(&entry)?;
    }
    Ok(())
}

fn check_metadata(metadata: &Metadata) -> Result<()> {
    ensure!(
        !is_link_or_reparse_point(metadata),
        "Links and reparse points are not supported."
    );
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        // Darwin's sys/stat.h marks local placeholders this way. Opening a
        // dataless object could start a download behind the user's back.
        const SF_DATALESS: u32 = 0x4000_0000;
        ensure!(
            metadata.st_flags() & SF_DATALESS == 0,
            "Download the file for offline use first."
        );
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_OFFLINE, FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
            FILE_ATTRIBUTE_RECALL_ON_OPEN,
        };
        let offline = FILE_ATTRIBUTE_OFFLINE
            | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS
            | FILE_ATTRIBUTE_RECALL_ON_OPEN;
        ensure!(
            metadata.file_attributes() & offline == 0,
            "Download the file for offline use first."
        );
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Read,
    CombatLog,
    Create,
    Flush,
}

fn open_existing(path: &Path, access: Access) -> Result<File> {
    check_path(path)?;
    ensure!(
        fs::symlink_metadata(path)?.is_file(),
        "Choose a regular file."
    );
    let file = platform::open(path, access)?;
    identity(&file)?;
    Ok(file)
}

/// An existing, ordinary file on local storage with a single directory entry.
/// The returned handle is the one checked. Read from it without reopening the path.
pub fn open_local_file(path: &Path) -> Result<File> {
    open_existing(path, Access::Read)
}

/// Read a local Warcraft combat log while the game can append or rotate it.
/// Only this reader relaxes Windows sharing. All ordinary file checks still apply.
pub fn open_local_log(path: &Path) -> Result<File> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .context("Missing log name.")?
        .to_ascii_lowercase();
    ensure!(
        path.parent()
            .and_then(Path::file_name)
            .is_some_and(|s| s.eq_ignore_ascii_case("Logs"))
            && name.starts_with("wowcombatlog")
            && name.ends_with(".txt"),
        "Choose a WoWCombatLog text file in Logs."
    );
    open_existing(path, Access::CombatLog)
}

/// Bind publication and rollback to the file actually opened for inspection.
/// A rename preserves these fields. A new file at the same path does not.
#[derive(PartialEq, Eq)]
pub struct LocalFileStamp {
    id: (u64, u64),
    bytes: u64,
    modified: std::time::SystemTime,
}

impl LocalFileStamp {
    pub fn capture(file: &File) -> Result<Self> {
        let metadata = file.metadata()?;
        Ok(Self {
            id: identity(file)?,
            bytes: metadata.len(),
            modified: metadata.modified()?,
        })
    }

    /// Flush the verified copy before committing its index row. On Windows,
    /// FlushFileBuffers needs write access, so close the read-only verification
    /// handle first and check the new handle against its original identity.
    pub fn flush(path: &Path, verified: File, bytes: u64) -> Result<Self> {
        let copy = Self::capture(&verified)?;
        ensure!(copy.bytes == bytes, "The imported file changed size.");
        drop(verified);
        let output = open_existing(path, Access::Flush)?;
        ensure!(
            copy == Self::capture(&output)?,
            "The imported file changed."
        );
        output.sync_all()?;
        Ok(copy)
    }

    pub fn open(&self, path: &Path) -> Result<File> {
        let file = open_local_file(path)?;
        ensure!(*self == Self::capture(&file)?, "The media file changed.");
        Ok(file)
    }
}

/// Volume and file identity of a checked single-link file. Stable across a rename.
pub fn identity(file: &File) -> Result<(u64, u64)> {
    let metadata = file.metadata()?;
    check_metadata(&metadata)?;
    ensure!(metadata.is_file(), "Expected an ordinary file.");
    platform::identity(file)
}

/// Exclusively create a single local file without following links.
pub fn create_file(path: &Path) -> Result<File> {
    check_path(path)?;
    let file = platform::open(path, Access::Create)?;
    identity(&file)?;
    Ok(file)
}

pub(super) fn create_dir(path: &Path) -> Result<()> {
    check_path(path)?;
    platform::create_dir(path)
}

// On Unix, syncing an individual media file does not ensure that its new
// directory entry survives a crash. Open the directory without following links.
#[cfg(unix)]
pub(super) fn sync_dir(path: &Path) -> Result<()> {
    check_path(path)?;
    platform::directory(path)?.sync_all()?;
    Ok(())
}

/// Volume and directory identity after checking each path component.
pub fn directory_id(path: &Path) -> Result<(u64, u64)> {
    check_path(path)?;
    ensure!(path.is_dir(), "Expected an ordinary directory.");
    platform::directory_id(path)
}

pub(super) fn space(dir: &Path) -> Result<(u64, u64)> {
    check_path(dir)?;
    ensure!(dir.is_dir(), "Expected an existing local directory.");
    platform::space(dir)
}

#[cfg(unix)]
mod platform {
    use super::*;
    use rustix::fs::{mkdirat, openat, statfs, statvfs, Mode, OFlags};
    use std::os::unix::fs::MetadataExt;

    pub(super) fn check_volume(path: &Path) -> Result<()> {
        ensure!(
            !path.as_os_str().as_encoded_bytes().starts_with(b"//"),
            "Network paths are unsupported."
        );
        Ok(())
    }

    pub(super) fn check_mount(path: &Path) -> Result<()> {
        #[cfg(target_os = "macos")]
        let local = statfs(path)?.f_flags & libc::MNT_LOCAL as u32 != 0;
        #[cfg(target_os = "linux")]
        let local = [
            libc::EXT4_SUPER_MAGIC as u32,
            libc::BTRFS_SUPER_MAGIC as u32,
            libc::F2FS_SUPER_MAGIC as u32,
            libc::TMPFS_MAGIC as u32,
            libc::MSDOS_SUPER_MAGIC as u32,
            libc::OVERLAYFS_SUPER_MAGIC as u32,
            0x58465342, // XFS
        ]
        .contains(&(statfs(path)?.f_type as u32));
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let local = false;
        ensure!(local, "Choose a local volume.");
        Ok(())
    }

    // Anchor each descent to the directory already opened. A link substituted
    // after the initial metadata checks must never redirect a read or a write.
    pub(super) fn directory(path: &Path) -> Result<File> {
        let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let mut dir = rustix::fs::open("/", flags, Mode::empty())?;
        for component in path.components() {
            if let Component::Normal(name) = component {
                dir = openat(&dir, name, flags, Mode::empty())?;
            }
        }
        Ok(File::from(dir))
    }

    pub(super) fn open(path: &Path, mode: Access) -> Result<File> {
        let access = match mode {
            Access::Create => OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL,
            Access::Read | Access::CombatLog => OFlags::RDONLY,
            Access::Flush => OFlags::RDWR,
        };
        Ok(openat(
            directory(path.parent().context("Missing parent.")?)?,
            path.file_name().context("Missing file name.")?,
            access | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
            Mode::RUSR | Mode::WUSR,
        )?
        .into())
    }

    pub(super) fn create_dir(path: &Path) -> Result<()> {
        mkdirat(
            directory(path.parent().context("Missing parent.")?)?,
            path.file_name().context("Missing directory name.")?,
            Mode::RWXU,
        )?;
        Ok(())
    }

    pub(super) fn identity(file: &File) -> Result<(u64, u64)> {
        let metadata = file.metadata()?;
        ensure!(metadata.nlink() == 1, "Hard-linked files are unsupported.");
        Ok((metadata.dev(), metadata.ino()))
    }

    pub(super) fn directory_id(path: &Path) -> Result<(u64, u64)> {
        let metadata = fs::symlink_metadata(path)?;
        ensure!(metadata.is_dir(), "Expected a directory.");
        Ok((metadata.dev(), metadata.ino()))
    }

    pub(super) fn space(dir: &Path) -> Result<(u64, u64)> {
        let volume = statvfs(dir)?;
        Ok((
            fs::metadata(dir)?.dev(),
            volume.f_bavail.saturating_mul(volume.f_frsize),
        ))
    }
}

#[cfg(windows)]
mod platform {
    use super::*;
    use std::os::windows::{ffi::OsStrExt, fs::OpenOptionsExt, io::AsRawHandle};
    use std::path::Prefix;
    use windows_sys::Win32::{
        Storage::FileSystem::{
            GetDiskFreeSpaceExW, GetDriveTypeW, GetFileInformationByHandle,
            BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        },
        System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
    };

    fn drive(path: &Path) -> Result<u8> {
        if let Some(Component::Prefix(prefix)) = path.components().next() {
            if let Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) = prefix.kind() {
                return Ok(letter.to_ascii_uppercase());
            }
        }
        anyhow::bail!("Choose a local drive.");
    }

    pub(super) fn check_volume(path: &Path) -> Result<()> {
        let root = [u16::from(drive(path)?), 58, 92, 0];
        // SAFETY: root is a NUL-terminated drive letter, colon and backslash.
        let kind = unsafe { GetDriveTypeW(root.as_ptr()) };
        ensure!(
            matches!(kind, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK),
            "Choose a local drive."
        );
        Ok(())
    }

    // Hold ancestors without FILE_SHARE_DELETE until the leaf is opened.
    fn pin_parents(path: &Path) -> Result<Vec<File>> {
        let mut pins = Vec::new();
        let mut dir = std::path::PathBuf::new();
        for component in path.parent().context("Missing parent.")?.components() {
            dir.push(component);
            if let Component::Normal(_) = component {
                let pin = File::options()
                    .access_mode(FILE_READ_ATTRIBUTES)
                    .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                    .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(&dir)?;
                let metadata = pin.metadata()?;
                check_metadata(&metadata)?;
                ensure!(metadata.is_dir(), "Expected a directory.");
                pins.push(pin);
            }
        }
        Ok(pins)
    }

    pub(super) fn open(path: &Path, mode: Access) -> Result<File> {
        let _pins = pin_parents(path)?;
        let share = if mode == Access::CombatLog {
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE
        } else {
            FILE_SHARE_READ
        };
        Ok(File::options()
            // Destination handles also supply the identity used for rollback.
            .read(true)
            .write(matches!(mode, Access::Create | Access::Flush))
            .create_new(mode == Access::Create)
            .share_mode(share)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?)
    }

    pub(super) fn create_dir(path: &Path) -> Result<()> {
        let _pins = pin_parents(path)?;
        Ok(fs::create_dir(path)?)
    }

    pub(super) fn identity(file: &File) -> Result<(u64, u64)> {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the live file handle and writable structure span this call.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        ensure!(
            info.nNumberOfLinks == 1,
            "Hard-linked files are unsupported."
        );
        Ok((
            u64::from(info.dwVolumeSerialNumber),
            (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow),
        ))
    }

    pub(super) fn directory_id(path: &Path) -> Result<(u64, u64)> {
        // Only newly created subdirectories need identities for rollback.
        let pins = pin_parents(&path.join("child"))?;
        identity(pins.last().context("Missing directory handle.")?)
    }

    pub(super) fn space(dir: &Path) -> Result<(u64, u64)> {
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let mut free = 0;
        // SAFETY: path is NUL terminated, free is writable and the optional outputs are null.
        if unsafe {
            GetDiskFreeSpaceExW(
                path.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        } == 0
        {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok((u64::from(drive(dir)?), free))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::archive::local_file_id;
    use std::io::{Read, Write};

    #[test]
    fn combat_log_reader_is_read_only_and_allows_append_and_rotation() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().canonicalize().unwrap().join("Logs");
        fs::create_dir(&logs).unwrap();
        let path = logs.join("WoWCombatLog.txt");
        let mut writer = File::options()
            .append(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let mut reader = open_local_log(&path).unwrap();
        let id = local_file_id(&reader).unwrap();
        #[cfg(windows)]
        assert!(
            open_local_file(&path).is_err(),
            "ordinary imports must deny active writers"
        );
        assert!(reader.write_all(b"no").is_err());
        writer.write_all(b"line").unwrap();
        let mut bytes = [0; 4];
        reader.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"line");
        drop(writer);
        let rotated = logs.join("WoWCombatLog-121426_120000.txt");
        fs::rename(&path, &rotated).unwrap();
        fs::write(&path, b"next").unwrap();
        assert_eq!(
            local_file_id(&open_local_log(&rotated).unwrap()).unwrap(),
            id
        );
        assert_ne!(local_file_id(&open_local_log(&path).unwrap()).unwrap(), id);
    }

    #[test]
    fn combat_log_sharing_is_scoped_to_regular_single_link_logs() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().canonicalize().unwrap();
        let logs = base.join("Logs");
        fs::create_dir(&logs).unwrap();
        for path in [
            base.join("WoWCombatLog.txt"),
            logs.join("other.txt"),
            logs.join("WoWCombatLog.mp4"),
        ] {
            fs::write(&path, b"sample").unwrap();
            assert!(open_local_log(&path).is_err());
        }
        let linked = logs.join("WoWCombatLog.txt");
        fs::hard_link(logs.join("other.txt"), &linked).unwrap();
        assert!(open_local_log(&linked).is_err());
    }
}
