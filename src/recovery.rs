//! Durable write-ahead record format, independent of the GUI.
//! An incomplete or malformed record is never interpreted as success.
//! This is the journal layer; filesystem reconciliation and history retention
//! are deliberately separate from it.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlannedStep {
    // Store native path code units, not lossy display strings.
    pub directory: Vec<u16>,
    pub directory_volume: u64,
    pub directory_id: [u8; 16],
    pub source: String,
    pub target: String,
    pub file_volume: u64,
    pub file_id: [u8; 16],
    pub file_size: u64,
    pub file_written: u64,
    pub file_created: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Record {
    Plan {
        schema: u32,
        steps: Vec<PlannedStep>,
    },
    Intent {
        index: usize,
    },
    Applied {
        index: usize,
    },
    Complete,
    Rollback {
        applied: usize,
    },
    UndoIntent {
        index: usize,
    },
    UndoApplied {
        index: usize,
    },
    Restored,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub steps: Vec<PlannedStep>,
    pub applied: usize,
    /// Number of confirmed forward operations, retained after rollback.
    pub forward_applied: usize,
    pub pending_intent: bool,
    pub complete: bool,
    pub rolling_back: bool,
    pub restored: bool,
    chain_hash: Option<[u8; 32]>,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl State {
    /// Legacy schema 3 is readable for diagnosis but not eligible for mutation.
    pub fn integrity_verified(&self) -> bool {
        self.chain_hash.is_some()
    }

    fn new(steps: Vec<PlannedStep>) -> io::Result<Self> {
        if steps.is_empty()
            || steps.iter().any(|s| {
                s.directory.is_empty()
                    || s.directory.contains(&0)
                    || crate::planner::validate_name(&s.source).is_err()
                    || crate::planner::validate_name(&s.target).is_err()
                    || s.source == s.target
            })
        {
            return Err(invalid("Invalid recovery plan"));
        }
        validate_sequence(&steps)?;
        Ok(Self {
            steps,
            applied: 0,
            forward_applied: 0,
            pending_intent: false,
            complete: false,
            rolling_back: false,
            restored: false,
            chain_hash: None,
        })
    }

    fn accepts(&self, record: &Record) -> bool {
        if self.restored {
            return false;
        }
        match record {
            Record::Rollback { applied } => {
                !self.rolling_back
                    && (*applied == self.applied
                        || (self.pending_intent && self.applied.checked_add(1) == Some(*applied)))
                    && *applied <= self.steps.len()
            }
            Record::UndoIntent { index } => {
                self.rolling_back
                    && !self.pending_intent
                    && self.applied.checked_sub(1) == Some(*index)
            }
            Record::UndoApplied { index } => {
                self.rolling_back
                    && self.pending_intent
                    && self.applied.checked_sub(1) == Some(*index)
            }
            Record::Restored => self.rolling_back && !self.pending_intent && self.applied == 0,
            Record::Intent { index } => {
                !self.complete
                    && !self.rolling_back
                    && !self.pending_intent
                    && *index == self.applied
                    && *index < self.steps.len()
            }
            Record::Applied { index } => {
                !self.complete
                    && !self.rolling_back
                    && self.pending_intent
                    && *index == self.applied
                    && *index < self.steps.len()
            }
            Record::Complete => {
                !self.complete
                    && !self.rolling_back
                    && !self.pending_intent
                    && self.applied == self.steps.len()
            }
            Record::Plan { .. } => false,
        }
    }

    fn advance(&mut self, record: &Record) {
        match record {
            Record::Intent { .. } => self.pending_intent = true,
            Record::Applied { .. } => {
                self.applied += 1;
                self.forward_applied = self.applied;
                self.pending_intent = false;
            }
            Record::Complete => self.complete = true,
            Record::Rollback { applied } => {
                self.applied = *applied;
                self.forward_applied = *applied;
                self.pending_intent = false;
                self.complete = false;
                self.rolling_back = true;
            }
            Record::UndoIntent { .. } => self.pending_intent = true,
            Record::UndoApplied { .. } => {
                self.applied -= 1;
                self.pending_intent = false;
            }
            Record::Restored => self.restored = true,
            Record::Plan { .. } => unreachable!(),
        }
    }
}

const JOURNAL_SCHEMA: u32 = 4;
const LEGACY_SCHEMA: u32 = 3;
const MAX_JOURNAL_BYTES: u64 = 128 * 1024 * 1024;
const MAX_EVENT_BYTES: usize = 512;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    previous: [u8; 32],
    record: Record,
    checksum: [u8; 32],
}

