//! Windows execution coordinator. Not connected to the public UI until
//! native validation, startup recovery and history management are ready.
use crate::planner::{schedule_directory, Change};
use crate::platform::{reject_reparse_ancestors, Directory, Identity, Stamp};
use crate::recovery::{Journal, PlannedStep, State};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::windows::{ffi::{OsStrExt, OsStringExt}, fs::OpenOptionsExt};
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
    Identity { volume: step.directory_volume, file: step.directory_id }
}

fn file_identity(step: &PlannedStep) -> Identity {
    Identity { volume: step.file_volume, file: step.file_id }
}

fn recorded_stamp(step: &PlannedStep) -> Stamp {
    Stamp { id: file_identity(step), size: step.file_size, written: step.file_written, created: step.file_created }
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
    pub fn capture(path: &Path) -> io::Result<Self> {
        let absolute = std::path::absolute(path)?;
        reject_reparse_ancestors(&absolute)?;
        let canonical = fs::canonicalize(&absolute)?;
        let directory = canonical.parent().ok_or_else(|| invalid("Missing parent"))?.to_owned();
        let source = canonical.file_name().and_then(|n| n.to_str())
            .ok_or_else(|| invalid("Unsupported filename encoding"))?.to_owned();
        let dir = Directory::open(&directory)?;
        let stamp = dir.open_source(&source, false)?.stamp()?;
        Ok(Self { directory, directory_id: dir.identity().clone(), source, stamp })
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

impl Prepared {
    pub fn changed_files(&self) -> usize { self.changed }
    pub fn operations(&self) -> usize { self.steps.len() }
}

fn checked_directory(path: &Path, expected: &Identity) -> io::Result<Directory> {
    let dir = Directory::open(path)?;
    if dir.identity() != expected {
        return Err(invalid("Directory changed since import"));
    }
    Ok(dir)
}

fn snapshot(path: &Path) -> io::Result<Vec<String>> {
    fs::read_dir(path)?.map(|entry| {
        entry?.file_name().into_string().map_err(|_| invalid("Directory contains an unsupported Unicode name"))
    }).collect()
}

/// Conservative model key. Native no-replace and exact path checks remain
/// authoritative; Unicode filesystem equivalence and aliases need native QA.
fn key(name: &str) -> String {
    name.to_uppercase()
}

pub fn prepare(requests: Vec<RequestedChange>) -> io::Result<Prepared> {
    let mut groups: BTreeMap<PathBuf, Vec<&RequestedChange>> = BTreeMap::new();
    let mut seen = HashSet::new();
    let mut changed = 0;
    for request in &requests {
        let c = &request.captured;
        if !seen.insert((c.stamp.id.volume, c.stamp.id.file)) {
            return Err(invalid("Duplicate file identity"));
        }
        if c.source != request.target {
            changed += 1;
            groups.entry(c.directory.clone()).or_default().push(request);
        }
    }
    if changed == 0 { return Err(invalid("No effective changes")); }
    let mut steps = Vec::new();
    for (path, group) in groups {
        let dir = checked_directory(&path, &group[0].captured.directory_id)?;
        let names = snapshot(&path)?;
        let mut identities = HashMap::new();
        let mut changes = Vec::new();
        for request in group {
            let c = &request.captured;
            if dir.identity() != &c.directory_id
                || dir.open_source(&c.source, true)?.stamp()? != c.stamp {
                return Err(invalid("File changed or is unavailable"));
            }
            identities.insert(c.source.clone(), c.stamp.clone());
            changes.push(Change { source: c.source.clone(), target: request.target.clone() });
        }
        let planned = schedule_directory(&names, &changes, key)
            .map_err(|e| invalid(format!("Rename conflict: {e:?}")))?;
        for step in planned {
            let stamp = identities.remove(&step.source).ok_or_else(|| invalid("Inconsistent source mapping"))?;
            identities.insert(step.target.clone(), stamp.clone());
            steps.push(CheckedStep {
                recorded: PlannedStep {
                    directory: path.as_os_str().encode_wide().collect(),
                    directory_volume: dir.identity().volume,
                    directory_id: dir.identity().file,
                    source: step.source, target: step.target,
                    file_volume: stamp.id.volume, file_id: stamp.id.file,
                    file_size: stamp.size, file_written: stamp.written, file_created: stamp.created,
                },
                stamp,
            });
        }
    }
    Ok(Prepared { steps, changed, requests })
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
        let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false)
            .share_mode(0).custom_flags(0x0020_0000).open(&lock_path)?;
        // Until history/recovery management is integrated, even a completed
        // journal must be explicitly processed before starting another job.
        if fs::read_dir(&recovery)?.next().transpose()?.is_some() {
            return Err(invalid("Recovery directory contains an unresolved or unarchived record"));
        }
        Ok(Self { recovery, _lock: lock, _data_handle: data_handle, _recovery_handle: recovery_handle })
    }

    fn journal(&self, steps: Vec<PlannedStep>) -> io::Result<(PathBuf, Journal)> {
        let nonce = SystemTime::now().duration_since(UNIX_EPOCH).map_err(io::Error::other)?.as_nanos();
        let path = self.recovery.join(format!("job-{}-{nonce}.jsonl", std::process::id()));
        let journal = Journal::create(&path, steps)?;
        Ok((path, journal))
    }
}

#[derive(Debug)]
pub enum Outcome {
    Completed { journal: PathBuf, operations: usize },
    Cancelled { journal: PathBuf, applied: usize },
    Stopped { journal: PathBuf, applied: usize, reason: String },
}

