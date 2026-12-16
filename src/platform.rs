//! Windows primitives. Not a complete executor; only call a rename after
//! durable intent logging and confirmation of the frozen plan.
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io;
use std::mem::{offset_of, size_of};
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::{MetadataExt, OpenOptionsExt},
    io::AsRawHandle,
};
use std::path::Path;
use windows_sys::Win32::{
    Foundation::{FILETIME, HANDLE},
    Storage::FileSystem::{
        FileDispositionInfo, FileIdInfo, FileRenameInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx, GetFinalPathNameByHandleW, GetVolumeInformationByHandleW,
        SetFileInformationByHandle, SetFileTime, BY_HANDLE_FILE_INFORMATION, FILE_ADD_FILE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO,
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_ID_INFO,
        FILE_READ_ATTRIBUTES, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_TRAVERSE,
        FILE_WRITE_ATTRIBUTES,
    },
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub volume: u64,
    pub file: [u8; 16],
}

#[derive(Debug)]
struct NativeFailure {
    api: &'static str,
    error: io::Error,
}

impl std::fmt::Display for NativeFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.api, self.error)
    }
}

impl std::error::Error for NativeFailure {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

fn native_error(api: &'static str) -> io::Error {
    let error = io::Error::last_os_error();
    io::Error::new(error.kind(), NativeFailure { api, error })
}

fn handle(file: &File) -> HANDLE {
    file.as_raw_handle() as HANDLE
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stamp {
    pub id: Identity,
    pub size: u64,
    pub written: u64,
    pub created: u64,
}

fn stamp(file: &File) -> io::Result<Stamp> {
    let info = information(file)?;
    Ok(Stamp {
        id: identity(file)?,
        size: (u64::from(info.nFileSizeHigh) << 32) | u64::from(info.nFileSizeLow),
        written: (u64::from(info.ftLastWriteTime.dwHighDateTime) << 32)
            | u64::from(info.ftLastWriteTime.dwLowDateTime),
        created: (u64::from(info.ftCreationTime.dwHighDateTime) << 32)
            | u64::from(info.ftCreationTime.dwLowDateTime),
    })
}

// Restore only the creation time on the same verified file handle. Passing
// null for the other timestamps leaves them unchanged.
fn set_creation_time(file: &File, created: u64) -> io::Result<()> {
    let time = FILETIME {
        dwLowDateTime: created as u32,
        dwHighDateTime: (created >> 32) as u32,
    };
    if unsafe { SetFileTime(handle(file), &time, std::ptr::null(), std::ptr::null()) } == 0 {
        return Err(native_error("SetFileTime(CreationTime)"));
    }
    Ok(())
}

fn actual_path(file: &File) -> io::Result<std::path::PathBuf> {
    let mut buffer = vec![0u16; 512];
    loop {
        let n = unsafe {
            GetFinalPathNameByHandleW(handle(file), buffer.as_mut_ptr(), buffer.len() as u32, 0)
        } as usize;
        if n == 0 {
            return Err(native_error("GetFinalPathNameByHandleW"));
        }
        if n < buffer.len() {
            buffer.truncate(n);
            return Ok(std::path::PathBuf::from(std::ffi::OsString::from_wide(
                &buffer,
            )));
        }
        if n > 32768 {
            return Err(invalid("Native path too long"));
        }
        buffer.resize(n + 1, 0);
    }
}

pub fn reject_reparse_ancestors(path: &Path) -> io::Result<()> {
    for entry in path.ancestors().filter(|p| p.has_root()) {
        if std::fs::symlink_metadata(entry)?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(invalid("Reparse path is not supported"));
        }
    }
    Ok(())
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn information(file: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    // All fields are integer values; the API initializes them on success.
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    if unsafe { GetFileInformationByHandle(handle(file), &mut info) } == 0 {
        return Err(native_error("GetFileInformationByHandle"));
    }
    Ok(info)
}

fn identity(file: &File) -> io::Result<Identity> {
    let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    if unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(native_error("GetFileInformationByHandleEx(FileIdInfo)"));
    }
    Ok(Identity {
        volume: info.VolumeSerialNumber,
        file: info.FileId.Identifier,
    })
}

/// Hold the destination directory open without delete sharing. Reject reparse
/// points at this level. Full ancestor/path checks belong to preflight.
pub struct Directory {
    file: File,
    path: std::path::PathBuf,
    id: Identity,
}

impl Directory {
    pub fn open(path: &Path) -> io::Result<Self> {
        if !path.is_absolute() {
            return Err(invalid("Directory must be absolute"));
        }
        reject_reparse_ancestors(path)?;
        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | 0x20) // FILE_TRAVERSE
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let info = information(&file)?;
        if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
            || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
        {
            return Err(invalid("Not a regular directory"));
        }
        let id = identity(&file)?;
        Ok(Self {
            file,
            path: path.to_owned(),
            id,
        })
    }

