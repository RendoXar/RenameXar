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
    Foundation::HANDLE,
    Storage::FileSystem::{
        FileIdInfo, FileRenameInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
        GetFinalPathNameByHandleW, SetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_INFO, FILE_READ_ATTRIBUTES, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    },
};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Identity {
    pub volume: u64,
    pub file: [u8; 16],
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

fn actual_path(file: &File) -> io::Result<std::path::PathBuf> {
    let mut buffer = vec![0u16; 512];
    loop {
        let n = unsafe {
            GetFinalPathNameByHandleW(handle(file), buffer.as_mut_ptr(), buffer.len() as u32, 0)
        } as usize;
        if n == 0 {
            return Err(io::Error::last_os_error());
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
        return Err(io::Error::last_os_error());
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
        return Err(io::Error::last_os_error());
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

    /// Check that the opened file is a regular, single-link directory entry,
    /// not an alias/reparse point. DELETE access is acquired only for execution.
    pub fn open_source(&self, name: &str, for_rename: bool) -> io::Result<Source> {
        crate::planner::validate_name(name).map_err(invalid)?;
        let current = Self::open(&self.path)?;
        if current.id != self.id {
            return Err(invalid("Directory identity changed"));
        }
        let access = FILE_READ_ATTRIBUTES | if for_rename { 0x0001_0000 } else { 0 };
        let file = OpenOptions::new()
            .access_mode(access)
            .share_mode(if for_rename {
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
            directory: self.id.clone(),
        })
    }
}

pub struct Source {
    file: File,
    id: Identity,
    for_rename: bool,
    directory: Identity,
}

impl Source {
    pub fn stamp(&self) -> io::Result<Stamp> {
        stamp(&self.file)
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
    /// held directory handle. Windows refuses an occupied target at the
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
        if identity(&self.file)? != *expected || identity(&directory.file)? != directory.id {
            return Err(invalid("Identity changed"));
        }
        let info = information(&self.file)?;
        if info.nNumberOfLinks != 1
            || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
        {
            return Err(invalid("Source type or link count changed"));
        }
        crate::planner::validate_name(target).map_err(invalid)?;
        let wide: Vec<u16> = std::ffi::OsStr::new(target).encode_wide().collect();
        // FILE_RENAME_INFO starts with a 4-byte union, HANDLE, byte count,
        // followed by a variable UTF-16 name. Use native alignment and
        // explicit zero initialization, including the no-replace flag.
        #[repr(C)]
        struct RenameInfo {
            flags: u32,
            root: HANDLE,
            name_length: u32,
            name: [u16; 1],
        }
        let name_bytes = wide.len() * size_of::<u16>();
        let length = size_of::<RenameInfo>() + name_bytes;
        let mut storage = vec![0usize; length.div_ceil(size_of::<usize>())];
        let ptr = storage.as_mut_ptr().cast::<RenameInfo>();
        unsafe {
            (*ptr).flags = 0;
            (*ptr).root = handle(&directory.file);
            (*ptr).name_length = name_bytes as u32;
            std::ptr::copy_nonoverlapping(
                wide.as_ptr(),
                storage
                    .as_mut_ptr()
                    .cast::<u8>()
                    .add(offset_of!(RenameInfo, name))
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
                return Err(io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_no_replace_and_identity_guard() {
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
        {
            let directory = Directory::open(&path).unwrap();
            let source = directory.open_source("a.txt", true).unwrap();
            let wrong = Identity {
                volume: 0,
                file: [0; 16],
            };
            assert!(source
                .rename_no_replace(&directory, &wrong, "b.txt")
                .is_err());
            assert!(source
                .rename_no_replace(&directory, source.identity(), "occupied.txt")
                .is_err());
            assert!(!path.join("b.txt").exists());
            source
                .rename_no_replace(&directory, source.identity(), "b.txt")
                .unwrap();
        }
        assert!(!path.join("a.txt").exists());
        assert_eq!(std::fs::read(path.join("b.txt")).unwrap(), b"original");
        assert_eq!(
            std::fs::read(path.join("occupied.txt")).unwrap(),
            b"untouched"
        );
        std::fs::remove_file(path.join("b.txt")).unwrap();
        std::fs::remove_file(path.join("occupied.txt")).unwrap();
        std::fs::remove_dir(path).unwrap();
    }
}
