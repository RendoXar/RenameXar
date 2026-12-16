//! Windows execution coordinator. Native acceptance remains mandatory.
use crate::planner::{schedule_directory, Change};
use crate::platform::{reject_reparse_ancestors, Directory, Identity, Stamp};
use crate::recovery::{Journal, PlannedStep, State};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::{
    ffi::{OsStrExt, OsStringExt},
    fs::OpenOptionsExt,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn directory_path(step: &PlannedStep) -> PathBuf {
    PathBuf::from(OsString::from_wide(&step.directory))
}

fn dir_identity(step: &PlannedStep) -> Identity {
    Identity {
        volume: step.directory_volume,
        file: step.directory_id,
    }
}

fn file_identity(step: &PlannedStep) -> Identity {
    Identity {
        volume: step.file_volume,
        file: step.file_id,
    }
}

fn recorded_stamp(step: &PlannedStep) -> Stamp {
    Stamp {
        id: file_identity(step),
        size: step.file_size,
        written: step.file_written,
        created: step.file_created,
    }
}

/// Capture when a file enters a job, not silently on confirmation.
#[derive(Clone, Debug)]
pub struct Captured {
    directory: PathBuf,
    directory_id: Identity,
    source: String,
    stamp: Stamp,
}

impl Captured {
    pub fn stamp(&self) -> &Stamp {
        &self.stamp
    }

    pub fn capture(path: &Path) -> io::Result<Self> {
        let absolute = std::path::absolute(path)?;
        reject_reparse_ancestors(&absolute)?;
        let canonical = fs::canonicalize(&absolute)?;
        let directory = canonical
            .parent()
            .ok_or_else(|| invalid("Missing parent"))?
            .to_owned();
        let source = canonical
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("Unsupported filename encoding"))?
            .to_owned();
        let dir = Directory::open(&directory)?;
        let stamp = dir.open_source(&source, false)?.stamp()?;
        Ok(Self {
            directory,
            directory_id: dir.identity().clone(),
            source,
            stamp,
        })
    }
}

#[derive(Clone, Debug)]
pub struct RequestedChange {
    pub captured: Captured,
    pub target: String,
}

struct CheckedStep {
    recorded: PlannedStep,
    stamp: Stamp,
}

/// Immutable result for confirmation. Consumed on execution.
/// Changing rules requires a new preflight and confirmation.
pub struct Prepared {
    steps: Vec<CheckedStep>,
    changed: usize,
    requests: Vec<RequestedChange>,
}

/// Exact source/target pair for the explicit confirmation, not a new plan.
pub struct ReviewPair {
    pub directory: PathBuf,
    pub source: String,
    pub target: String,
}

impl Prepared {
    pub fn changed_files(&self) -> usize {
        self.changed
    }
    pub fn operations(&self) -> usize {
        self.steps.len()
    }

    pub fn name_pairs(&self) -> Vec<ReviewPair> {
        self.requests
            .iter()
            .filter(|r| r.captured.source != r.target)
            .map(|r| ReviewPair {
                directory: r.captured.directory.clone(),
                source: r.captured.source.clone(),
                target: r.target.clone(),
            })
            .collect()
    }
}

fn checked_directory(path: &Path, expected: &Identity) -> io::Result<Directory> {
    let dir = Directory::open(path)?;
    if dir.identity() != expected {
        return Err(invalid("Directory changed since import"));
    }
    Ok(dir)
}

fn snapshot(path: &Path) -> io::Result<Vec<String>> {
    fs::read_dir(path)?
        .map(|entry| {
            entry?
                .file_name()
                .into_string()
                .map_err(|_| invalid("Directory contains an unsupported Unicode name"))
        })
        .collect()
}

/// Conservative model key. Native no-replace and exact path checks remain
/// authoritative; Unicode filesystem equivalence and aliases need native QA.
fn key(name: &str) -> String {
    name.to_uppercase()
}