    pub fn identity(&self) -> &Identity {
        &self.id
    }

    /// Check directory access and the actual volume's component limit.
    /// This does not promise that later ACLs or sharing conditions stay fixed.
    pub fn target_limit(&self) -> io::Result<usize> {
        let writable = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE | FILE_ADD_FILE)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&self.path)?;
        if identity(&writable)? != self.id {
            return Err(invalid("Target directory identity changed"));
        }
        let mut maximum = 0u32;
        if unsafe {
            GetVolumeInformationByHandleW(
                handle(&writable),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                &mut maximum,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                0,
            )
        } == 0
        {
            return Err(native_error("GetVolumeInformationByHandleW"));
        }
        if maximum == 0 {
            return Err(invalid("Unknown volume name limit"));
        }
        Ok(maximum as usize)
    }

    pub fn validate_target(&self, target: &str, component_limit: usize) -> io::Result<()> {
        crate::planner::validate_name(target).map_err(invalid)?;
        if target.encode_utf16().count() > component_limit
            || self.path.join(target).as_os_str().encode_wide().count() >= 32767
        {
            return Err(invalid("Target exceeds volume or native path limit"));
        }
        Ok(())
    }

    /// Pin the full parent chain for the absolute Win32 target form.
    /// Open from root to leaf, reject reparse points and deny delete sharing.
    /// The kernel opens the rename target directory for FILE_WRITE_DATA.
    /// Denying write sharing here would block our own native rename.
    fn pin_path(&self) -> io::Result<(std::path::PathBuf, Vec<File>)> {
        let path = actual_path(&self.file)?;
        let mut chain: Vec<_> = path.ancestors().filter(|p| p.has_root()).collect();
        chain.reverse();
        let mut pins = Vec::with_capacity(chain.len());
        for entry in chain {
            let file = OpenOptions::new()
                .access_mode(FILE_READ_ATTRIBUTES | FILE_TRAVERSE)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(entry)?;
            let info = information(&file)?;
            if info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY == 0
                || info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0
            {
                return Err(invalid("Unsafe target ancestor"));
            }
            pins.push(file);
        }
        let leaf = pins
            .last()
            .ok_or_else(|| invalid("Missing pinned directory"))?;
        if identity(leaf)? != self.id
            || actual_path(leaf)? != path
            || actual_path(&self.file)? != path
        {
            return Err(invalid("Target directory path or identity changed"));
        }
        Ok((path, pins))
    }

    /// Check that the opened file is a regular, single-link directory entry,
    /// not an alias/reparse point. DELETE access is acquired only for execution.
    pub fn open_source(&self, name: &str, for_rename: bool) -> io::Result<Source> {
        self.open_checked(name, for_rename, false)
    }

    /// Only application metadata readers may request data access.
    pub fn open_metadata(&self, name: &str, mutate: bool) -> io::Result<Source> {
        self.open_checked(name, mutate, true)
    }

    fn open_checked(&self, name: &str, for_rename: bool, metadata: bool) -> io::Result<Source> {
        crate::planner::validate_name(name).map_err(invalid)?;
        let current = Self::open(&self.path)?;
        if current.id != self.id {
            return Err(invalid("Directory identity changed"));
        }
        let access = FILE_READ_ATTRIBUTES
            | if for_rename {
                0x0001_0000 | FILE_WRITE_ATTRIBUTES
            } else {
                0
            }
            | if metadata { FILE_GENERIC_READ } else { 0 };
        let file = OpenOptions::new()
            .access_mode(access)
            .share_mode(if for_rename || metadata {
                FILE_SHARE_READ
            } else {
                FILE_SHARE_READ | FILE_SHARE_WRITE
            })
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(self.path.join(name))?;
        let info = information(&file)?;
        if info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != 0
            || info.nNumberOfLinks != 1
        {
            return Err(invalid(
                "Directories, reparse points and hard links are not supported",
            ));
        }
        let id = identity(&file)?;
        if id.volume != self.id.volume {
            return Err(invalid("Source volume differs from directory"));
        }
        let actual = actual_path(&file)?;
        if actual.file_name() != Some(std::ffi::OsStr::new(name)) {
            return Err(invalid("Source spelling or alias changed"));
        }
        let parent = actual
            .parent()
            .ok_or_else(|| invalid("Missing source parent"))?;
        if Self::open(parent)?.id != self.id {
            return Err(invalid("Source parent changed"));
        }
        Ok(Source {
            file,
            id,
            for_rename,
            metadata,
            directory: self.id.clone(),
        })
    }
}

