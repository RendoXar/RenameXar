//! Shared Xar update mechanism. Only public, stable releases from the fixed repository.
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    process::Command,
    sync::{Mutex, OnceLock},
    thread,
    time::{Duration, Instant},
};

const PRODUCT: &str = "RenameXar";
const EXE: &str = "RenameXar.exe";
const PREFIX: &str = ".renamexar-update-";
const REPO: &str = "RendoXar/RenameXar";
pub(crate) const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_EXE: u64 = 64 * 1024 * 1024;
pub(crate) type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
#[cfg(windows)]
static PARENT_LOCK: Mutex<Option<fs::File>> = Mutex::new(None);
pub(crate) fn t<'a>(en: bool, de: &'a str, english: &'a str) -> &'a str {
    if en {
        english
    } else {
        de
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
}
#[derive(Clone)]
pub(crate) struct Offer {
    pub(crate) tag: String,
    asset: String,
    size: u64,
}
pub(crate) struct Package {
    pub(crate) offer: Offer,
    bytes: Vec<u8>,
    hash: String,
}
fn version(s: &str) -> Option<[u32; 3]> {
    let s = s.strip_prefix('v').unwrap_or(s);
    let mut parts = s.split('.');
    let mut result = [0; 3];
    for n in &mut result {
        let p = parts.next()?;
        if p.is_empty()
            || (p.len() > 1 && p.starts_with('0'))
            || !p.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        *n = p.parse().ok()?;
    }
    if parts.next().is_some() {
        None
    } else {
        Some(result)
    }
}
fn sha(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn checksum(text: &str, name: &str) -> Result<String> {
    let mut found = None;
    for line in text.lines() {
        let mut fields = line.split_whitespace();
        let Some(hash) = fields.next() else { continue };
        if fields.next().map(|s| s.trim_start_matches('*')) == Some(name) {
            if fields.next().is_some()
                || hash.len() != 64
                || !hash.bytes().all(|b| b.is_ascii_hexdigit())
                || found.is_some()
            {
                return Err("Invalid or duplicate checksum".into());
            }
            found = Some(hash.to_ascii_lowercase());
        }
    }
    found.ok_or_else(|| "Update checksum missing".into())
}
fn fetch(url: &str, max: u64) -> Result<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(60)))
        .build()
        .into();
    let response = agent
        .get(url)
        .header("User-Agent", format!("{PRODUCT}/{VERSION}"))
        .call()?;
    let mut data = Vec::new();
    response
        .into_parts()
        .1
        .into_reader()
        .take(max + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > max {
        return Err("Download exceeds permitted size".into());
    }
    Ok(data)
}
pub(crate) fn check() -> Result<Option<Offer>> {
    let data = match fetch(
        &format!("https://api.github.com/repos/{REPO}/releases/latest"),
        1024 * 1024,
    ) {
        Ok(data) => data,
        Err(error)
            if matches!(
                error.downcast_ref::<ureq::Error>(),
                Some(ureq::Error::StatusCode(404))
            ) =>
        {
            return Ok(None)
        }
        Err(error) => return Err(error),
    };
    let release: Release = serde_json::from_slice(&data)?;
    let remote = version(&release.tag_name).ok_or("Unsupported release version")?;
    let local = version(VERSION).ok_or("Invalid local version")?;
    if release.draft || release.prerelease || remote <= local {
        return Ok(None);
    }
    if !release.tag_name.starts_with('v') {
        return Err("Unexpected release tag".into());
    }
    let asset = format!("{PRODUCT}-{}-Windows-x64.exe", release.tag_name);
    let size = release
        .assets
        .iter()
        .find(|a| a.name == asset)
        .ok_or("New release has no compatible automatic update; use GitHub Releases")?
        .size;
    if size == 0 || size > MAX_EXE || !release.assets.iter().any(|a| a.name == "SHA256SUMS.txt") {
        return Err("Invalid update assets".into());
    }
    Ok(Some(Offer {
        tag: release.tag_name,
        asset,
        size,
    }))
}
pub(crate) fn download(offer: Offer) -> Result<Package> {
    let base = format!("https://github.com/{REPO}/releases/download/{}", offer.tag);
    let manifest = fetch(&format!("{base}/SHA256SUMS.txt"), 16 * 1024)?;
    let hash = checksum(std::str::from_utf8(&manifest)?, &offer.asset)?;
    let bytes = fetch(&format!("{base}/{}", offer.asset), MAX_EXE)?;
    if bytes.len() as u64 != offer.size || !bytes.starts_with(b"MZ") || sha(&bytes) != hash {
        return Err("Update verification failed; original retained".into());
    }
    Ok(Package { offer, bytes, hash })
}
#[cfg(windows)]
fn metadata_handle(
    path: &Path,
    mutate: bool,
) -> Result<(renamexar::platform::Directory, renamexar::platform::Source)> {
    let path = std::path::absolute(path)?;
    let dir = renamexar::platform::Directory::open(path.parent().ok_or("Missing update parent")?)?;
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid update filename")?;
    let source = dir.open_metadata(name, mutate)?;
    Ok((dir, source))
}