pub fn prepare(requests: Vec<RequestedChange>) -> io::Result<Prepared> {
    let running = fs::canonicalize(std::env::current_exe()?)?;
    let app = running
        .parent()
        .ok_or_else(|| invalid("Missing application directory"))?;
    let storage = key(&app.join("data").to_string_lossy());
    let own_exe = key(&running.to_string_lossy());
    let mut groups: BTreeMap<PathBuf, Vec<&RequestedChange>> = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut changed = 0;
    for request in &requests {
        let c = &request.captured;
        if key(&c.directory.join(&c.source).to_string_lossy()) == own_exe
            || c.directory
                .ancestors()
                .any(|p| key(&p.to_string_lossy()) == storage)
            || c.directory.ancestors().any(|p| {
                p.parent() == Some(app)
                    && p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.to_ascii_lowercase().starts_with(".renamexar-update-"))
            })
        {
            return Err(invalid(
                "Application executable or storage cannot be renamed",
            ));
        }
        if !seen.insert((c.stamp.id.volume, c.stamp.id.file)) {
            return Err(invalid("Duplicate file identity"));
        }
        if c.source != request.target {
            changed += 1;
        }
        groups.entry(c.directory.clone()).or_default().push(request);
    }
    if changed == 0 {
        return Err(invalid("No effective changes"));
    }
    let mut steps = Vec::new();
    for (path, group) in groups {
        let dir = checked_directory(&path, &group[0].captured.directory_id)?;
        let names = snapshot(&path)?;
        let has_changes = group.iter().any(|r| r.captured.source != r.target);
        let component_limit = if has_changes {
            dir.target_limit()?
        } else {
            255
        };
        let namespace: HashSet<_> = names.iter().map(|n| key(n)).collect();
        let mut identities = HashMap::new();
        let mut changes = Vec::new();
        for request in group {
            let c = &request.captured;
            if dir.identity() != &c.directory_id
                || dir
                    .open_source(&c.source, c.source != request.target)?
                    .stamp()?
                    != c.stamp
            {
                return Err(invalid("File changed or is unavailable"));
            }
            identities.insert(c.source.clone(), c.stamp.clone());
            changes.push(Change {
                source: c.source.clone(),
                target: request.target.clone(),
            });
        }
        let planned = schedule_directory(&names, &changes, key)
            .map_err(|e| invalid(format!("Rename conflict: {e:?}")))?;
        for step in planned {
            dir.validate_target(&step.target, component_limit)?;
            // A short-name alias or an unmodelled native equivalence may
            // resolve to an entry even when the conservative snapshot is free.
            if !namespace.contains(&key(&step.target)) {
                match fs::symlink_metadata(path.join(&step.target)) {
                    Ok(_) => {
                        return Err(invalid(format!(
                            "Unmodelled occupied target: {}",
                            step.target
                        )))
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error),
                }
            }
            let stamp = identities
                .remove(&step.source)
                .ok_or_else(|| invalid("Inconsistent source mapping"))?;
            identities.insert(step.target.clone(), stamp.clone());
            steps.push(CheckedStep {
                recorded: PlannedStep {
                    directory: path.as_os_str().encode_wide().collect(),
                    directory_volume: dir.identity().volume,
                    directory_id: dir.identity().file,
                    source: step.source,
                    target: step.target,
                    file_volume: stamp.id.volume,
                    file_id: stamp.id.file,
                    file_size: stamp.size,
                    file_written: stamp.written,
                    file_created: stamp.created,
                },
                stamp,
            });
        }
    }
    Ok(Prepared {
        steps,
        changed,
        requests,
    })
}

fn ensure_dir(path: &Path) -> io::Result<()> {
    match fs::create_dir(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    reject_reparse_ancestors(path)?;
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(invalid("Portable storage is not a regular directory"));
    }
    Ok(())
}