pub struct Source {
    file: File,
    id: Identity,
    for_rename: bool,
    metadata: bool,
    directory: Identity,
}

impl Source {
    pub fn stamp(&self) -> io::Result<Stamp> {
        stamp(&self.file)
    }

    pub fn metadata_reader(&self) -> io::Result<&File> {
        if !self.metadata {
            return Err(invalid("Not an application metadata handle"));
        }
        Ok(&self.file)
    }

    /// Called only after the journal on this exact handle has been validated.
    pub fn delete_metadata(&self, directory: &Directory, name: &str) -> io::Result<()> {
        if !self.metadata || !self.for_rename || self.directory != directory.id {
            return Err(invalid("Unconfirmed metadata removal"));
        }
        let (_, _pins) = directory.pin_path()?;
        self.verify_location(directory, name)?;
        self.verify_identity_and_type(&self.id)?;
        let info = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        if unsafe {
            SetFileInformationByHandle(
                handle(&self.file),
                FileDispositionInfo,
                (&info as *const FILE_DISPOSITION_INFO).cast(),
                size_of::<FILE_DISPOSITION_INFO>() as u32,
            )
        } == 0
        {
            return Err(native_error(
                "SetFileInformationByHandle(FileDispositionInfo)",
            ));
        }
        Ok(())
    }

    /// Cross-directory movement is restricted to validated application metadata.
    pub fn move_metadata(&self, from: &Directory, to: &Directory, name: &str) -> io::Result<()> {
        self.move_metadata_as(from, to, name, name)
    }

    /// Only for validated application-owned data and updater executables.
    pub fn move_metadata_as(
        &self,
        from: &Directory,
        to: &Directory,
        source_name: &str,
        target_name: &str,
    ) -> io::Result<()> {
        if !self.metadata
            || !self.for_rename
            || self.directory != from.id
            || self.id.volume != to.id.volume
        {
            return Err(invalid("Unconfirmed metadata movement"));
        }
        let (_, _source_pins) = from.pin_path()?;
        self.verify_location(from, source_name)?;
        self.verify_identity_and_type(&self.id)?;
        self.rename_into(to, target_name)
    }

    fn verify_identity_and_type(&self, expected: &Identity) -> io::Result<()> {
        if identity(&self.file)? != *expected {
            return Err(invalid("Identity changed"));
        }
        let info = information(&self.file)?;
        if info.nNumberOfLinks != 1
            || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
        {
            return Err(invalid("Source type or link count changed"));
        }
        Ok(())
    }

    pub fn verify_location(&self, directory: &Directory, name: &str) -> io::Result<()> {
        let actual = actual_path(&self.file)?;
        if actual.file_name() != Some(std::ffi::OsStr::new(name)) {
            return Err(invalid("Unexpected actual filename"));
        }
        let parent = actual
            .parent()
            .ok_or_else(|| invalid("Missing source parent"))?;
        if Directory::open(parent)?.id != directory.id {
            return Err(invalid("Unexpected actual parent"));
        }
        Ok(())
    }

    pub fn identity(&self) -> &Identity {
        &self.id
    }

    /// Perform only the confirmed single step into a leaf name under the
    /// verified and pinned directory path. Windows refuses an occupied target at the
    /// operation itself (ReplaceIfExists == FALSE).
    /// Caller must log intent before calling and reconcile actual paths after.
    pub fn rename_no_replace(
        &self,
        directory: &Directory,
        expected: &Identity,
        target: &str,
    ) -> io::Result<()> {
        if !self.for_rename || self.directory != directory.id || &self.id != expected {
            return Err(invalid("Unconfirmed source or directory identity"));
        }
        self.verify_identity_and_type(expected)?;
        let (parent, _pins) = directory.pin_path()?;
        let source_path = actual_path(&self.file)?;
        if source_path.parent() != Some(parent.as_path()) {
            return Err(invalid("Source left the confirmed directory"));
        }
        self.rename_into(directory, target)
    }