#[derive(Serialize)]
struct EnvelopeRef<'a> {
    previous: [u8; 32],
    record: &'a Record,
    checksum: [u8; 32],
}

struct HashWriter(Sha256);
impl Write for HashWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.0.update(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn digest(previous: [u8; 32], record: &Record) -> io::Result<[u8; 32]> {
    let mut writer = HashWriter(Sha256::new());
    serde_json::to_writer(&mut writer, &("RenameXar journal v4", previous, record))
        .map_err(io::Error::other)?;
    Ok(writer.0.finalize().into())
}

struct CappedBuffer {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for CappedBuffer {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(invalid("Recovery record exceeds supported size"));
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn encode_checked(
    record: &Record,
    previous: [u8; 32],
    limit: usize,
) -> io::Result<(Vec<u8>, [u8; 32])> {
    let checksum = digest(previous, record)?;
    let mut buffer = CappedBuffer {
        bytes: Vec::new(),
        limit,
    };
    serde_json::to_writer(
        &mut buffer,
        &EnvelopeRef {
            previous,
            record,
            checksum,
        },
    )
    .map_err(io::Error::other)?;
    buffer.write_all(b"\n")?;
    Ok((buffer.bytes, checksum))
}

fn verify_envelope(envelope: &Envelope, previous: [u8; 32]) -> io::Result<()> {
    if envelope.previous != previous || digest(previous, &envelope.record)? != envelope.checksum {
        return Err(invalid("Recovery record checksum or chain mismatch"));
    }
    Ok(())
}

#[cfg(test)]
fn encode(record: &Record) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(record).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub struct Journal {
    file: File,
    state: State,
    failed: bool,
}

impl Journal {
    /// Caller supplies a validated app-owned path under data/recovery.
    /// create_new never replaces an existing recovery file.
    pub fn create(path: &Path, steps: Vec<PlannedStep>) -> io::Result<Self> {
        let mut state = State::new(steps)?;
        // Reserve room for forward and reverse intent/applied events, plus
        // completion and rollback markers, before allocating the plan line.
        let reserve = (state.steps.len() as u64)
            .saturating_mul(4 * MAX_EVENT_BYTES as u64)
            .saturating_add(3 * MAX_EVENT_BYTES as u64);
        let budget = MAX_JOURNAL_BYTES
            .checked_sub(reserve)
            .ok_or_else(|| invalid("Recovery plan exceeds supported journal size"))?;
        let (bytes, checksum) = encode_checked(
            &Record::Plan {
                schema: JOURNAL_SCHEMA,
                steps: state.steps.clone(),
            },
            [0; 32],
            budget as usize,
        )?;
        state.chain_hash = Some(checksum);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1);
        }
        let mut file = options.open(path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        // Never allow execution to begin with a journal that our own reader
        // cannot reconstruct. A failed verification leaves the record intact.
        file.seek(SeekFrom::Start(0))?;
        if read_state(&mut file)? != state {
            return Err(invalid("Recovery plan read-back verification failed"));
        }
        file.seek(SeekFrom::End(0))?;
        Ok(Self {
            file,
            state,
            failed: false,
        })
    }

    /// Open an existing validated journal without truncating it. Caller
    /// holds the application storage lock and has confirmed the exact state.
    #[cfg(windows)]
    pub(crate) fn reopen(path: &Path, expected: &State) -> io::Result<Self> {
        use std::os::windows::fs::OpenOptionsExt;
        // Allow other readers, but no other writer or deleter while open.
        let mut file = OpenOptions::new()
            .read(true)
            .append(true)
            .share_mode(1)
            .custom_flags(0x0020_0000)
            .open(path)?;
        let state = read_state(&mut file)?;
        if !state.integrity_verified() || &state != expected {
            return Err(invalid("Journal changed or lacks checksum protection"));
        }
        Ok(Self {
            file,
            state,
            failed: false,
        })
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    fn append(&mut self, record: Record) -> io::Result<()> {
        if self.failed || !self.state.accepts(&record) {
            return Err(invalid("Invalid journal transition or failed storage"));
        }
        let previous = self
            .state
            .chain_hash
            .ok_or_else(|| invalid("Unverified journal"))?;
        let (bytes, checksum) = encode_checked(&record, previous, MAX_EVENT_BYTES)?;
        // After any failed write or sync the on-disk state is uncertain.
        // Never permit another operation through this journal instance.
        if let Err(error) = self
            .file
            .write_all(&bytes)
            .and_then(|_| self.file.sync_all())
        {
            self.failed = true;
            return Err(error);
        }
        self.state.advance(&record);
        self.state.chain_hash = Some(checksum);
        Ok(())
    }

    pub fn intent(&mut self, index: usize) -> io::Result<()> {
        self.append(Record::Intent { index })
    }

    pub fn applied(&mut self, index: usize) -> io::Result<()> {
        self.append(Record::Applied { index })
    }

    pub fn complete(&mut self) -> io::Result<()> {
        self.append(Record::Complete)
    }

    pub(crate) fn rollback(&mut self, applied: usize) -> io::Result<()> {
        self.append(Record::Rollback { applied })
    }
    pub(crate) fn undo_intent(&mut self, index: usize) -> io::Result<()> {
        self.append(Record::UndoIntent { index })
    }
    pub(crate) fn undo_applied(&mut self, index: usize) -> io::Result<()> {
        self.append(Record::UndoApplied { index })
    }
    pub(crate) fn restored(&mut self) -> io::Result<()> {
        self.append(Record::Restored)
    }
}

/// Read-only inspection after restart. A pending intent is ambiguous until
/// the actual directory entries and identity have been inspected.
/// A corrupt or torn record is an error and must be retained for recovery.
pub fn inspect(path: &Path) -> io::Result<State> {
    read_state(File::open(path)?)
}

fn read_record_line(
    reader: &mut impl BufRead,
    line: &mut Vec<u8>,
    total: &mut u64,
) -> io::Result<bool> {
    line.clear();
    let count = reader.read_until(b'\n', line)?;
    if count == 0 {
        return Ok(false);
    }
    *total = total.saturating_add(count as u64);
    if *total > MAX_JOURNAL_BYTES || !line.ends_with(b"\n") {
        return Err(invalid("Oversized or incomplete recovery record"));
    }
    Ok(true)
}

pub(crate) fn read_state(reader: impl Read) -> io::Result<State> {
    let mut reader = BufReader::new(reader.take(MAX_JOURNAL_BYTES + 1));
    let mut line = Vec::new();
    let mut total = 0u64;
    if !read_record_line(&mut reader, &mut line, &mut total)? {
        return Err(invalid("Missing recovery plan"));
    }
    let mut state = match serde_json::from_slice::<Envelope>(&line) {
        Ok(envelope) => {
            verify_envelope(&envelope, [0; 32])?;
            let Record::Plan {
                schema: JOURNAL_SCHEMA,
                steps,
            } = envelope.record
            else {
                return Err(invalid("Unsupported recovery plan"));
            };
            let mut state = State::new(steps)?;
            state.chain_hash = Some(envelope.checksum);
            state
        }
        Err(_) => {
            let record = serde_json::from_slice::<Record>(&line).map_err(io::Error::other)?;
            match record {
                Record::Plan {
                    schema: LEGACY_SCHEMA,
                    steps,
                } => State::new(steps)?,
                _ => return Err(invalid("Missing or unsupported recovery plan")),
            }
        }
    };
    // Do not retain the potentially large serialized plan while replaying.
    line = Vec::new();
    while read_record_line(&mut reader, &mut line, &mut total)? {
        let (record, next_hash) = if let Some(previous) = state.chain_hash {
            let envelope: Envelope = serde_json::from_slice(&line).map_err(io::Error::other)?;
            verify_envelope(&envelope, previous)?;
            (envelope.record, Some(envelope.checksum))
        } else {
            (
                serde_json::from_slice::<Record>(&line).map_err(io::Error::other)?,
                None,
            )
        };
        if !state.accepts(&record) {
            return Err(invalid("Inconsistent recovery record"));
        }
        state.advance(&record);
        state.chain_hash = next_hash;
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (std::path::PathBuf, PlannedStep) {
        let path = std::env::temp_dir().join(format!(
            "renamexar-journal-test-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let step = PlannedStep {
            directory: "C:\\Test".encode_utf16().collect(),
            directory_volume: 7,
            directory_id: [1; 16],
            source: "a.txt".into(),
            target: "b.txt".into(),
            file_volume: 7,
            file_id: [2; 16],
            file_size: 10,
            file_written: 20,
            file_created: 30,
        };
        (path, step)
    }

    #[test]
    fn write_ahead_and_restart() {
        let (path, step) = fixture();
        let mut journal = Journal::create(&path, vec![step.clone()]).unwrap();
        assert!(Journal::create(&path, vec![step]).is_err());
        assert!(journal.applied(0).is_err());
        assert!(journal.complete().is_err());
        journal.intent(0).unwrap();
        let recovered = inspect(&path).unwrap();
        assert!(recovered.pending_intent);
        assert_eq!(recovered.applied, 0);
        journal.applied(0).unwrap();
        assert!(!inspect(&path).unwrap().complete);
        journal.complete().unwrap();
        assert!(inspect(&path).unwrap().complete);
        drop(journal);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn detects_valid_looking_plan_corruption_and_event_changes() {
        let (path, step) = fixture();
        let mut journal = Journal::create(&path, vec![step]).unwrap();
        journal.intent(0).unwrap();
        journal.applied(0).unwrap();
        journal.complete().unwrap();
        drop(journal);
        assert!(inspect(&path).unwrap().integrity_verified());
        let original = std::fs::read_to_string(&path).unwrap();
        assert!(original.contains("a.txt"));
        let corrupted = original.replacen("a.txt", "c.txt", 1);
        assert!(read_state(corrupted.as_bytes()).is_err());
        let lines: Vec<_> = original.lines().collect();
        let reordered = format!("{}\n{}\n{}\n{}\n", lines[0], lines[2], lines[1], lines[3]);
        assert!(read_state(reordered.as_bytes()).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn legacy_journal_is_readable_without_integrity_claim() {
        let (_, step) = fixture();
        let mut bytes = encode(&Record::Plan {
            schema: LEGACY_SCHEMA,
            steps: vec![step],
        })
        .unwrap();
        bytes.extend(encode(&Record::Intent { index: 0 }).unwrap());
        let state = read_state(bytes.as_slice()).unwrap();
        assert!(state.pending_intent);
        assert!(!state.integrity_verified());
    }

    #[test]
    fn rejects_unknown_journal_schema() {
        let (_, step) = fixture();
        let bytes = encode(&Record::Plan {
            schema: JOURNAL_SCHEMA + 1,
            steps: vec![step],
        })
        .unwrap();
        assert!(read_state(bytes.as_slice()).is_err());
    }

    #[test]
    fn torn_record_fails_closed() {
        let (path, step) = fixture();
        drop(Journal::create(&path, vec![step]).unwrap());
        OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap()
            .write_all(b"{")
            .unwrap();
        assert!(inspect(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Location {
    /// First source name and immutable identity/metadata for this file.
    pub original: PlannedStep,
    /// Expected exact spelling after the selected prefix of operations.
    pub current: String,
}

type IdentityKey = (u64, [u8; 16]);

fn initial_locations(steps: &[PlannedStep]) -> io::Result<Vec<Location>> {
    let mut files = std::collections::HashMap::<IdentityKey, usize>::new();
    let mut locations: Vec<Location> = Vec::new();
    let mut names = std::collections::HashSet::new();
    for step in steps {
        let id = (step.file_volume, step.file_id);
        if files.contains_key(&id) {
            continue;
        }
        if !names.insert((
            step.directory_volume,
            step.directory_id,
            step.source.to_uppercase(),
        )) {
            return Err(invalid("Duplicate original entry in recovery plan"));
        }
        files.insert(id, locations.len());
        locations.push(Location {
            original: step.clone(),
            current: step.source.clone(),
        });
    }
    Ok(locations)
}

fn replay(steps: &[PlannedStep], count: usize) -> io::Result<Vec<Location>> {
    if count > steps.len() {
        return Err(invalid("Invalid applied operation count"));
    }
    let mut locations = initial_locations(steps)?;
    let positions: std::collections::HashMap<IdentityKey, usize> = locations
        .iter()
        .enumerate()
        .map(|(i, f)| ((f.original.file_volume, f.original.file_id), i))
        .collect();
    let mut names: std::collections::HashSet<_> = locations
        .iter()
        .map(|f| {
            (
                f.original.directory_volume,
                f.original.directory_id,
                f.current.to_uppercase(),
            )
        })
        .collect();
    for step in &steps[..count] {
        let index = positions[&(step.file_volume, step.file_id)];
        let f = &mut locations[index];
        let o = &f.original;
        if o.directory != step.directory
            || o.directory_id != step.directory_id
            || o.directory_volume != step.directory_volume
            || o.file_size != step.file_size
            || o.file_written != step.file_written
            || o.file_created != step.file_created
            || f.current != step.source
        {
            return Err(invalid("Inconsistent identity or operation sequence"));
        }
        let from = (
            step.directory_volume,
            step.directory_id,
            step.source.to_uppercase(),
        );
        let to = (
            step.directory_volume,
            step.directory_id,
            step.target.to_uppercase(),
        );
        if !names.remove(&from) || !names.insert(to) {
            return Err(invalid("Recovery plan would replace an occupied entry"));
        }
        f.current.clone_from(&step.target);
    }
    Ok(locations)
}

fn validate_sequence(steps: &[PlannedStep]) -> io::Result<()> {
    replay(steps, steps.len()).map(|_| ())
}

impl State {
    /// Replay recorded operations, including temporary intermediate names.
    /// The caller must positively reconcile a pending native operation before
    /// selecting whether its effect is included. This function never mutates
    /// files and does not infer a result from a missing or unreadable entry.
    pub fn locations(&self, pending_applied: bool) -> io::Result<Vec<Location>> {
        if pending_applied && !self.pending_intent {
            return Err(invalid("No pending intent to reconcile"));
        }
        let count = if self.rolling_back {
            self.applied.checked_sub(usize::from(pending_applied))
        } else {
            self.applied.checked_add(usize::from(pending_applied))
        }
        .ok_or_else(|| invalid("Operation count overflow"))?;
        replay(&self.steps, count)
    }
}

#[cfg(test)]
mod location_tests {
    use super::*;
    fn step(id: u8, source: &str, target: &str) -> PlannedStep {
        PlannedStep {
            directory: "C:\\Test".encode_utf16().collect(),
            directory_volume: 7,
            directory_id: [1; 16],
            source: source.into(),
            target: target.into(),
            file_volume: 7,
            file_id: [id; 16],
            file_size: 10,
            file_written: 20,
            file_created: 30,
        }
    }

    #[test]
    fn reconstructs_partial_swap_and_final_names() {
        let mut state = State::new(vec![
            step(2, "a.txt", ".renamexar-temp.tmp"),
            step(3, "b.txt", "a.txt"),
            step(2, ".renamexar-temp.tmp", "b.txt"),
        ])
        .unwrap();
        state.applied = 1;
        state.pending_intent = true;
        let before = state.locations(false).unwrap();
        let after = state.locations(true).unwrap();
        assert_eq!(before[0].current, ".renamexar-temp.tmp");
        assert_eq!(before[1].current, "b.txt");
        assert_eq!(after[1].current, "a.txt");
        state.applied = 3;
        state.pending_intent = false;
        state.complete = true;
        let final_names = state.locations(false).unwrap();
        assert_eq!(final_names[0].current, "b.txt");
        assert_eq!(final_names[1].current, "a.txt");
        assert_eq!(final_names[0].original.source, "a.txt");
    }

    #[test]
    fn rejects_discontinuous_or_overwriting_journal() {
        assert!(State::new(vec![step(2, "a", "b"), step(3, "b", "a")]).is_err());
        assert!(State::new(vec![step(2, "a", "b"), step(2, "c", "d")]).is_err());
        let mut bad = step(2, "b", "c");
        bad.file_written += 1;
        assert!(State::new(vec![step(2, "a", "b"), bad]).is_err());
    }
}

#[cfg(test)]
mod rollback_tests {
    use super::*;
    #[test]
    fn inverse_intent_survives_restart() {
        let path = std::env::temp_dir().join(format!(
            "renamexar-rollback-test-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let step = PlannedStep {
            directory: "C:\\Test".encode_utf16().collect(),
            directory_volume: 7,
            directory_id: [1; 16],
            source: "a".into(),
            target: "b".into(),
            file_volume: 7,
            file_id: [2; 16],
            file_size: 1,
            file_written: 2,
            file_created: 3,
        };
        let mut j = Journal::create(&path, vec![step]).unwrap();
        j.intent(0).unwrap();
        // Native forward operation happened, but its Applied record did not.
        j.rollback(1).unwrap();
        j.undo_intent(0).unwrap();
        let recovered = inspect(&path).unwrap();
        assert!(recovered.rolling_back && recovered.pending_intent);
        assert_eq!(recovered.locations(false).unwrap()[0].current, "b");
        assert_eq!(recovered.locations(true).unwrap()[0].current, "a");
        j.undo_applied(0).unwrap();
        j.restored().unwrap();
        assert!(inspect(&path).unwrap().restored);
        drop(j);
        std::fs::remove_file(path).unwrap();
    }
}