/// Permit only one execution at a time for this portable data directory.
/// The lock has a stable name and is opened exclusively; it is not a log.
/// The app-wide single-instance guard is a separate startup requirement.
struct Storage {
    recovery: PathBuf,
    history: PathBuf,
    _history_handle: Directory,
    _lock: File,
    _data_handle: Directory,
    _recovery_handle: Directory,
}
impl Storage {
    fn open(program_dir: &Path) -> io::Result<Self> {
        let data = program_dir.join("data");
        ensure_dir(&data)?;
        let data_handle = Directory::open(&data)?;
        let recovery = data.join("recovery");
        ensure_dir(&recovery)?;
        let recovery_handle = Directory::open(&recovery)?;
        let lock_path = data.join("execution.lock");
        if lock_path.exists() {
            reject_reparse_ancestors(&lock_path)?;
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .custom_flags(0x0020_0000)
            .open(&lock_path)?;
        let history = data.join("history");
        ensure_dir(&history)?;
        let history_handle = Directory::open(&history)?;
        Ok(Self {
            recovery,
            history,
            _history_handle: history_handle,
            _lock: lock,
            _data_handle: data_handle,
            _recovery_handle: recovery_handle,
        })
    }

    fn require_idle(&self) -> io::Result<()> {
        if fs::read_dir(&self.recovery)?.next().transpose()?.is_some() {
            return Err(invalid(
                "Recovery directory contains an unresolved or unarchived record",
            ));
        }
        Ok(())
    }

    fn journal(&self, steps: Vec<PlannedStep>) -> io::Result<(PathBuf, Journal)> {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let path = self
            .recovery
            .join(format!("job-{}-{nonce}.jsonl", std::process::id()));
        let journal = Journal::create(&path, steps)?;
        Ok((path, journal))
    }
}

#[derive(Debug)]
pub enum Outcome {
    Completed {
        journal: PathBuf,
        operations: usize,
    },
    CompletedUnarchived {
        journal: PathBuf,
        operations: usize,
        reason: String,
    },
    Cancelled {
        journal: PathBuf,
        applied: usize,
    },
    Stopped {
        journal: PathBuf,
        applied: usize,
        reason: String,
    },
}

/// Call only after explicit user confirmation of this exact Prepared object.
/// The UI must keep editing disabled until execution returns.
pub fn execute(
    prepared: Prepared,
    cancel: &AtomicBool,
    progress: impl FnMut(usize, usize),
) -> io::Result<Outcome> {
    let exe = fs::canonicalize(std::env::current_exe()?)?;
    let program = exe
        .parent()
        .ok_or_else(|| invalid("Missing program directory"))?;
    run(prepared, program, cancel, progress)
}

fn run(
    prepared: Prepared,
    program: &Path,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> io::Result<Outcome> {
    let program = fs::canonicalize(program)?;
    let data = program.join("data");
    // Prevent jobs in application-owned directories. Compare folded native
    // path components as a conservative guard; the GUI must exclude its EXE.
    let protected = key(&data.to_string_lossy());
    for r in &prepared.requests {
        if r.captured
            .directory
            .ancestors()
            .any(|p| key(&p.to_string_lossy()) == protected)
        {
            return Err(invalid("Application storage cannot be renamed"));
        }
    }
    let storage = Storage::open(&program)?;
    storage.require_idle()?;
    // Re-check the whole plan before its first mutation. Do not silently
    // substitute new target names or changed temporary operations.
    let fresh = prepare(prepared.requests.clone())?;
    if fresh.steps.len() != prepared.steps.len()
        || fresh
            .steps
            .iter()
            .zip(&prepared.steps)
            .any(|(a, b)| a.recorded != b.recorded || a.stamp != b.stamp)
    {
        return Err(invalid("Preflight changed; confirmation required again"));
    }
    drop(fresh);
    let count = prepared.steps.len();
    let (path, mut journal) =
        storage.journal(prepared.steps.iter().map(|s| s.recorded.clone()).collect())?;
    for (index, step) in prepared.steps.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Ok(Outcome::Cancelled {
                journal: path,
                applied: journal.state().applied,
            });
        }
        let result = (|| -> io::Result<()> {
            let r = &step.recorded;
            let dir = checked_directory(&directory_path(r), &dir_identity(r))?;
            let source = dir.open_source(&r.source, true)?;
            if source.stamp()? != step.stamp {
                return Err(invalid("File changed since confirmation"));
            }
            // Native operation rejects a target that appears after preflight.
            journal.intent(index)?;
            source.rename_no_replace(&dir, &file_identity(r), &r.target)?;
            source.verify_location(&dir, &r.target)?;
            let after = source.stamp()?;
            if after != step.stamp {
                return Err(invalid(format!(
                    "Unexpected file metadata after rename: {:?} -> {after:?}",
                    step.stamp
                )));
            }
            journal.applied(index)?;
            Ok(())
        })();
        if let Err(e) = result {
            return Ok(Outcome::Stopped {
                journal: path,
                applied: journal.state().applied,
                reason: e.to_string(),
            });
        }
        progress(index + 1, count);
    }
    // Check final names and identities (not intermediate names in cycles).
    for request in &prepared.requests {
        let c = &request.captured;
        if c.source == request.target {
            continue;
        }
        let verified = (|| -> io::Result<()> {
            let dir = checked_directory(&c.directory, &c.directory_id)?;
            if dir.open_source(&request.target, false)?.stamp()? != c.stamp {
                return Err(invalid("Final file identity or metadata changed"));
            }
            Ok(())
        })();
        if let Err(e) = verified {
            return Ok(Outcome::Stopped {
                journal: path,
                applied: journal.state().applied,
                reason: e.to_string(),
            });
        }
    }
    if let Err(e) = journal.complete() {
        return Ok(Outcome::Stopped {
            journal: path,
            applied: journal.state().applied,
            reason: e.to_string(),
        });
    }
    drop(journal);
    Ok(match storage.archive(&path) {
        Ok(journal) => Outcome::Completed {
            journal,
            operations: count,
        },
        Err(error) => Outcome::CompletedUnarchived {
            journal: path,
            operations: count,
            reason: error.to_string(),
        },
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum PendingLocation {
    NoPendingIntent,
    StillAtSource,
    AtTarget,
    Ambiguous,
}

/// Read-only classification after interruption. Never continue or roll back
/// from this result alone; recovery must validate the entire job and consent.
pub fn inspect_pending(state: &State) -> io::Result<PendingLocation> {
    if !state.pending_intent {
        return Ok(PendingLocation::NoPendingIntent);
    }
    let index = if state.rolling_back {
        state
            .applied
            .checked_sub(1)
            .ok_or_else(|| invalid("Invalid inverse index"))?
    } else {
        state.applied
    };
    let r = state
        .steps
        .get(index)
        .ok_or_else(|| invalid("Missing pending step"))?;
    let dir = checked_directory(&directory_path(r), &dir_identity(r))?;
    let expected = recorded_stamp(r);
    let names = snapshot(&directory_path(r))?;
    // The absence of an exact name must come from enumeration, not an
    // access-denied / sharing-violation / alias error when opening a file.
    let at = |name: &str| -> io::Result<bool> {
        if !names.iter().any(|n| n == name) {
            return Ok(false);
        }
        Ok(dir.open_source(name, false)?.stamp()? == expected)
    };
    let (source, target) = if state.rolling_back {
        (&r.target, &r.source)
    } else {
        (&r.source, &r.target)
    };
    let at_source = at(source)?;
    let at_target = at(target)?;
    Ok(match (at_source, at_target) {
        (true, false) => PendingLocation::StillAtSource,
        (false, true) => PendingLocation::AtTarget,
        _ => PendingLocation::Ambiguous,
    })
}

/// Reconstruct and verify every recorded file, including unchanged members of
/// a partially executed swap. The result is a frozen inverse plan for review.
/// For an interrupted job normal execute() remains blocked by Storage::open;
/// recovery must use a dedicated journal-aware continuation, not bypass it.
pub fn prepare_restore(state: &State) -> io::Result<Option<Prepared>> {
    let pending_applied = match inspect_pending(state)? {
        PendingLocation::AtTarget => true,
        PendingLocation::NoPendingIntent | PendingLocation::StillAtSource => false,
        PendingLocation::Ambiguous => {
            return Err(invalid("Pending operation cannot be reconciled"))
        }
    };
    let mut requests = Vec::new();
    for location in state.locations(pending_applied)? {
        let r = &location.original;
        let directory = directory_path(r);
        let directory_id = dir_identity(r);
        let dir = checked_directory(&directory, &directory_id)?;
        let stamp = recorded_stamp(r);
        if dir.open_source(&location.current, false)?.stamp()? != stamp {
            return Err(invalid(
                "Recorded file changed or is no longer at its expected name",
            ));
        }
        if location.current == r.source {
            continue;
        }
        requests.push(RequestedChange {
            captured: Captured {
                directory,
                directory_id,
                source: location.current,
                stamp,
            },
            target: r.source.clone(),
        });
    }
    if requests.is_empty() {
        return Ok(None);
    }
    prepare(requests).map(Some)
}

/// Only accept filenames produced by the journal allocator. No user-supplied
/// relative paths, streams, or other application files may enter history APIs.
fn job_name(name: &str) -> bool {
    name.strip_prefix("job-")
        .and_then(|s| s.strip_suffix(".jsonl"))
        .and_then(|s| s.split_once('-'))
        .is_some_and(|(pid, time)| {
            !pid.is_empty()
                && !time.is_empty()
                && pid.bytes().all(|b| b.is_ascii_digit())
                && time.bytes().all(|b| b.is_ascii_digit())
        })
}

fn journal_handle(path: &Path, mutate: bool) -> io::Result<(Directory, crate::platform::Source)> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| job_name(n))
        .ok_or_else(|| invalid("Unknown journal filename"))?;
    let dir = Directory::open(
        path.parent()
            .ok_or_else(|| invalid("Missing journal parent"))?,
    )?;
    let source = dir.open_metadata(name, mutate)?;
    Ok((dir, source))
}

fn owned_record(path: &Path) -> io::Result<State> {
    let (_directory, source) = journal_handle(path, false)?;
    crate::recovery::read_state(source.metadata_reader()?)
}

/// Archive or reopen only the exact validated journal object. This is
/// intentionally separate from user-file renaming.
fn move_record(from: &Path, to: &Path, expected: &State) -> io::Result<()> {
    let (source_dir, source) = journal_handle(from, true)?;
    let state = crate::recovery::read_state(source.metadata_reader()?)?;
    if &state != expected || !state.integrity_verified() {
        return Err(invalid("Journal changed or lacks checksum protection"));
    }
    let name = from
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| invalid("Missing journal name"))?;
    if to.file_name() != from.file_name() {
        return Err(invalid("Journal name must be preserved"));
    }
    let target_dir = Directory::open(to.parent().ok_or_else(|| invalid("Missing destination"))?)?;
    source.move_metadata(&source_dir, &target_dir, name)
}