    fn rename_into(&self, directory: &Directory, target: &str) -> io::Result<()> {
        crate::planner::validate_name(target).map_err(invalid)?;
        let (parent, _pins) = directory.pin_path()?;
        // Documented Win32 absolute-path form, still bound to the source
        // handle. No second attempt and no path-based overwrite fallback.
        let before = self.stamp()?;
        let destination = parent.join(target);
        let mut wide: Vec<u16> = destination.as_os_str().encode_wide().collect();
        if wide.len() >= 32767 {
            return Err(invalid("Native target path too long"));
        }
        let name_bytes = wide.len() * size_of::<u16>();
        wide.push(0);
        let length = (offset_of!(FILE_RENAME_INFO, FileName) + wide.len() * size_of::<u16>())
            .max(size_of::<FILE_RENAME_INFO>());
        let mut storage = vec![0usize; length.div_ceil(size_of::<usize>())];
        let ptr = storage.as_mut_ptr().cast::<FILE_RENAME_INFO>();
        unsafe {
            (*ptr).Anonymous.Flags = 0;
            (*ptr).RootDirectory = std::ptr::null_mut();
            (*ptr).FileNameLength = name_bytes as u32;
            std::ptr::copy_nonoverlapping(
                wide.as_ptr(),
                storage
                    .as_mut_ptr()
                    .cast::<u8>()
                    .add(offset_of!(FILE_RENAME_INFO, FileName))
                    .cast::<u16>(),
                wide.len(),
            );
            if SetFileInformationByHandle(
                handle(&self.file),
                FileRenameInfo,
                ptr.cast(),
                length as u32,
            ) == 0
            {
                return Err(native_error("SetFileInformationByHandle(FileRenameInfo)"));
            }
        }
        self.verify_location(directory, target)?;
        self.verify_identity_and_type(&before.id)?;
        self.preserve_stamp(&before)
    }