/// Call only after explicit user confirmation of this exact Prepared object.
/// The UI must keep editing disabled until execution returns.
pub fn execute(
    prepared: Prepared,
    cancel: &AtomicBool,
    progress: impl FnMut(usize, usize),
) -> io::Result<Outcome> {
    let exe = fs::canonicalize(std::env::current_exe()?)?;
    let program = exe.parent().ok_or_else(|| invalid("Missing program directory"))?;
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
        if r.captured.directory.ancestors().any(|p| key(&p.to_string_lossy()) == protected) {
            return Err(invalid("Application storage cannot be renamed"));
        }
    }
    let storage = Storage::open(&program)?;
    // Re-check the whole plan before its first mutation. Do not silently
    // substitute new target names or changed temporary operations.
    let fresh = prepare(prepared.requests.clone())?;
    if fresh.steps.len() != prepared.steps.len()
        || fresh.steps.iter().zip(&prepared.steps).any(|(a,b)| a.recorded != b.recorded || a.stamp != b.stamp) {
        return Err(invalid("Preflight changed; confirmation required again"));
    }
    let count = prepared.steps.len();
    let (path, mut journal) = storage.journal(prepared.steps.iter().map(|s| s.recorded.clone()).collect())?;
    for (index, step) in prepared.steps.iter().enumerate() {
        if cancel.load(Ordering::Acquire) {
            return Ok(Outcome::Cancelled { journal: path, applied: journal.state().applied });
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
            if source.stamp()? != step.stamp {
                return Err(invalid("Unexpected file metadata after rename"));
            }
            journal.applied(index)?;
            Ok(())
        })();
        if let Err(e) = result {
            return Ok(Outcome::Stopped { journal: path, applied: journal.state().applied, reason: e.to_string() });
        }
        progress(index + 1, count);
    }
    // Check final names and identities (not intermediate names in cycles).
    for request in &prepared.requests {
        let c = &request.captured;
        if c.source == request.target { continue; }
        let verified = (|| -> io::Result<()> {
            let dir = checked_directory(&c.directory, &c.directory_id)?;
            if dir.open_source(&request.target, false)?.stamp()? != c.stamp {
                return Err(invalid("Final file identity or metadata changed"));
            }
            Ok(())
        })();
        if let Err(e) = verified {
            return Ok(Outcome::Stopped { journal: path, applied: journal.state().applied, reason: e.to_string() });
        }
    }
    if let Err(e) = journal.complete() {
        return Ok(Outcome::Stopped { journal: path, applied: journal.state().applied, reason: e.to_string() });
    }
    Ok(Outcome::Completed { journal: path, operations: count })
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
    let r = state.steps.get(state.applied).ok_or_else(|| invalid("Missing pending step"))?;
    let dir = checked_directory(&directory_path(r), &dir_identity(r))?;
    let expected = recorded_stamp(r);
    let names = snapshot(&directory_path(r))?;
    // The absence of an exact name must come from enumeration, not an
    // access-denied / sharing-violation / alias error when opening a file.
    let at = |name: &str| -> io::Result<bool> {
        if !names.iter().any(|n| n == name) { return Ok(false); }
        Ok(dir.open_source(name, false)?.stamp()? == expected)
    };
    let at_source = at(&r.source)?;
    let at_target = at(&r.target)?;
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
        PendingLocation::Ambiguous => return Err(invalid("Pending operation cannot be reconciled")),
    };
    let mut requests = Vec::new();
    for location in state.locations(pending_applied)? {
        let r = &location.original;
        let directory = directory_path(r);
        let directory_id = dir_identity(r);
        let dir = checked_directory(&directory, &directory_id)?;
        let stamp = recorded_stamp(r);
        if dir.open_source(&location.current, false)?.stamp()? != stamp {
            return Err(invalid("Recorded file changed or is no longer at its expected name"));
        }
        if location.current == r.source { continue; }
        requests.push(RequestedChange {
            captured: Captured { directory, directory_id, source: location.current, stamp },
            target: r.source.clone(),
        });
    }
    if requests.is_empty() { return Ok(None); }
    prepare(requests).map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn native_swap_and_journal() {
        let root = std::env::temp_dir().join(format!("renamexar-executor-test-{}-{}",
            std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();
        let files = root.join("files");
        fs::create_dir(&files).unwrap();
        fs::write(files.join("a.txt"), b"a").unwrap();
        fs::write(files.join("b.txt"), b"b").unwrap();
        let requests = vec![
            RequestedChange { captured: Captured::capture(&files.join("a.txt")).unwrap(), target: "b.txt".into() },
            RequestedChange { captured: Captured::capture(&files.join("b.txt")).unwrap(), target: "a.txt".into() },
        ];
        let plan = prepare(requests).unwrap();
        assert_eq!(plan.changed_files(), 2);
        assert_eq!(plan.operations(), 3);
        let outcome = run(plan, &root, &AtomicBool::new(false), |_,_| {}).unwrap();
        let Outcome::Completed { journal, operations: 3 } = outcome else {
            panic!("Unexpected outcome: {outcome:?}");
        };
        let state = crate::recovery::inspect(&journal).unwrap();
        assert!(state.complete);
        let inverse = prepare_restore(&state).unwrap().expect("inverse plan");
        assert_eq!(inverse.changed_files(), 2);
        assert_eq!(inverse.operations(), 3);
        assert_eq!(fs::read(files.join("a.txt")).unwrap(), b"b");
        assert_eq!(fs::read(files.join("b.txt")).unwrap(), b"a");
        fs::remove_file(journal).unwrap();
        fs::remove_file(root.join("data/execution.lock")).unwrap();
        fs::remove_dir(root.join("data/recovery")).unwrap();
        fs::remove_dir(root.join("data")).unwrap();
        fs::remove_file(files.join("a.txt")).unwrap();
        fs::remove_file(files.join("b.txt")).unwrap();
        fs::remove_dir(files).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