impl Storage {
    fn archive(&self, path: &Path) -> io::Result<PathBuf> {
        if path.parent() != Some(self.recovery.as_path()) {
            return Err(invalid("Not a recovery record"));
        }
        let state = owned_record(path)?;
        if !state.integrity_verified()
            || !(state.complete || state.restored)
            || state.pending_intent
        {
            return Err(invalid("Unresolved record must remain in recovery"));
        }
        let target = self.history.join(
            path.file_name()
                .ok_or_else(|| invalid("Missing record name"))?,
        );
        move_record(path, &target, &state)?;
        Ok(target)
    }
}

#[derive(Debug)]
pub struct HistoryEntry {
    pub name: String,
    pub files: usize,
    pub operations: usize,
    pub planned_operations: usize,
    pub restored: bool,
    pub verified: bool,
    pub created_ns: u128,
}

fn program_dir() -> io::Result<PathBuf> {
    fs::canonicalize(std::env::current_exe()?)?
        .parent()
        .map(Path::to_owned)
        .ok_or_else(|| invalid("Missing executable parent"))
}

/// Read history without creating any files or directories. Invalid/unknown
/// records are not silently removed; report the error for manual inspection.
pub fn history() -> io::Result<Vec<HistoryEntry>> {
    list_history(&program_dir()?.join("data/history"))
}