fn read_limited(reader: impl Read, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err("Update file exceeds permitted size".into());
    }
    Ok(bytes)
}
fn read_bounded(path: &Path, max: u64) -> Result<Vec<u8>> {
    #[cfg(windows)]
    {
        let (_dir, source) = metadata_handle(path, false)?;
        let before = source.stamp()?;
        let bytes = read_limited(source.metadata_reader()?, max)?;
        if source.stamp()? != before {
            return Err("Update file changed during read".into());
        }
        Ok(bytes)
    }
    #[cfg(not(windows))]
    {
        if !regular(path) {
            return Err("Unsafe update file".into());
        }
        read_limited(fs::File::open(path)?, max)
    }
}

fn verify_hash(path: &Path, expected: &str) -> Result<()> {
    if sha(&read_bounded(path, MAX_EXE)?) != expected {
        return Err(format!("Unexpected executable bytes: {}", path.display()).into());
    }
    Ok(())
}

fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    f.write_all(bytes)?;
    f.sync_all()?;
    Ok(())
}
fn regular(path: &Path) -> bool {
    #[cfg(windows)]
    if renamexar::platform::reject_reparse_ancestors(path).is_err() {
        return false;
    }
    fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && !m.file_type().is_symlink())
}
fn move_new(from: &Path, to: &Path, expected: &str) -> Result<()> {
    #[cfg(windows)]
    {
        let (source_dir, source) = metadata_handle(from, true)?;
        let before = source.stamp()?;
        let bytes = read_limited(source.metadata_reader()?, MAX_EXE)?;
        if sha(&bytes) != expected || source.stamp()? != before {
            return Err(format!("Unexpected source executable: {}", from.display()).into());
        }
        let name = to
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid update target")?;
        let old_name = from
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or("Invalid update source")?;
        let target_dir = renamexar::platform::Directory::open(&std::path::absolute(
            to.parent().ok_or("Missing target parent")?,
        )?)?;
        source.move_metadata_as(&source_dir, &target_dir, old_name, name)?;
        if source.stamp()? != before {
            return Err("Executable metadata changed during movement".into());
        }
        drop(source);
        verify_hash(to, expected)?;
    }
    #[cfg(not(windows))]
    {
        verify_hash(from, expected)?;
        if !absent(to) {
            return Err("Destination occupied".into());
        }
        fs::rename(from, to)?;
        verify_hash(to, expected)?;
    }
    Ok(())
}

