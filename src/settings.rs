//! Only application-owned preferences beside the executable. No fallback.
use crate::rules::{Engine, Entry, Rule};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

const MAX_BYTES: u64 = 2 * 1024 * 1024;
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub name: String,
    pub rules: Vec<Entry>,
    pub per_folder: bool,
}
impl Profile {
    pub fn validate(&self) -> io::Result<()> {
        if self.name.trim().is_empty()
            || self.name.chars().count() > 80
            || self.name.chars().any(char::is_control)
            || self.rules.is_empty()
            || self.rules.len() > 128
        {
            return Err(invalid("Invalid profile"));
        }
        // Validate even disabled rules so re-enabling a saved rule is safe.
        let enabled: Vec<_> = self
            .rules
            .iter()
            .cloned()
            .map(|mut e| {
                e.enabled = true;
                e
            })
            .collect();
        Engine::new(&enabled).map_err(invalid)?;
        Ok(())
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    schema: u32,
    pub english: bool,
    pub history_limit: usize,
    pub check_updates: bool,
    pub profiles: Vec<Profile>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            schema: 1,
            english: false,
            history_limit: 20,
            check_updates: false,
            profiles: Vec::new(),
        }
    }
}
impl Settings {
    pub fn validate(&self) -> io::Result<()> {
        if self.schema != 1
            || !(1..=1000).contains(&self.history_limit)
            || self.profiles.len() > 128
        {
            return Err(invalid("Unsupported settings"));
        }
        let mut names = std::collections::HashSet::new();
        for p in &self.profiles {
            p.validate()?;
            if !names.insert(p.name.to_uppercase()) {
                return Err(invalid("Duplicate profile name"));
            }
        }
        Ok(())
    }
    pub fn samples(english: bool) -> Vec<Profile> {
        vec![
            Profile {
                name: if english {
                    "Number files"
                } else {
                    "Dateien nummerieren"
                }
                .into(),
                rules: vec![Entry {
                    enabled: true,
                    rule: Rule::Number {
                        start: 1,
                        step: 1,
                        digits: 3,
                    },
                }],
                per_folder: false,
            },
            Profile {
                name: if english {
                    "Clean names"
                } else {
                    "Namen bereinigen"
                }
                .into(),
                rules: vec![Entry {
                    enabled: true,
                    rule: Rule::Clean,
                }],
                per_folder: false,
            },
        ]
    }
}
fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}
pub fn program_dir() -> io::Result<PathBuf> {
    let exe = fs::canonicalize(std::env::current_exe()?)?;
    exe.parent()
        .map(Path::to_owned)
        .ok_or_else(|| invalid("Missing program directory"))
}
fn regular(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        let parent = path.parent().ok_or_else(|| invalid("Missing parent"))?;
        let dir = crate::platform::Directory::open(parent)?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("Invalid settings name"))?;
        let _source = dir.open_source(name, false)?;
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(invalid("Not a regular application settings file"));
    }
    Ok(())
}
#[derive(PartialEq, Eq)]
struct Snapshot {
    bytes: Vec<u8>,
    #[cfg(windows)]
    stamp: crate::platform::Stamp,
}

fn snapshot(path: &Path) -> io::Result<Snapshot> {
    let mut bytes = Vec::new();
    #[cfg(windows)]
    let stamp = {
        let dir = crate::platform::Directory::open(
            path.parent()
                .ok_or_else(|| invalid("Missing settings parent"))?,
        )?;
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("Invalid settings filename"))?;
        let source = dir.open_metadata(name, false)?;
        let before = source.stamp()?;
        source
            .metadata_reader()?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
        if source.stamp()? != before {
            return Err(invalid("Settings changed while reading"));
        }
        before
    };
    #[cfg(not(windows))]
    {
        regular(path)?;
        fs::File::open(path)?
            .take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)?;
    }
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Settings too large"));
    }
    Ok(Snapshot {
        bytes,
        #[cfg(windows)]
        stamp,
    })
}