#[derive(Debug)]
pub struct JournalIssue {
    pub path: PathBuf,
    pub reason: String,
}

pub fn history_with_issues() -> io::Result<(Vec<HistoryEntry>, Vec<JournalIssue>)> {
    scan_history(&program_dir()?.join("data/history"))
}

fn list_history(folder: &Path) -> io::Result<Vec<HistoryEntry>> {
    let (entries, issues) = scan_history(folder)?;
    if let Some(issue) = issues.first() {
        return Err(invalid(format!(
            "{}: {}",
            issue.path.display(),
            issue.reason
        )));
    }
    Ok(entries)
}

fn scan_history(folder: &Path) -> io::Result<(Vec<HistoryEntry>, Vec<JournalIssue>)> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(e),
    };
    reject_reparse_ancestors(folder)?;
    let mut result = Vec::new();
    let mut issues = Vec::new();
    for entry in entries {
        let path = entry?.path();
        match history_entry(&path) {
            Ok(entry) => result.push(entry),
            Err(error) => issues.push(JournalIssue {
                path,
                reason: error.to_string(),
            }),
        }
    }
    result.sort_by(|a, b| {
        b.created_ns
            .cmp(&a.created_ns)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok((result, issues))
}

fn history_entry(path: &Path) -> io::Result<HistoryEntry> {
    let state = owned_record(path)?;
    if !(state.complete || state.restored) {
        return Err(invalid("Unresolved history record"));
    }
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| invalid("Invalid history name"))?
        .to_owned();
    let created_ns = name
        .trim_end_matches(".jsonl")
        .rsplit_once('-')
        .and_then(|(_, n)| n.parse().ok())
        .ok_or_else(|| invalid("Invalid job timestamp"))?;
    let files = state.steps[..state.forward_applied]
        .iter()
        .map(|s| (s.file_volume, s.file_id))
        .collect::<HashSet<_>>()
        .len();
    Ok(HistoryEntry {
        name,
        files,
        operations: state.forward_applied,
        planned_operations: state.steps.len(),
        restored: state.restored,
        verified: state.integrity_verified(),
        created_ns,
    })
}

pub fn recovery_detail(name: &str) -> io::Result<bool> {
    if !job_name(name) {
        return Err(invalid("Unknown recovery filename"));
    }
    let state = owned_record(&program_dir()?.join("data/recovery").join(name))?;
    if !state.integrity_verified() {
        return Err(invalid("Legacy journal: retained without mutation"));
    }
    Ok((state.complete || state.restored) && !state.pending_intent)
}