fn stage_remnants(root: &Path) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let name = entry.file_name();
        if !name
            .to_string_lossy()
            .to_ascii_lowercase()
            .starts_with(PREFIX)
        {
            continue;
        }
        let kind = entry.file_type()?;
        // Ordinary foreign files with a similar name are not staging
        // directories. Reparse points and unclear directories remain blocked.
        if kind.is_file() && !kind.is_symlink() {
            #[cfg(windows)]
            if renamexar::platform::reject_reparse_ancestors(&entry.path()).is_err() {
                paths.push(entry.path());
            }
            continue;
        }
        paths.push(entry.path());
    }
    paths.sort();
    Ok(paths)
}
pub(crate) fn pending_stage() -> Result<Vec<PathBuf>> {
    stage_remnants(&renamexar::settings::program_dir()?)
}
#[cfg(windows)]
fn require_no_recovery(root: &Path) -> Result<()> {
    let path = root.join("data/recovery");
    match fs::symlink_metadata(&path) {
        Ok(_) => {
            renamexar::platform::reject_reparse_ancestors(&path)?;
            if fs::read_dir(path)?.next().transpose()?.is_some() {
                return Err("Resolve pending rename recovery before updating".into());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}
fn valid_stage(name: &str) -> bool {
    name.strip_prefix(PREFIX).is_some_and(|s| {
        let Some((pid, stamp)) = s.split_once('-') else {
            return false;
        };
        pid.parse::<u32>().is_ok() && stamp.parse::<u128>().is_ok()
    })
}
fn stage_directory(name: &str) -> Result<PathBuf> {
    if !valid_stage(name) {
        return Err("Invalid update directory".into());
    }
    let exe = std::env::current_exe()?.canonicalize()?;
    if !exe
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(EXE))
    {
        return Err("Use the standard executable filename".into());
    }
    let dir = exe
        .parent()
        .ok_or("Missing application directory")?
        .join(name);
    #[cfg(windows)]
    renamexar::platform::reject_reparse_ancestors(&dir)?;
    let m = fs::symlink_metadata(&dir)?;
    if !m.is_dir() || m.file_type().is_symlink() || dir.canonicalize()?.parent() != exe.parent() {
        return Err("Invalid update directory".into());
    }
    Ok(dir)
}
fn clean(dir: &Path) {
    // No recursive deletion, and never remove the recovery executable here.
    for name in [
        "helper.exe",
        "new.exe",
        "expected.sha256",
        "wait.lock",
        "ready",
        "done",
    ] {
        let path = dir.join(name);
        if regular(&path) {
            let _ = fs::remove_file(path);
        }
    }
    let _ = fs::remove_dir(dir);
}
#[cfg(windows)]
pub(crate) fn stage(p: &Package, en: bool) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let exe = std::env::current_exe()?.canonicalize()?;
    if !exe
        .file_name()
        .is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case(EXE))
    {
        return Err(
            "Rename the portable executable to its standard filename before updating".into(),
        );
    }
    let root = exe.parent().ok_or("Missing program directory")?;
    renamexar::platform::reject_reparse_ancestors(&exe)?;
    require_no_recovery(root)?;
    let remnants = pending_stage()?;
    if !remnants.is_empty() {
        return Err(format!(
            "Earlier update staging retained; inspect before updating: {}",
            remnants
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join("; ")
        )
        .into());
    }
    let mut parent_lock = PARENT_LOCK.lock().map_err(|_| "Update lock unavailable")?;
    if parent_lock.is_some() {
        return Err("An update is already pending".into());
    }
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let dir = root.join(format!("{PREFIX}{}-{stamp}", std::process::id()));
    fs::create_dir(&dir)?;
    let prepared = (|| -> Result<()> {
        write_new(&dir.join("new.exe"), &p.bytes)?;
        write_new(&dir.join("expected.sha256"), p.hash.as_bytes())?;
        let helper = dir.join("helper.exe");
        write_new(&helper, &read_bounded(&exe, MAX_EXE)?)?;
        let lock = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(dir.join("wait.lock"))?;
        Command::new(helper)
            .arg("--xar-update-helper")
            .arg(if en { "en" } else { "de" })
            .current_dir(root)
            .spawn()?;
        *parent_lock = Some(lock);
        Ok(())
    })();
    // A failed stage may contain incomplete or externally replaced entries.
    // Preserve it with its exact path rather than deleting by filename.
    prepared.map_err(|error| format!("{error}; staging retained: {}", dir.display()).into())
}
#[cfg(not(windows))]
pub(crate) fn stage(_: &Package, _: bool) -> Result<()> {
    Err("Windows required".into())
}

