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
fn decode(path: &Path) -> io::Result<Settings> {
    regular(path)?;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_BYTES {
        return Err(invalid("Settings too large"));
    }
    let s: Settings = serde_json::from_slice(&bytes).map_err(io::Error::other)?;
    s.validate()?;
    Ok(s)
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
pub fn save(settings: &Settings) -> io::Result<()> {
    save_at(&program_dir()?, settings)
}
fn save_at(program: &Path, settings: &Settings) -> io::Result<()> {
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
    let _directory = crate::platform::Directory::open(&data)?;
    let metadata = fs::symlink_metadata(&data)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(invalid("Invalid portable storage"));
    }
    let target = data.join("settings.json");
    let existing = match fs::symlink_metadata(&target) {
        Ok(_) => {
            decode(&target)?;
            true
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(io::Error::other)?
        .as_nanos();
    let temp = data.join(format!(".settings-{}-{nonce}.tmp", std::process::id()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = written.and_then(|_| {
        decode(&temp)?;
        replace(&temp, &target, existing)?;
        decode(&target)?;
        Ok(())
    });
    // Only the exact temporary we created; never recursively clean data.
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
#[cfg(windows)]
fn replace(from: &Path, to: &Path, existing: bool) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
    };
    let wide = |p: &Path| {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>()
    };
    let a = wide(from);
    let b = wide(to);
    let flags = MOVEFILE_WRITE_THROUGH
        | if existing {
            MOVEFILE_REPLACE_EXISTING
        } else {
            0
        };
    if unsafe { MoveFileExW(a.as_ptr(), b.as_ptr(), flags) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(not(windows))]
fn replace(from: &Path, to: &Path, _existing: bool) -> io::Result<()> {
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
        fs::remove_file(root.join("data/settings.json")).unwrap();
        fs::remove_dir(root.join("data")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