/// Prune only strictly validated completed/restored app records, never
/// recovery files. Call with the user-selected limit after archival.
pub fn trim_history(limit: usize) -> io::Result<usize> {
    let storage = Storage::open(&program_dir()?)?;
    trim(&storage, limit)
}

fn trim(storage: &Storage, limit: usize) -> io::Result<usize> {
    if !(1..=1000).contains(&limit) {
        return Err(invalid("Invalid history limit"));
    }
    let entries = list_history(&storage.history)?;
    let mut removed = 0;
    for entry in entries
        .into_iter()
        .filter(|e| e.verified && e.operations > 0)
        .skip(limit)
    {
        let path = storage.history.join(entry.name);
        let (directory, source) = journal_handle(&path, true)?;
        let state = crate::recovery::read_state(source.metadata_reader()?)?;
        if !state.integrity_verified()
            || !(state.complete || state.restored)
            || state.pending_intent
        {
            return Err(invalid(
                "History record changed or is an unverified legacy journal",
            ));
        }
        // Delete the exact inspected handle, not a second path lookup.
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| invalid("Missing journal name"))?;
        source.delete_metadata(&directory, name)?;
        drop(source);
        removed += 1;
    }
    Ok(removed)
}

/// Read-only startup scan. Unknown or damaged records block normal jobs.
pub fn recovery_pending() -> io::Result<Vec<String>> {
    pending_names(&program_dir()?.join("data/recovery"))
}

fn pending_names(folder: &Path) -> io::Result<Vec<String>> {
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    reject_reparse_ancestors(folder)?;
    let mut names = Vec::new();
    for entry in entries {
        let path = entry?.path();
        names.push(
            path.file_name()
                .ok_or_else(|| invalid("Missing recovery name"))?
                .to_string_lossy()
                .into_owned(),
        );
    }
    names.sort();
    Ok(names)
}

pub struct RestoreReview {
    name: String,
    from_history: bool,
    state: State,
    pending_applied: bool,
    effective: usize,
    changed: usize,
}
impl RestoreReview {
    pub fn changed_files(&self) -> usize {
        self.changed
    }
    pub fn operations(&self) -> usize {
        self.effective
    }

    pub fn name_pairs(&self) -> io::Result<Vec<ReviewPair>> {
        Ok(self
            .state
            .locations(self.pending_applied)?
            .into_iter()
            .filter(|f| f.current != f.original.source)
            .map(|f| ReviewPair {
                directory: directory_path(&f.original),
                source: f.current,
                target: f.original.source,
            })
            .collect())
    }
}

/// Reconcile the pending step and validate every expected current location.
/// Simulate the exact reverse order against full directory snapshots, rather
/// than generating a different series of temporary names on restart.
fn review_reverse(state: &State) -> io::Result<(bool, usize, usize)> {
    if state.restored {
        return Err(invalid("Job already restored"));
    }
    let pending_applied = match inspect_pending(state)? {
        PendingLocation::AtTarget => true,
        PendingLocation::StillAtSource | PendingLocation::NoPendingIntent => false,
        PendingLocation::Ambiguous => return Err(invalid("Uncertain pending operation")),
    };
    let effective = if state.rolling_back {
        state.applied.checked_sub(usize::from(pending_applied))
    } else {
        state.applied.checked_add(usize::from(pending_applied))
    }
    .ok_or_else(|| invalid("Invalid recovery index"))?;
    let locations = state.locations(pending_applied)?;
    let mut snapshots = BTreeMap::<PathBuf, HashSet<String>>::new();
    let mut changed = 0;
    for location in locations {
        let r = &location.original;
        let path = directory_path(r);
        let dir = checked_directory(&path, &dir_identity(r))?;
        if dir.open_source(&location.current, true)?.stamp()? != recorded_stamp(r) {
            return Err(invalid("File changed since original job"));
        }
        if location.current != r.source {
            changed += 1;
        }
        if let std::collections::btree_map::Entry::Vacant(entry) = snapshots.entry(path.clone()) {
            let component_limit = dir.target_limit()?;
            for step in state.steps[..effective]
                .iter()
                .filter(|s| directory_path(s) == path)
            {
                dir.validate_target(&step.source, component_limit)?;
            }
            let names = snapshot(&path)?;
            let set: HashSet<_> = names.iter().map(|n| key(n)).collect();
            if set.len() != names.len() {
                return Err(invalid("Ambiguous directory namespace"));
            }
            entry.insert(set);
        }
    }
    for r in state.steps[..effective].iter().rev() {
        let names = snapshots
            .get_mut(&directory_path(r))
            .ok_or_else(|| invalid("Missing directory snapshot"))?;
        if !names.remove(&key(&r.target)) || !names.insert(key(&r.source)) {
            return Err(invalid("Reverse plan blocked by an occupied name"));
        }
    }
    Ok((pending_applied, effective, changed))
}