fn decode_bytes(bytes: &[u8]) -> io::Result<Settings> {
    let s: Settings = serde_json::from_slice(bytes).map_err(io::Error::other)?;
    s.validate()?;
    Ok(s)
}

fn decode(path: &Path) -> io::Result<Settings> {
    decode_bytes(&snapshot(path)?.bytes)
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileDocument {
    format: String,
    schema: u32,
    profile: Profile,
}
pub fn import_profile(path: &Path) -> io::Result<Profile> {
    let path = std::path::absolute(path)?;
    regular(&path)?;
    let mut bytes = Vec::new();
    fs::File::open(&path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Profile too large"));
    }
    let document: ProfileDocument = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    if document.format != "RenameXar.Profile" || document.schema != 1 {
        return Err(invalid("Unsupported profile format"));
    }
    document.profile.validate()?;
    Ok(document.profile)
}
pub fn export_profile(path: &Path, profile: &Profile) -> io::Result<()> {
    profile.validate()?;
    let path = std::path::absolute(path)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| invalid("Invalid export name"))?;
    crate::planner::validate_name(name).map_err(invalid)?;
    if !name.to_ascii_lowercase().ends_with(".json") {
        return Err(invalid("Profile export requires .json"));
    }
    let parent = path
        .parent()
        .ok_or_else(|| invalid("Missing export directory"))?;
    #[cfg(windows)]
    let _directory = crate::platform::Directory::open(parent)?;
    let parent = fs::canonicalize(parent)?;
    let protected = program_dir()?.join("data").to_string_lossy().to_uppercase();
    if parent
        .ancestors()
        .any(|p| p.to_string_lossy().to_uppercase() == protected)
    {
        return Err(invalid("Cannot export into application storage"));
    }
    let path = parent.join(name);
    let bytes = serde_json::to_vec_pretty(&ProfileDocument {
        format: "RenameXar.Profile".into(),
        schema: 1,
        profile: profile.clone(),
    })
    .map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Profile too large"));
    }
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    let verified = import_profile(&path)?;
    if serde_json::to_vec(&verified).map_err(io::Error::other)?
        != serde_json::to_vec(profile).map_err(io::Error::other)?
    {
        return Err(invalid("Export verification failed"));
    }
    Ok(())
}

pub fn load() -> io::Result<Settings> {
    load_at(&program_dir()?)
}
fn load_at(program: &Path) -> io::Result<Settings> {
    let path = program.join("data/settings.json");
    match fs::symlink_metadata(&path) {
        Ok(_) => decode(&path),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(e) => Err(e),
    }
}
/// Normal preference updates compare with the state loaded by the UI.
/// An outside edit must not be silently overwritten.
pub fn save_if_current(expected: &Settings, settings: &Settings) -> io::Result<()> {
    save_at_mode(&program_dir()?, settings, Some(expected), false).map(|_| ())
}

/// Only the explicit, confirmed reset may repair an unreadable schema-1
/// configuration. Preserve the previous bytes in a named recovery backup.
pub fn reset() -> io::Result<Option<PathBuf>> {
    save_at_mode(&program_dir()?, &Settings::default(), None, true)
}

/// Unknown remnants are reported and retained; a filename is not proof of
/// ownership after a crash.
pub fn remnants() -> io::Result<Vec<PathBuf>> {
    let data = program_dir()?.join("data");
    match fs::symlink_metadata(&data) {
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    }
    #[cfg(windows)]
    let _directory = crate::platform::Directory::open(&data)?;
    let mut result = Vec::new();
    for entry in fs::read_dir(data)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(".settings-") && (name.ends_with(".tmp") || name.ends_with(".backup")) {
            result.push(entry.path());
        }
    }
    result.sort();
    Ok(result)
}

#[cfg(test)]
fn save_at(program: &Path, settings: &Settings) -> io::Result<()> {
    save_at_mode(program, settings, None, false).map(|_| ())
}