    fn preserve_stamp(&self, before: &Stamp) -> io::Result<()> {
        let after = self.stamp()?;
        // NTFS name tunneling may inherit the creation time cached under
        // a recently vacated target name. Never accept changes to identity,
        // size or last-write time and never rewrite those fields.
        if after.id != before.id || after.size != before.size || after.written != before.written {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unexpected metadata after native rename: {before:?} -> {after:?}"),
            ));
        }
        if after.created != before.created {
            set_creation_time(&self.file, before.created)?;
            let restored = self.stamp()?;
            if &restored != before {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Creation time preservation failed: {before:?} -> {restored:?}"),
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "renamexar-native-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("a.txt"), b"original").unwrap();
        std::fs::write(path.join("occupied.txt"), b"untouched").unwrap();
        std::fs::canonicalize(path).unwrap()
    }

    fn assert_unchanged(path: &Path) {
        assert_eq!(std::fs::read(path.join("a.txt")).unwrap(), b"original");
        assert_eq!(
            std::fs::read(path.join("occupied.txt")).unwrap(),
            b"untouched"
        );
        assert!(!path.join("b.txt").exists());
    }

    fn clean(path: &Path, name: &str) {
        std::fs::remove_file(path.join(name)).unwrap();
        std::fs::remove_file(path.join("occupied.txt")).unwrap();
        std::fs::remove_dir(path).unwrap();
    }

    #[test]
    fn sdk_rename_layout() {
        assert_eq!(size_of::<FILE_RENAME_INFO>(), 24);
        assert_eq!(offset_of!(FILE_RENAME_INFO, FileName), 20);
        assert_eq!(offset_of!(FILE_RENAME_INFO, RootDirectory), 8);
        assert_eq!(offset_of!(FILE_RENAME_INFO, FileNameLength), 16);
    }

    #[test]
    fn native_wrong_identity_rejected_before_mutation() {
        let path = fixture();
        {
            let directory = Directory::open(&path).unwrap();
            let source = directory.open_source("a.txt", true).unwrap();
            let before = source.stamp().unwrap();
            let wrong = Identity {
                volume: 0,
                file: [0; 16],
            };
            let error = source
                .rename_no_replace(&directory, &wrong, "b.txt")
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                "Unconfirmed source or directory identity"
            );
            assert_eq!(source.stamp().unwrap(), before);
            assert_unchanged(&path);
        }
        clean(&path, "a.txt");
    }

    #[test]
    fn native_occupied_target_rejected_without_overwrite() {
        let path = fixture();
        {
            let directory = Directory::open(&path).unwrap();
            let occupied = directory.open_source("occupied.txt", false).unwrap();
            let expected = occupied.stamp().unwrap();
            // The target must not be locked by the test itself.
            drop(occupied);
            let source = directory.open_source("a.txt", true).unwrap();
            let before = source.stamp().unwrap();
            let error = source
                .rename_no_replace(&directory, source.identity(), "occupied.txt")
                .unwrap_err();
            let native = error
                .get_ref()
                .and_then(|e| e.downcast_ref::<NativeFailure>())
                .expect("Expected native collision, not an earlier unrelated failure");
            assert_eq!(native.api, "SetFileInformationByHandle(FileRenameInfo)");
            assert!(
                matches!(native.error.raw_os_error(), Some(80 | 183)),
                "{error}"
            );
            assert_eq!(source.stamp().unwrap(), before);
            assert_eq!(
                directory
                    .open_source("occupied.txt", false)
                    .unwrap()
                    .stamp()
                    .unwrap(),
                expected
            );
            assert_unchanged(&path);
        }
        clean(&path, "a.txt");
    }

    #[test]
    fn pinned_directory_permits_target_write_access_but_not_delete() {
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_DELETE;
        let path = fixture();
        {
            let directory = Directory::open(&path).unwrap();
            let (_path, _pins) = directory.pin_path().unwrap();
            // The same directory must remain openable for creating the new
            // entry, but another caller must not acquire DELETE access.
            assert!(directory.target_limit().is_ok());
            let deletion = OpenOptions::new()
                .access_mode(0x0001_0000)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(&path);
            assert_eq!(deletion.unwrap_err().raw_os_error(), Some(32));
        }
        clean(&path, "a.txt");
    }

    #[test]
    fn native_reused_name_preserves_distinct_creation_times() {
        let path = fixture();
        let directory = Directory::open(&path).unwrap();
        let a = directory.open_source("a.txt", true).unwrap();
        let b = directory.open_source("occupied.txt", true).unwrap();
        // Distinct creation times expose name tunneling without relying on
        // scheduler timing or changing machine-wide filesystem settings.
        set_creation_time(&a.file, 132_000_000_000_000_000).unwrap();
        set_creation_time(&b.file, 133_000_000_000_000_000).unwrap();
        drop(a);
        drop(b);
        let a = directory.open_source("a.txt", true).unwrap();
        let b = directory.open_source("occupied.txt", true).unwrap();
        let a_before = a.stamp().unwrap();
        let b_before = b.stamp().unwrap();
        assert_ne!(a_before.created, b_before.created);
        b.rename_no_replace(&directory, b.identity(), "b.txt")
            .unwrap();
        drop(b);
        a.rename_no_replace(&directory, a.identity(), "occupied.txt")
            .unwrap();
        drop(a);
        assert_eq!(
            directory
                .open_source("occupied.txt", false)
                .unwrap()
                .stamp()
                .unwrap(),
            a_before
        );
        assert_eq!(
            directory
                .open_source("b.txt", false)
                .unwrap()
                .stamp()
                .unwrap(),
            b_before
        );
        assert_eq!(
            std::fs::read(path.join("occupied.txt")).unwrap(),
            b"original"
        );
        assert_eq!(std::fs::read(path.join("b.txt")).unwrap(), b"untouched");
        drop(directory);
        clean(&path, "b.txt");
    }

    #[test]
    fn native_free_target_preserves_identity_and_bytes() {
        let path = fixture();
        {
            let directory = Directory::open(&path).unwrap();
            let source = directory.open_source("a.txt", true).unwrap();
            let before = source.stamp().unwrap();
            source
                .rename_no_replace(&directory, source.identity(), "b.txt")
                .unwrap();
            assert_eq!(source.stamp().unwrap(), before);
            source.verify_location(&directory, "b.txt").unwrap();
        }
        assert!(!path.join("a.txt").exists());
        assert_eq!(std::fs::read(path.join("b.txt")).unwrap(), b"original");
        assert_eq!(
            std::fs::read(path.join("occupied.txt")).unwrap(),
            b"untouched"
        );
        clean(&path, "b.txt");
    }
}
