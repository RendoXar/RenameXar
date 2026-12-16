//! Durable write-ahead record format, independent of the GUI.
//! An incomplete or malformed record is never interpreted as success.
//! This is the journal layer; filesystem reconciliation and history retention
//! are deliberately separate from it.
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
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
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Record {
    Plan { schema: u32, steps: Vec<PlannedStep> },
    Intent { index: usize },
    Applied { index: usize },
    Complete,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct State {
    pub steps: Vec<PlannedStep>,
    pub applied: usize,
    pub pending_intent: bool,
    pub complete: bool,
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

impl State {
    fn new(steps: Vec<PlannedStep>) -> io::Result<Self> {
        if steps.is_empty() || steps.iter().any(|s| {
            s.directory.is_empty()
                || s.directory.contains(&0)
                || crate::planner::validate_name(&s.source).is_err()
                || crate::planner::validate_name(&s.target).is_err()
                || s.source == s.target
        }) {
            return Err(invalid("Invalid recovery plan"));
        }
        Ok(Self { steps, applied: 0, pending_intent: false, complete: false })
    }

    fn accepts(&self, record: &Record) -> bool {
        if self.complete {
            return false;
        }
        match record {
            Record::Intent { index } => !self.pending_intent && *index == self.applied && *index < self.steps.len(),
            Record::Applied { index } => self.pending_intent && *index == self.applied && *index < self.steps.len(),
            Record::Complete => !self.pending_intent && self.applied == self.steps.len(),
            Record::Plan { .. } => false,
        }
    }

    fn advance(&mut self, record: &Record) {
        match record {
            Record::Intent { .. } => self.pending_intent = true,
            Record::Applied { .. } => {
                self.applied += 1;
                self.pending_intent = false;
            }
            Record::Complete => self.complete = true,
            Record::Plan { .. } => unreachable!(),
        }
    }
}

fn encode(record: &Record) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(record).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

const MAX_JOURNAL_BYTES: u64 = 128 * 1024 * 1024;

pub struct Journal {
    file: File,
    state: State,
    failed: bool,
}

impl Journal {
    /// Caller supplies a validated app-owned path under data/recovery.
    /// create_new never replaces an existing recovery file.
    pub fn create(path: &Path, steps: Vec<PlannedStep>) -> io::Result<Self> {
        let state = State::new(steps)?;
        let bytes = encode(&Record::Plan { schema: 1, steps: state.steps.clone() })?;
        // Bound the entire record stream before touching user files.
        let upper_bound = (bytes.len() as u64).saturating_add((state.steps.len() as u64).saturating_mul(128)).saturating_add(128);
        if upper_bound > MAX_JOURNAL_BYTES {
            return Err(invalid("Recovery plan exceeds supported journal size"));
        }
        let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        Ok(Self { file, state, failed: false })
    }

    pub fn state(&self) -> &State {
        &self.state
    }

    fn append(&mut self, record: Record) -> io::Result<()> {
        if self.failed || !self.state.accepts(&record) {
            return Err(invalid("Invalid journal transition or failed storage"));
        }
        let bytes = encode(&record)?;
        // After any failed write or sync the on-disk state is uncertain.
        // Never permit another operation through this journal instance.
        if let Err(error) = self.file.write_all(&bytes).and_then(|_| self.file.sync_all()) {
            self.failed = true;
            return Err(error);
        }
        self.state.advance(&record);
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
}

/// Read-only inspection after restart. A pending intent is ambiguous until
/// the actual directory entries and identity have been inspected.
/// A corrupt or torn record is an error and must be retained for recovery.
pub fn inspect(path: &Path) -> io::Result<State> {
    let mut bytes = Vec::new();
    File::open(path)?.take(MAX_JOURNAL_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_JOURNAL_BYTES || !bytes.ends_with(b"\n") {
        return Err(invalid("Oversized or incomplete recovery record"));
    }
    let text = std::str::from_utf8(&bytes).map_err(io::Error::other)?;
    let mut records = text.lines().map(|line| serde_json::from_str::<Record>(line).map_err(io::Error::other));
    let mut state = match records.next().transpose()? {
        Some(Record::Plan { schema: 1, steps }) => State::new(steps)?,
        _ => return Err(invalid("Missing or unsupported recovery plan")),
    };
    for record in records {
        let record = record?;
        if !state.accepts(&record) {
            return Err(invalid("Inconsistent recovery record"));
        }
        state.advance(&record);
    }
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> (std::path::PathBuf, PlannedStep) {
        let path = std::env::temp_dir().join(format!("renamexar-journal-test-{}-{}.jsonl",
            std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        let step = PlannedStep {
            directory: "C:\\Test".encode_utf16().collect(),
            directory_volume: 7, directory_id: [1; 16],
            source: "a.txt".into(), target: "b.txt".into(),
            file_volume: 7, file_id: [2; 16],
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
    fn torn_record_fails_closed() {
        let (path, step) = fixture();
        drop(Journal::create(&path, vec![step]).unwrap());
        OpenOptions::new().append(true).open(&path).unwrap().write_all(b"{").unwrap();
        assert!(inspect(&path).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