fn existing_snapshot(path: &Path) -> io::Result<Option<Snapshot>> {
    match fs::symlink_metadata(path) {
        Ok(_) => snapshot(path).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

fn save_at_mode(
    program: &Path,
    settings: &Settings,
    expected: Option<&Settings>,
    repair: bool,
) -> io::Result<Option<PathBuf>> {
    settings.validate()?;
    let bytes = serde_json::to_vec_pretty(settings).map_err(io::Error::other)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Settings too large"));
    }
    let data = program.join("data");
    match fs::create_dir(&data) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    #[cfg(windows)]
    let directory = crate::platform::Directory::open(&data)?;
    let metadata = fs::symlink_metadata(&data)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(invalid("Invalid portable storage"));
    }
    let target = data.join("settings.json");
    let existing = existing_snapshot(&target)?;
    let previous = match &existing {
        Some(old) => match decode_bytes(&old.bytes) {
            Ok(valid) => Some(valid),
            Err(error) if repair => {
                // A parseable non-RenameXar document or a future schema is
                // not ours to repair. Malformed bytes are retained verbatim.
                if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&old.bytes) {
                    if value.get("schema").and_then(|v| v.as_u64()) != Some(1) {
                        return Err(invalid("Unknown settings schema; file retained"));
                    }
                }
                let _ = error;
                None
            }
            Err(error) => return Err(error),
        },
        None => Some(Settings::default()),
    };
    if let Some(expected) = expected {
        let actual = previous
            .as_ref()
            .ok_or_else(|| invalid("Settings need repair"))?;
        if serde_json::to_vec(actual).map_err(io::Error::other)?
            != serde_json::to_vec(expected).map_err(io::Error::other)?
        {
            return Err(invalid(
                "Settings changed outside RenameXar; reopen before saving",
            ));
        }
    }
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let prefix = format!(".settings-{}-{nonce}", std::process::id());
    let temp = data.join(format!("{prefix}.tmp"));
    let backup = data.join(format!("{prefix}.backup"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    let staged = snapshot(&temp)?;
    if staged.bytes != bytes {
        return Err(invalid(format!(
            "Settings staging mismatch; retained {}",
            temp.display()
        )));
    }
    decode_bytes(&staged.bytes)?;
    // Recheck both objects immediately before replacement. ReplaceFileW
    // also retains the displaced object; an external race must not silently
    // discard its bytes.
    if existing_snapshot(&target)? != existing || snapshot(&temp)? != staged {
        return Err(invalid(format!(
            "Settings changed during save; retained {}",
            temp.display()
        )));
    }
    if fs::symlink_metadata(&backup).is_ok() {
        return Err(invalid("Settings backup destination occupied"));
    }
    replace(&temp, &target, existing.as_ref(), &backup)?;
    let verified = snapshot(&target)?;
    if verified.bytes != bytes {
        return Err(invalid(format!(
            "Settings verification failed; inspect {}",
            data.display()
        )));
    }
    decode_bytes(&verified.bytes)?;
    if let Some(old) = &existing {
        let retained = snapshot(&backup)?;
        if retained.bytes != old.bytes {
            return Err(invalid(format!(
                "Displaced configuration differed; retained {}",
                backup.display()
            )));
        }
        if repair && previous.is_none() {
            return Ok(Some(backup));
        }
        #[cfg(windows)]
        {
            // Validate and remove the backup on the very same handle.
            let name = backup
                .file_name()
                .and_then(|n| n.to_str())
                .ok_or_else(|| invalid("Invalid settings backup name"))?;
            let source = directory.open_metadata(name, true)?;
            let mut reread = Vec::new();
            source
                .metadata_reader()?
                .take(MAX_BYTES + 1)
                .read_to_end(&mut reread)?;
            if source.stamp()? != retained.stamp || reread != old.bytes {
                return Err(invalid(format!(
                    "Backup changed; retained {}",
                    backup.display()
                )));
            }
            source.delete_metadata(&directory, name)?;
        }
        #[cfg(not(windows))]
        {
            // Non-Windows is a developer-only test path.
            if snapshot(&backup)? != retained {
                return Err(invalid("Settings backup changed"));
            }
            fs::remove_file(&backup)?;
        }
    }
    Ok(None)
}

#[cfg(windows)]
fn replace(from: &Path, to: &Path, existing: Option<&Snapshot>, backup: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, ReplaceFileW, MOVEFILE_WRITE_THROUGH,
    };
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>()
    };
    let a = wide(from);
    let b = wide(to);
    let recovery = wide(backup);
    let success = unsafe {
        if existing.is_some() {
            ReplaceFileW(
                b.as_ptr(),
                a.as_ptr(),
                recovery.as_ptr(),
                0,
                std::ptr::null(),
                std::ptr::null(),
            )
        } else {
            MoveFileExW(a.as_ptr(), b.as_ptr(), MOVEFILE_WRITE_THROUGH)
        }
    };
    if success == 0 {
        let error = io::Error::last_os_error();
        return Err(io::Error::new(
            error.kind(),
            format!(
                "Settings replacement: {error}; retained staging/backup if present: {}",
                backup.display()
            ),
        ));
    }
    Ok(())
}
#[cfg(not(windows))]
fn replace(from: &Path, to: &Path, existing: Option<&Snapshot>, backup: &Path) -> io::Result<()> {
    if let Some(old) = existing {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(backup)?;
        file.write_all(&old.bytes)?;
        file.sync_all()?;
    }
    fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn portable_roundtrip_and_invalid_profiles() {
        let root = std::env::temp_dir().join(format!(
            "renamexar-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let mut s = load_at(&root).unwrap();
        assert_eq!(s.history_limit, 20);
        assert!(!root.join("data").exists());
        s.english = true;
        s.profiles = Settings::samples(true);
        save_at(&root, &s).unwrap();
        s.history_limit = 50;
        save_at(&root, &s).unwrap();
        let loaded = load_at(&root).unwrap();
        assert!(loaded.english);
        assert_eq!(loaded.history_limit, 50);
        assert_eq!(loaded.profiles.len(), 2);
        s.profiles.push(s.profiles[0].clone());
        assert!(save_at(&root, &s).is_err());
        assert_eq!(load_at(&root).unwrap().profiles.len(), 2);
        let exported = root.join("profile.json");
        export_profile(&exported, &loaded.profiles[0]).unwrap();
        assert_eq!(
            import_profile(&exported).unwrap().name,
            loaded.profiles[0].name
        );
        assert!(export_profile(&exported, &loaded.profiles[1]).is_err());
        fs::remove_file(exported).unwrap();
        let target = root.join("data/settings.json");
        let corrupt = b"{\"schema\":1,broken";
        fs::write(&target, corrupt).unwrap();
        assert!(save_at(&root, &Settings::default()).is_err());
        let backup = save_at_mode(&root, &Settings::default(), None, true)
            .unwrap()
            .expect("Corrupt original retained");
        assert_eq!(fs::read(&backup).unwrap(), corrupt);
        assert_eq!(load_at(&root).unwrap().history_limit, 20);
        fs::remove_file(backup).unwrap();

        let future = br#"{"schema":999}"#;
        fs::write(&target, future).unwrap();
        assert!(save_at_mode(&root, &Settings::default(), None, true).is_err());
        assert_eq!(fs::read(&target).unwrap(), future);

        fs::write(&target, serde_json::to_vec(&Settings::default()).unwrap()).unwrap();
        let stale = Settings {
            history_limit: 50,
            ..Settings::default()
        };
        assert!(save_at_mode(&root, &Settings::default(), Some(&stale), false).is_err());
        fs::remove_file(target).unwrap();
        fs::remove_dir(root.join("data")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