pub fn review_restore(name: &str, from_history: bool) -> io::Result<RestoreReview> {
    review_at(&program_dir()?, name, from_history)
}

fn review_at(program: &Path, name: &str, from_history: bool) -> io::Result<RestoreReview> {
    if !job_name(name) {
        return Err(invalid("Invalid journal name"));
    }
    let folder = if from_history {
        "data/history"
    } else {
        "data/recovery"
    };
    let state = owned_record(&program.join(folder).join(name))?;
    if !state.integrity_verified() {
        return Err(invalid(
            "Legacy journal: retained for inspection; automatic recovery unavailable",
        ));
    }
    if from_history && !state.complete {
        return Err(invalid("History entry not undoable"));
    }
    let pending = pending_names(&program.join("data/recovery"))?;
    if (from_history && !pending.is_empty())
        || (!from_history && (pending.len() != 1 || pending.first().is_none_or(|n| n != name)))
    {
        return Err(invalid("Other unresolved recovery records exist"));
    }
    let (pending_applied, effective, changed) = review_reverse(&state)?;
    Ok(RestoreReview {
        name: name.into(),
        from_history,
        state,
        pending_applied,
        effective,
        changed,
    })
}

/// Consume an explicitly confirmed frozen review. The same journal tracks
/// both forward and reverse operations, including a second interruption.
pub fn restore(
    review: RestoreReview,
    cancel: &AtomicBool,
    progress: impl FnMut(usize, usize),
) -> io::Result<Outcome> {
    restore_at(&program_dir()?, review, cancel, progress)
}

fn restore_at(
    program: &Path,
    review: RestoreReview,
    cancel: &AtomicBool,
    mut progress: impl FnMut(usize, usize),
) -> io::Result<Outcome> {
    let storage = Storage::open(program)?;
    let pending = pending_names(&storage.recovery)?;
    if review.from_history {
        storage.require_idle()?;
    } else if pending.len() != 1 || pending.first() != Some(&review.name) {
        return Err(invalid("Other unresolved recovery records exist"));
    }
    let protected = key(&fs::canonicalize(program)?.join("data").to_string_lossy());
    if review.state.steps.iter().any(|r| {
        directory_path(r)
            .ancestors()
            .any(|p| key(&p.to_string_lossy()) == protected)
    }) {
        return Err(invalid("Application storage cannot be renamed"));
    }
    let fresh = review_at(program, &review.name, review.from_history)?;
    if fresh.state != review.state
        || fresh.pending_applied != review.pending_applied
        || fresh.effective != review.effective
    {
        return Err(invalid("Recovery changed; confirm again"));
    }
    let path = storage.recovery.join(&review.name);
    if review.from_history {
        move_record(&storage.history.join(&review.name), &path, &review.state)?;
    }
    let mut j = Journal::reopen(&path, &review.state)?;
    // A previous reverse intent not yet applied is reused; if the native
    // action already happened, persist its confirmed effect first.
    if !j.state().rolling_back {
        j.rollback(review.effective)?;
    } else if j.state().pending_intent && review.pending_applied {
        let index = j.state().applied - 1;
        j.undo_applied(index)?;
    }
    let total = j.state().applied;
    while j.state().applied > 0 {
        if cancel.load(Ordering::Acquire) {
            return Ok(Outcome::Cancelled {
                journal: path,
                applied: total - j.state().applied,
            });
        }
        let index = j.state().applied - 1;
        let r = j.state().steps[index].clone();
        let result = (|| -> io::Result<()> {
            let dir = checked_directory(&directory_path(&r), &dir_identity(&r))?;
            let source = dir.open_source(&r.target, true)?;
            if source.stamp()? != recorded_stamp(&r) {
                return Err(invalid("File changed before reverse operation"));
            }
            if !j.state().pending_intent {
                j.undo_intent(index)?;
            }
            source.rename_no_replace(&dir, &file_identity(&r), &r.source)?;
            source.verify_location(&dir, &r.source)?;
            let after = source.stamp()?;
            let expected = recorded_stamp(&r);
            if after != expected {
                return Err(invalid(format!(
                    "File changed during reverse operation: {expected:?} -> {after:?}"
                )));
            }
            j.undo_applied(index)
        })();
        if let Err(e) = result {
            return Ok(Outcome::Stopped {
                journal: path,
                applied: total - j.state().applied,
                reason: e.to_string(),
            });
        }
        progress(total - j.state().applied, total);
    }
    // Final identity verification before marking the original job restored.
    for location in j.state().locations(false)? {
        let r = location.original;
        let dir = checked_directory(&directory_path(&r), &dir_identity(&r))?;
        if dir.open_source(&r.source, false)?.stamp()? != recorded_stamp(&r) {
            return Ok(Outcome::Stopped {
                journal: path,
                applied: total,
                reason: "Restored file changed".into(),
            });
        }
    }
    j.restored()?;
    drop(j);
    Ok(match storage.archive(&path) {
        Ok(journal) => Outcome::Completed {
            journal,
            operations: total,
        },
        Err(error) => Outcome::CompletedUnarchived {
            journal: path,
            operations: total,
            reason: error.to_string(),
        },
    })
}