// Do not overwrite any existing staging entry, including dangling links.
fn absent(path: &Path) -> bool {
    matches!(fs::symlink_metadata(path),Err(e) if e.kind()==std::io::ErrorKind::NotFound)
}
fn swap(
    target: &Path,
    new: &Path,
    backup: &Path,
    original_hash: &str,
    update_hash: &str,
) -> Result<()> {
    if !regular(target) || !regular(new) || !absent(backup) {
        return Err("Unsafe update paths".into());
    }
    move_new(target, backup, original_hash)?;
    // If the second move fails, the caller restores from the still-intact backup.
    move_new(new, target, update_hash)?;
    Ok(())
}
fn restore_previous(
    target: &Path,
    new: &Path,
    backup: &Path,
    original_hash: &str,
    update_hash: &str,
) -> Result<()> {
    if !regular(backup) {
        return Err("Recovery executable missing or unsafe".into());
    }
    let original = read_bounded(backup, MAX_EXE)?;
    if sha(&original) != original_hash {
        return Err("Recovery executable does not match the previous version; retained".into());
    }
    if !absent(target) {
        if !regular(target) || !absent(new) {
            return Err("Unsafe recovery paths; backup retained".into());
        }
        // A foreign regular file at the executable path must never be moved.
        move_new(target, new, update_hash)?;
    }
    // Keep an independent backup until the restored process confirms startup.
    write_new(target, &original)?;
    if read_bounded(target, MAX_EXE)? != original {
        return Err("Restored executable verification failed; backup retained".into());
    }
    Ok(())
}
#[derive(Debug, PartialEq, Eq)]
enum Startup {
    Ready,
    Exited,
    TimedOut,
}
fn wait_for_start(
    child: &mut std::process::Child,
    ready: &Path,
    timeout: Duration,
) -> Result<Startup> {
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(Startup::Exited);
        }
        if regular(ready) && read_bounded(ready, 5).is_ok_and(|bytes| bytes == b"ready") {
            return Ok(Startup::Ready);
        }
        if Instant::now() >= deadline {
            return Ok(Startup::TimedOut);
        }
        thread::sleep(Duration::from_millis(100));
    }
}
fn stop_child(child: &mut std::process::Child) -> Result<()> {
    if child.try_wait()?.is_some() {
        return Ok(());
    }
    if let Err(e) = child.kill() {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        return Err(e.into());
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if child.try_wait()?.is_some() {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err("Child did not exit after termination; backup retained".into());
        }
        thread::sleep(Duration::from_millis(100));
    }
}
fn clear_ready(dir: &Path) -> Result<()> {
    let ready = dir.join("ready");
    if !absent(&ready) {
        if !regular(&ready) {
            return Err("Unsafe startup marker".into());
        }
        fs::remove_file(ready)?;
    }
    Ok(())
}
fn finish(dir: &Path, outcome: &[u8], original_hash: &str) -> Result<()> {
    let backup = dir.join("old.exe");
    if !absent(&backup) && !regular(&backup) {
        return Err("Unsafe recovery file".into());
    }
    // Cleanup in the acknowledged process requires done AND absence of the backup.
    // If the marker cannot be written, the backup remains intact.
    write_new(&dir.join("done"), outcome)?;
    if regular(&backup) {
        #[cfg(windows)]
        {
            let (directory, source) = metadata_handle(&backup, true)?;
            if sha(&read_limited(source.metadata_reader()?, MAX_EXE)?) != original_hash {
                return Err("Unexpected recovery file; retained".into());
            }
            source.delete_metadata(&directory, "old.exe")?;
        }
        #[cfg(not(windows))]
        {
            verify_hash(&backup, original_hash)?;
            fs::remove_file(backup)?;
        }
    }
    Ok(())
}
#[cfg(windows)]
fn restart_original(
    dir: &Path,
    target: &Path,
    name: &str,
    en: bool,
    reason: &str,
    original_hash: &str,
    update_hash: &str,
) -> Result<()> {
    let backup = dir.join("old.exe");
    if !absent(&backup) {
        restore_previous(
            target,
            &dir.join("new.exe"),
            &backup,
            original_hash,
            update_hash,
        )?;
    }
    if !regular(target) {
        return Err("Original executable unavailable".into());
    }
    verify_hash(target, original_hash)?;
    clear_ready(dir)?;
    let root = target.parent().ok_or("Missing program directory")?;
    let mut child = Command::new(target)
        .arg("--xar-updated")
        .arg(name)
        .arg("--xar-rollback")
        .arg(if en { "en" } else { "de" })
        .arg(reason)
        .current_dir(root)
        .spawn()?;
    match wait_for_start(&mut child, &dir.join("ready"), Duration::from_secs(40))? {
        Startup::Ready => finish(dir, b"rollback", original_hash),
        Startup::Exited => Err(t(
            en,
            "Die wiederhergestellte Version wurde vor der Startbestätigung beendet.",
            "The restored version exited before confirming startup.",
        )
        .into()),
        Startup::TimedOut => {
            stop_child(&mut child)?;
            Err(t(
                en,
                "Die wiederhergestellte Version hat ihren Start nicht bestätigt.",
                "The restored version did not confirm startup.",
            )
            .into())
        }
    }
}
#[cfg(windows)]
fn helper(en: bool) -> Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    let exe = std::env::current_exe()?.canonicalize()?;
    let dir = exe.parent().ok_or("Missing helper directory")?;
    let name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("Invalid helper directory")?;
    if exe.file_name().and_then(|n| n.to_str()) != Some("helper.exe") || !valid_stage(name) {
        return Err("Invalid helper location".into());
    }
    renamexar::platform::reject_reparse_ancestors(dir)?;
    let root = dir.parent().ok_or("Missing program directory")?;
    let target = root.join(EXE);
    let new = dir.join("new.exe");
    let backup = dir.join("old.exe");
    if !regular(&target)
        || !regular(&new)
        || !regular(&dir.join("expected.sha256"))
        || !regular(&dir.join("wait.lock"))
        || !absent(&backup)
        || !absent(&dir.join("ready"))
        || !absent(&dir.join("done"))
    {
        return Err("Incomplete or unsafe update".into());
    }
    let expected = String::from_utf8(read_bounded(&dir.join("expected.sha256"), 64)?)?;
    // The running helper is a copy of the previous executable.
    let original_hash = sha(&read_bounded(&exe, MAX_EXE)?);
    let bytes = read_bounded(&new, MAX_EXE)?;
    if bytes.len() as u64 > MAX_EXE || !bytes.starts_with(b"MZ") || sha(&bytes) != expected {
        return Err(t(
            en,
            "Die bereitgestellte EXE hat die Integritätsprüfung nicht bestanden.",
            "Staged update failed verification.",
        )
        .into());
    }
    drop(bytes);
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match fs::OpenOptions::new()
            .read(true)
            .write(true)
            .share_mode(0)
            .open(dir.join("wait.lock"))
        {
            Ok(lock) => {
                drop(lock);
                break;
            }
            Err(_) if Instant::now() < deadline => thread::sleep(Duration::from_millis(150)),
            Err(e) => {
                return Err(format!(
                    "{}: {e}",
                    t(
                        en,
                        "Das ursprüngliche Programm wurde nicht beendet",
                        "Original program did not exit"
                    )
                )
                .into())
            }
        }
    }
    require_no_recovery(root)?;
    // The parent has exited. Verify the staged file and paths again immediately
    // before replacement; a changed file must never reach the live executable.
    if !regular(&target)
        || !regular(&new)
        || !regular(&dir.join("expected.sha256"))
        || !absent(&backup)
        || !absent(&dir.join("ready"))
        || !absent(&dir.join("done"))
    {
        return Err("Update staging changed while waiting; original retained".into());
    }
    let bytes = read_bounded(&new, MAX_EXE)?;
    if bytes.len() as u64 > MAX_EXE || !bytes.starts_with(b"MZ") || sha(&bytes) != expected {
        return Err("Staged update changed while waiting; original retained".into());
    }
    drop(bytes);
    if let Err(e) = swap(&target, &new, &backup, &original_hash, &expected) {
        let reason = format!(
            "{}: {e}",
            t(
                en,
                "Dateiaustausch fehlgeschlagen",
                "Executable replacement failed"
            )
        );
        return restart_original(dir, &target, name, en, &reason, &original_hash, &expected);
    }
    verify_hash(&target, &expected)?;
    let mut child = match Command::new(&target)
        .arg("--xar-updated")
        .arg(name)
        .current_dir(root)
        .spawn()
    {
        Ok(child) => child,
        Err(e) => {
            let reason = format!(
                "{}: {e}",
                t(
                    en,
                    "Die neue Version konnte nicht gestartet werden",
                    "The new version could not launch"
                )
            );
            return restart_original(dir, &target, name, en, &reason, &original_hash, &expected);
        }
    };
    let reason = match wait_for_start(&mut child, &dir.join("ready"), Duration::from_secs(40)) {
        Ok(Startup::Ready) => {
            verify_hash(&target, &expected)?;
            return finish(dir, b"ok", &original_hash);
        }
        Ok(Startup::Exited) => t(
            en,
            "Die neue Version wurde vor der Startbestätigung beendet.",
            "The new version exited before confirming startup.",
        )
        .to_owned(),
        Ok(Startup::TimedOut) => t(
            en,
            "Die neue Version hat den Start nicht innerhalb von 40 Sekunden bestätigt.",
            "The new version did not confirm startup within 40 seconds.",
        )
        .to_owned(),
        Err(e) => format!(
            "{}: {e}",
            t(
                en,
                "Die Startüberwachung ist fehlgeschlagen",
                "Startup monitoring failed"
            )
        ),
    };
    // Only the specific child we launched may be stopped. Never kill by name.
    // Do not touch the installed executable if its process cannot be stopped.
    stop_child(&mut child)?;
    restart_original(dir, &target, name, en, &reason, &original_hash, &expected)
}
/// Entry point before any window or single-instance guard is created.
pub fn helper_mode() -> bool {
    let mut args = std::env::args_os().skip(1);
    if args.next().as_deref() != Some(std::ffi::OsStr::new("--xar-update-helper")) {
        return false;
    }
    #[cfg(windows)]
    {
        let en = args.next().as_deref() != Some(std::ffi::OsStr::new("de"));
        if let Err(e) = helper(en) {
            let path = std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(Path::to_path_buf));
            let detail=match path{Some(p)=>format!("{}\n{}\n\n{e}\n\n{}",t(en,"Das Update konnte nicht sicher abgeschlossen werden.","The update could not be completed safely."),t(en,"Falls old.exe vorhanden ist, diese Sicherung nicht löschen. Vor einer manuellen Wiederherstellung alle betroffenen Prozesse schließen.","If old.exe exists, retain that recovery copy. Close all affected processes before manual recovery."),p.display()),None=>e.to_string()};
            rfd::MessageDialog::new()
                .set_title(t(en, "Xar-Update fehlgeschlagen", "Xar update failed"))
                .set_description(detail)
                .set_level(rfd::MessageLevel::Error)
                .show();
        }
    }
    true
}
/// Called after the new or restored version has completed its first UI frame.
pub fn acknowledge_start() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(||{
        let mut args=std::env::args_os().skip(1);
        if args.next().as_deref()!=Some(std::ffi::OsStr::new("--xar-updated")){return;}
        let Some(name)=args.next().and_then(|n|n.into_string().ok())else{return;};
        let Ok(dir)=stage_directory(&name)else{return;};
        let rollback=if args.next().as_deref()==Some(std::ffi::OsStr::new("--xar-rollback")){
            let en=args.next().as_deref()!=Some(std::ffi::OsStr::new("de"));
            Some((en,args.next().map(|s|s.to_string_lossy().into_owned()).unwrap_or_default()))
        }else{None};
        let ready=dir.join("ready");
        if write_new(&ready,b"ready").is_err(){return;}
        thread::spawn(move||{
            for _ in 0..300{
                if absent(&dir.join("old.exe")){
                    let Ok(outcome) = read_bounded(&dir.join("done"), 8) else {
                        thread::sleep(Duration::from_millis(250));
                        continue;
                    };
                    if outcome != b"ok" && outcome != b"rollback" {return;}
                    let confirmed_rollback=outcome==b"rollback";
                    // The helper exits without showing a blocking rollback dialog.
                    // Retry while Windows still holds the helper executable open.
                    for _ in 0..40{clean(&dir);if !dir.exists(){break;}thread::sleep(Duration::from_millis(250));}
                    if let Some((en,reason))=rollback{
                        if confirmed_rollback{
                            let mut message=format!("{}\n\n{reason}",t(en,"Das Update ist fehlgeschlagen. Die vorherige Version wurde wiederhergestellt und gestartet.","The update failed. The previous version was restored and restarted."));
                            if dir.exists(){message.push_str(&format!("\n\n{}: {}",t(en,"Temporäre Dateien konnten nicht vollständig entfernt werden","Temporary files could not be fully removed"),dir.display()));}
                            rfd::MessageDialog::new().set_title(PRODUCT).set_description(message).set_level(rfd::MessageLevel::Warning).show();
                        }
                    }
                    if dir.exists() && !confirmed_rollback {
                        let en = renamexar::settings::load().map(|s|s.english).unwrap_or(false);
                        rfd::MessageDialog::new().set_title(PRODUCT).set_description(format!("{}: {}",t(en,"Update abgeschlossen; temporäre Dateien verblieben","Update completed; temporary files remain"),dir.display())).set_level(rfd::MessageLevel::Warning).show();
                    }
                    return;
                }
                thread::sleep(Duration::from_millis(250));
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn stable_versions_are_numeric() {
        assert!(version("v0.10.0") > version("0.9.9"));
        assert_eq!(version("v1.2.3"), Some([1, 2, 3]));
        for invalid in ["v1.2.3-beta", "v01.2.3", "v1.2", "../v1.2.3", "v1.2.3.4"] {
            assert!(version(invalid).is_none());
        }
    }
    #[test]
    fn checksums_require_exact_unique_asset() {
        let h = sha(b"test");
        let text = format!("{h}  app.exe\n{h}  app.zip\n");
        assert_eq!(checksum(&text, "app.exe").unwrap(), h);
        assert!(checksum(&text, "other.exe").is_err());
        assert!(checksum(&format!("{text}{text}"), "app.exe").is_err());
        assert!(!valid_stage("../app"));
        assert!(valid_stage(&format!("{PREFIX}12-12345")));
    }
    #[test]
    fn swap_preserves_original_and_rejects_existing_backup() {
        let dir = std::env::temp_dir().join(format!(
            "{PREFIX}{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        let target = dir.join("app.exe");
        let new = dir.join("new.exe");
        let backup = dir.join("old.exe");
        fs::write(&target, b"old").unwrap();
        fs::write(&new, b"new").unwrap();
        swap(&target, &new, &backup, &sha(b"old"), &sha(b"new")).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new");
        assert_eq!(fs::read(&backup).unwrap(), b"old");
        fs::write(&new, b"other").unwrap();
        assert!(swap(&target, &new, &backup, &sha(b"new"), &sha(b"other")).is_err());
        assert_eq!(fs::read(&target).unwrap(), b"new");
        for file in [target, new, backup] {
            fs::remove_file(file).unwrap();
        }
        fs::remove_dir(dir).unwrap();
    }

    fn test_directory(label: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "{PREFIX}{}-{}-{label}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&dir).unwrap();
        dir
    }
    #[test]
    fn restore_retains_backup_until_confirmed() {
        let dir = test_directory("restore");
        let target = dir.join("app.exe");
        let new = dir.join("new.exe");
        let backup = dir.join("old.exe");
        fs::write(&target, b"previous").unwrap();
        fs::write(&new, b"replacement").unwrap();
        swap(
            &target,
            &new,
            &backup,
            &sha(b"previous"),
            &sha(b"replacement"),
        )
        .unwrap();
        restore_previous(
            &target,
            &new,
            &backup,
            &sha(b"previous"),
            &sha(b"replacement"),
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"previous");
        assert_eq!(fs::read(&backup).unwrap(), b"previous");
        assert_eq!(fs::read(&new).unwrap(), b"replacement");
        finish(&dir, b"rollback", &sha(b"previous")).unwrap();
        assert!(absent(&backup));
        assert_eq!(fs::read(dir.join("done")).unwrap(), b"rollback");
        clean(&dir);
        fs::remove_file(target).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn restore_conflict_and_failed_commit_keep_backup() {
        let dir = test_directory("conflict");
        let target = dir.join("app.exe");
        let new = dir.join("new.exe");
        let backup = dir.join("old.exe");
        fs::write(&target, b"replacement").unwrap();
        fs::write(&new, b"unknown").unwrap();
        fs::write(&backup, b"previous").unwrap();
        assert!(restore_previous(
            &target,
            &new,
            &backup,
            &sha(b"previous"),
            &sha(b"replacement")
        )
        .is_err());
        assert_eq!(fs::read(&target).unwrap(), b"replacement");
        assert_eq!(fs::read(&backup).unwrap(), b"previous");
        fs::write(dir.join("done"), b"occupied").unwrap();
        assert!(finish(&dir, b"rollback", &sha(b"previous")).is_err());
        assert_eq!(fs::read(&backup).unwrap(), b"previous");
        fs::remove_dir_all(dir).unwrap(); // isolated test-owned directory only
    }
    #[test]
    fn foreign_target_is_not_moved_during_rollback() {
        let dir = test_directory("foreign");
        let target = dir.join("app.exe");
        let new = dir.join("new.exe");
        let backup = dir.join("old.exe");
        fs::write(&target, b"foreign").unwrap();
        fs::write(&backup, b"previous").unwrap();
        assert!(restore_previous(
            &target,
            &new,
            &backup,
            &sha(b"previous"),
            &sha(b"replacement")
        )
        .is_err());
        assert_eq!(fs::read(&target).unwrap(), b"foreign");
        assert_eq!(fs::read(&backup).unwrap(), b"previous");
        assert!(absent(&new));
        fs::remove_file(target).unwrap();
        fs::remove_file(backup).unwrap();
        fs::remove_dir(dir).unwrap();
    }

    #[test]
    fn unrelated_prefix_file_does_not_block_updates() {
        let root = test_directory("prefix");
        let foreign = root.join(format!("{PREFIX}notes.txt"));
        fs::write(&foreign, b"keep").unwrap();
        assert!(stage_remnants(&root).unwrap().is_empty());
        let unclear = root.join(format!("{PREFIX}unclear"));
        fs::create_dir(&unclear).unwrap();
        assert_eq!(stage_remnants(&root).unwrap(), vec![unclear.clone()]);
        fs::remove_dir(unclear).unwrap();
        fs::remove_file(foreign).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn restore_after_interrupted_swap() {
        let dir = test_directory("interrupted");
        let target = dir.join("app.exe");
        let new = dir.join("new.exe");
        let backup = dir.join("old.exe");
        fs::write(&backup, b"previous").unwrap();
        fs::write(&new, b"replacement").unwrap();
        restore_previous(
            &target,
            &new,
            &backup,
            &sha(b"previous"),
            &sha(b"replacement"),
        )
        .unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"previous");
        assert_eq!(fs::read(&backup).unwrap(), b"previous");
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn cleanup_never_deletes_backup_or_unknown_files() {
        let dir = test_directory("clean");
        fs::write(dir.join("old.exe"), b"previous").unwrap();
        fs::write(dir.join("foreign.txt"), b"keep").unwrap();
        for name in [
            "helper.exe",
            "new.exe",
            "expected.sha256",
            "wait.lock",
            "ready",
            "done",
        ] {
            fs::write(dir.join(name), b"test").unwrap();
        }
        clean(&dir);
        assert_eq!(fs::read(dir.join("old.exe")).unwrap(), b"previous");
        assert_eq!(fs::read(dir.join("foreign.txt")).unwrap(), b"keep");
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
        fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn child_fixture() {
        let Ok(mode) = std::env::var("RENAMEXAR_TEST_CHILD_MODE") else {
            return;
        };
        if mode == "ready" {
            let path = std::env::var_os("RENAMEXAR_TEST_READY").unwrap();
            write_new(Path::new(&path), b"ready").unwrap();
        } else if mode == "exit" {
            let path = std::env::var_os("RENAMEXAR_TEST_READY").unwrap();
            write_new(
                &Path::new(&path).with_file_name("fixture-started"),
                b"started",
            )
            .unwrap();
        }
        if mode != "exit" {
            thread::sleep(Duration::from_secs(30));
        }
    }
    fn test_child(mode: &str, ready: &Path) -> std::process::Child {
        // libtest lists module paths without the leading crate name.
        // Both GUI adapters compile this module into differently named crates.
        let (_, module) = module_path!().split_once("::").expect("nested test module");
        let fixture = format!("{module}::child_fixture");
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", fixture.as_str(), "--nocapture"])
            .env("RENAMEXAR_TEST_CHILD_MODE", mode)
            .env("RENAMEXAR_TEST_READY", ready)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap()
    }
    #[test]
    fn detects_early_exit() {
        let dir = test_directory("exit");
        let ready = dir.join("ready");
        let mut child = test_child("exit", &ready);
        let result = wait_for_start(&mut child, &ready, Duration::from_secs(10));
        stop_child(&mut child).unwrap();
        assert_eq!(result.unwrap(), Startup::Exited);
        // A nonmatching --exact filter also exits successfully; prove the
        // intended child fixture actually ran before accepting this result.
        assert_eq!(fs::read(dir.join("fixture-started")).unwrap(), b"started");
        assert!(absent(&ready));
        fs::remove_file(dir.join("fixture-started")).unwrap();
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn detects_timeout_and_stops_only_launched_child() {
        let dir = test_directory("timeout");
        let ready = dir.join("ready");
        let mut child = test_child("hang", &ready);
        let result = wait_for_start(&mut child, &ready, Duration::from_millis(350));
        stop_child(&mut child).unwrap();
        assert_eq!(result.unwrap(), Startup::TimedOut);
        assert!(child.try_wait().unwrap().is_some());
        assert!(absent(&ready));
        fs::remove_dir(dir).unwrap();
    }
    #[test]
    fn accepts_real_startup_marker() {
        let dir = test_directory("ready");
        let ready = dir.join("ready");
        let mut child = test_child("ready", &ready);
        let result = wait_for_start(&mut child, &ready, Duration::from_secs(10));
        stop_child(&mut child).unwrap();
        assert_eq!(result.unwrap(), Startup::Ready);
        clear_ready(&dir).unwrap();
        assert!(absent(&ready));
        fs::remove_dir(dir).unwrap();
    }
}