/// A crash after completion but before moving app metadata must not require
/// a user-file mutation. Only terminal records are eligible.
pub fn recovery_is_terminal(name: &str) -> io::Result<bool> {
    if !job_name(name) {
        return Err(invalid("Invalid journal name"));
    }
    let state = owned_record(&program_dir()?.join("data/recovery").join(name))?;
    Ok(state.integrity_verified() && (state.complete || state.restored) && !state.pending_intent)
}

pub fn archive_terminal(name: &str) -> io::Result<PathBuf> {
    if !job_name(name) {
        return Err(invalid("Invalid journal name"));
    }
    let storage = Storage::open(&program_dir()?)?;
    storage.archive(&storage.recovery.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_swap_and_journal() {
        let root = std::env::temp_dir().join(format!(
            "renamexar-executor-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        let files = root.join("files");
        fs::create_dir(&files).unwrap();
        fs::write(files.join("a.txt"), b"a").unwrap();
        fs::write(files.join("b.txt"), b"b").unwrap();
        let requests = vec![
            RequestedChange {
                captured: Captured::capture(&files.join("a.txt")).unwrap(),
                target: "b.txt".into(),
            },
            RequestedChange {
                captured: Captured::capture(&files.join("b.txt")).unwrap(),
                target: "a.txt".into(),
            },
        ];
        let plan = prepare(requests).unwrap();
        assert_eq!(plan.changed_files(), 2);
        assert_eq!(plan.operations(), 3);
        let outcome = run(plan, &root, &AtomicBool::new(false), |_, _| {}).unwrap();
        let Outcome::Completed {
            journal,
            operations: 3,
        } = outcome
        else {
            panic!("Unexpected outcome: {outcome:?}");
        };
        let state = crate::recovery::inspect(&journal).unwrap();
        assert!(state.complete);
        let inverse = prepare_restore(&state).unwrap().expect("inverse plan");
        assert_eq!(inverse.changed_files(), 2);
        assert_eq!(inverse.operations(), 3);
        assert_eq!(fs::read(files.join("a.txt")).unwrap(), b"b");
        assert_eq!(fs::read(files.join("b.txt")).unwrap(), b"a");
        assert_eq!(list_history(&root.join("data/history")).unwrap().len(), 1);
        let name = journal.file_name().unwrap().to_str().unwrap();
        let review = review_at(&root, name, true).unwrap();
        let pairs = review.name_pairs().unwrap();
        assert_eq!(pairs.len(), 2);
        assert!(pairs
            .iter()
            .any(|p| p.source == "b.txt" && p.target == "a.txt"));
        assert!(pairs
            .iter()
            .any(|p| p.source == "a.txt" && p.target == "b.txt"));
        let restored = restore_at(&root, review, &AtomicBool::new(false), |_, _| {}).unwrap();
        let Outcome::Completed { journal, .. } = restored else {
            panic!("Undo failed: {restored:?}");
        };
        assert!(crate::recovery::inspect(&journal).unwrap().restored);
        assert_eq!(fs::read(files.join("a.txt")).unwrap(), b"a");
        assert_eq!(fs::read(files.join("b.txt")).unwrap(), b"b");
        fs::remove_file(journal).unwrap();
        fs::remove_dir(root.join("data/history")).unwrap();
        fs::remove_file(root.join("data/execution.lock")).unwrap();
        fs::remove_dir(root.join("data/recovery")).unwrap();
        fs::remove_dir(root.join("data")).unwrap();
        fs::remove_file(files.join("a.txt")).unwrap();
        fs::remove_file(files.join("b.txt")).unwrap();
        fs::remove_dir(files).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
