//! Canonical job state. Import and preview inspect metadata only.
//! This is not a native preflight or a permission to execute a rename.
use crate::planner::validate_name;
use crate::rules::{Context, Engine, Entry};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Debug)]
pub struct FileEntry {
    id: u64,
    #[cfg(windows)]
    captured: Option<crate::executor::Captured>,
    path: PathBuf,
    selected: bool,
    target_override: Option<String>,
    length: u64,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
}

impl FileEntry {
    pub fn id(&self) -> u64 {
        self.id
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    #[cfg(windows)]
    pub fn captured(&self) -> Option<&crate::executor::Captured> {
        self.captured.as_ref()
    }
    pub fn target_override(&self) -> Option<&str> {
        self.target_override.as_deref()
    }
    pub fn selected(&self) -> bool {
        self.selected
    }
    pub fn length(&self) -> u64 {
        self.length
    }
    pub fn created(&self) -> Option<SystemTime> {
        self.created
    }
    pub fn modified(&self) -> Option<SystemTime> {
        self.modified
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Numbering {
    #[default]
    Global,
    PerFolder,
}

#[derive(Clone, Debug)]
pub struct PreviewRow {
    pub id: u64,
    pub original: String,
    pub target: Result<String, String>,
    pub selected: bool,
    pub visible: bool,
    pub changed: bool,
}

#[derive(Default, Debug)]
pub struct Preview {
    pub rows: Vec<PreviewRow>,
    pub selected: usize,
    pub hidden_selected: usize,
    pub changes: usize,
    pub invalid_selected: usize,
    pub rule_error: Option<String>,
}

impl Preview {
    /// This enables requesting preflight only, never actual execution.
    pub fn can_check(&self) -> bool {
        self.changes > 0 && self.invalid_selected == 0 && self.rule_error.is_none()
    }
}

#[derive(Debug)]
pub struct ImportIssue {
    pub path: PathBuf,
    pub message: String,
}

#[derive(Default, Debug)]
pub struct ImportReport {
    pub added: usize,
    pub duplicates: usize,
    pub issues: Vec<ImportIssue>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Extension,
    Size,
    Created,
    Modified,
}

#[derive(Default)]
pub struct Job {
    files: Vec<FileEntry>,
    paths: HashSet<PathBuf>,
    next_id: u64,
    rules: Vec<Entry>,
    compiled: std::sync::Arc<std::sync::OnceLock<Result<Engine, String>>>,
    numbering: Numbering,
    extension_filter: Option<String>,
}

fn is_reparse(meta: &Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // FILE_ATTRIBUTE_REPARSE_POINT, including directory junctions.
        meta.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    false
}

fn inspect_path(path: &Path) -> io::Result<Metadata> {
    // Reject links in the entire supplied path, not only its final entry.
    // These are import-time checks, not a race-free filesystem guarantee.
    for parent in path
        .ancestors()
        .skip(1)
        .filter(|p| p.has_root() && !p.as_os_str().is_empty())
    {
        if is_reparse(&fs::symlink_metadata(parent)?) {
            return Err(io::Error::other("Reparse ancestor is not supported"));
        }
    }
    let meta = fs::symlink_metadata(path)?;
    if is_reparse(&meta) {
        return Err(io::Error::other("Reparse entry is not supported"));
    }
    Ok(meta)
}

impl Job {
    pub fn files(&self) -> &[FileEntry] {
        &self.files
    }
    pub fn is_visible(&self, file: &FileEntry) -> bool {
        visible(&file.path, self.extension_filter.as_deref())
    }
    /// Read-only snapshot for a single preview/preflight worker. Do not copy
    /// the path deduplication index; share the immutable compiled rule revision.
    pub fn preview_snapshot(&self) -> Self {
        Self {
            files: self.files.clone(),
            rules: self.rules.clone(),
            compiled: self.compiled.clone(),
            numbering: self.numbering,
            extension_filter: self.extension_filter.clone(),
            ..Self::default()
        }
    }

    pub fn rules(&self) -> &[Entry] {
        &self.rules
    }
    pub fn set_rules(&mut self, rules: Vec<Entry>) {
        self.rules = rules;
        self.compiled = Default::default();
    }
    pub fn set_numbering(&mut self, numbering: Numbering) {
        self.numbering = numbering;
    }
    pub fn set_filter(&mut self, extension: Option<&str>) {
        self.extension_filter = extension
            .filter(|s| !s.is_empty())
            .map(|s| s.strip_prefix('.').unwrap_or(s).to_lowercase());
    }

    /// The caller can run import on a worker; no content is opened.
    /// Traversal is iterative and does not follow directory reparse points.
    /// Explicit file inputs are always allowed independently of the view filter.
    pub fn import(&mut self, inputs: &[PathBuf], recursive: bool) -> ImportReport {
        let mut report = ImportReport::default();
        let mut stack: Vec<(PathBuf, bool)> =
            inputs.iter().rev().map(|p| (p.clone(), true)).collect();
        let mut visited = HashSet::new();
        while let Some((path, explicit)) = stack.pop() {
            if let Err(e) = self.import_one(
                &path,
                explicit,
                recursive,
                &mut stack,
                &mut visited,
                &mut report,
            ) {
                report.issues.push(ImportIssue {
                    path,
                    message: e.to_string(),
                });
            }
        }
        report
    }

    /// Merge a completed import delta into the existing canonical job.
    /// Keep selections, rules and old IDs untouched.
    pub fn merge_import(&mut self, delta: Job, mut report: ImportReport) -> ImportReport {
        report.added = 0;
        for mut file in delta.files {
            if self.paths.contains(&file.path) {
                report.duplicates += 1;
                continue;
            }
            let Some(id) = self.next_id.checked_add(1) else {
                report.issues.push(ImportIssue {
                    path: file.path,
                    message: "File ID exhausted".into(),
                });
                continue;
            };
            file.id = id;
            self.next_id = id;
            self.paths.insert(file.path.clone());
            self.files.push(file);
            report.added += 1;
        }
        report
    }

    fn import_one(
        &mut self,
        path: &Path,
        explicit: bool,
        recursive: bool,
        stack: &mut Vec<(PathBuf, bool)>,
        visited: &mut HashSet<PathBuf>,
        report: &mut ImportReport,
    ) -> io::Result<()> {
        let path = std::path::absolute(path)?;
        let meta = inspect_path(&path)?;
        if meta.is_dir() {
            if !explicit && !recursive {
                return Ok(());
            }
            let canonical = fs::canonicalize(&path)?;
            if !visited.insert(canonical.clone()) {
                return Ok(());
            }
            let mut children = Vec::new();
            for entry in fs::read_dir(&canonical)? {
                match entry {
                    Ok(entry) => children.push(entry.path()),
                    Err(e) => report.issues.push(ImportIssue {
                        path: canonical.clone(),
                        message: e.to_string(),
                    }),
                }
            }
            children.sort_by(|a, b| {
                natural_cmp(
                    &a.file_name().unwrap_or_default().to_string_lossy(),
                    &b.file_name().unwrap_or_default().to_string_lossy(),
                )
                .then_with(|| a.cmp(b))
            });
            stack.extend(children.into_iter().rev().map(|p| (p, false)));
            return Ok(());
        }
        if !meta.is_file() {
            return Err(io::Error::other("Not a regular file"));
        }
        let canonical = fs::canonicalize(&path)?;
        let meta = inspect_path(&canonical)?;
        if !meta.is_file() {
            return Err(io::Error::other("File changed during import"));
        }
        if self.paths.contains(&canonical) {
            report.duplicates += 1;
            return Ok(());
        }
        #[cfg(windows)]
        let captured = Some(crate::executor::Captured::capture(&canonical)?);
        #[cfg(windows)]
        let (length, created, modified) = {
            let stamp = captured.as_ref().expect("Captured above").stamp();
            (stamp.size, filetime(stamp.created), filetime(stamp.written))
        };
        #[cfg(not(windows))]
        let (length, created, modified) = (meta.len(), meta.created().ok(), meta.modified().ok());
        let id = self
            .next_id
            .checked_add(1)
            .ok_or_else(|| io::Error::other("File ID exhausted"))?;
        self.next_id = id;
        self.paths.insert(canonical.clone());
        self.files.push(FileEntry {
            id,
            #[cfg(windows)]
            captured,
            path: canonical,
            selected: true,
            target_override: None,
            length,
            created,
            modified,
        });
        report.added += 1;
        Ok(())
    }

    pub fn select(&mut self, id: u64, selected: bool) {
        if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
            file.selected = selected;
        }
    }

    pub fn select_visible(&mut self, selected: bool) {
        let filter = self.extension_filter.as_deref();
        for file in &mut self.files {
            if visible(&file.path, filter) {
                file.selected = selected;
            }
        }
    }

    /// Removes working-list rows only. Never removes a filesystem entry.
    pub fn remove(&mut self, ids: &HashSet<u64>) {
        let paths = &mut self.paths;
        self.files.retain(|f| {
            if ids.contains(&f.id) {
                paths.remove(&f.path);
                false
            } else {
                true
            }
        });
    }

    pub fn clear(&mut self) {
        self.files = Vec::new();
        self.paths = HashSet::new();
        // Keep rule configuration, filter and monotonically increasing IDs.
    }

    pub fn set_override(&mut self, id: u64, target: Option<String>) -> bool {
        if let Some(file) = self.files.iter_mut().find(|f| f.id == id) {
            file.target_override = target;
            true
        } else {
            false
        }
    }

    pub fn sort_natural(&mut self, descending: bool) {
        self.sort(SortBy::Name, descending);
    }

    pub fn sort(&mut self, field: SortBy, descending: bool) {
        // Compute normalized keys once per entry, not twice per comparison.
        let keys: HashMap<_, _> = self
            .files
            .iter()
            .map(|file| {
                let name = file
                    .path
                    .file_name()
                    .unwrap_or_default()
                    .to_string_lossy()
                    .into_owned();
                let folded = name.to_lowercase();
                let extension = if field == SortBy::Extension {
                    file.path
                        .extension()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .to_lowercase()
                } else {
                    String::new()
                };
                (file.id, (name, folded, extension))
            })
            .collect();
        self.files.sort_by(|a, b| {
            let ak = &keys[&a.id];
            let bk = &keys[&b.id];
            let order = match field {
                SortBy::Name => Ordering::Equal,
                SortBy::Extension => ak.2.cmp(&bk.2),
                SortBy::Size => a.length.cmp(&b.length),
                SortBy::Created => a.created.cmp(&b.created),
                SortBy::Modified => a.modified.cmp(&b.modified),
            }
            .then_with(|| natural_folded_cmp(&ak.1, &bk.1))
            .then_with(|| ak.0.cmp(&bk.0))
            .then_with(|| a.path.cmp(&b.path));
            if descending {
                order.reverse()
            } else {
                order
            }
        });
    }

    pub fn move_file(&mut self, id: u64, index: usize) -> bool {
        let Some(old) = self.files.iter().position(|f| f.id == id) else {
            return false;
        };
        let row = self.files.remove(old);
        self.files.insert(index.min(self.files.len()), row);
        true
    }

    /// Recalculate every selected row from the original name. Numbering is
    /// based on selected order including hidden rows; filtering is view only.
    /// Unselected rows never participate in a rename or consume a number.
    pub fn preview(&self) -> Preview {
        let engine = self.compiled.get_or_init(|| Engine::new(&self.rules));
        let (need_created, need_modified) = engine
            .as_ref()
            .map_or((false, false), Engine::date_requirements);
        let mut out = Preview {
            rule_error: engine.as_ref().err().cloned(),
            ..Preview::default()
        };
        let mut global = 0usize;
        let mut folders: HashMap<&Path, usize> = HashMap::new();
        for file in &self.files {
            let name = file.path.file_name().and_then(|n| n.to_str());
            let original = file
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            let shown = visible(&file.path, self.extension_filter.as_deref());
            let target = if !file.selected {
                Ok(original.clone())
            } else {
                out.selected += 1;
                if !shown {
                    out.hidden_selected += 1;
                }
                let parent = file.path.parent().unwrap_or(Path::new(""));
                let index = match self.numbering {
                    Numbering::Global => {
                        let i = global;
                        global += 1;
                        i
                    }
                    Numbering::PerFolder => {
                        let counter = folders.entry(parent).or_default();
                        let i = *counter;
                        *counter += 1;
                        i
                    }
                };
                let folder = parent.file_name().and_then(|n| n.to_str()).unwrap_or("");
                let created = if need_created {
                    file.created.map(date_utc).unwrap_or_default()
                } else {
                    String::new()
                };
                let modified = if need_modified {
                    file.modified.map(date_utc).unwrap_or_default()
                } else {
                    String::new()
                };
                // Preserve the actual path even when a leaf cannot be converted
                // to Unicode; block it rather than rename a lossy substitute.
                (|| {
                    let name =
                        name.ok_or("Filename cannot be represented losslessly in the rule engine")?;
                    let engine = engine.as_ref().map_err(Clone::clone)?;
                    validate_name(name).map_err(str::to_owned)?;
                    let value = match &file.target_override {
                        Some(value) => {
                            engine.validate_override(name, value)?;
                            value.clone()
                        }
                        None => engine.apply(
                            name,
                            &Context {
                                index,
                                folder,
                                created: &created,
                                modified: &modified,
                            },
                        )?,
                    };
                    validate_name(&value).map_err(str::to_owned)?;
                    Ok(value)
                })()
            };
            let changed = file.selected && target.as_ref().is_ok_and(|s| s != &original);
            if file.selected && target.is_err() {
                out.invalid_selected += 1;
            }
            if changed {
                out.changes += 1;
            }
            out.rows.push(PreviewRow {
                id: file.id,
                original,
                target,
                selected: file.selected,
                visible: shown,
                changed,
            });
        }
        out
    }
}

fn visible(path: &Path, filter: Option<&str>) -> bool {
    filter.is_none_or(|f| {
        path.extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.to_lowercase() == f)
    })
}

/// Compare runs of ASCII digits by significant length then value, avoiding
/// integer parsing/overflow. Leading-zero ties and case ties are deterministic.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    natural_folded_cmp(&a.to_lowercase(), &b.to_lowercase()).then_with(|| a.cmp(b))
}

fn natural_folded_cmp(a: &str, b: &str) -> Ordering {
    let a_bytes = a.as_bytes();
    let b_bytes = b.as_bytes();
    let (mut i, mut j) = (0, 0);
    while i < a_bytes.len() && j < b_bytes.len() {
        if a_bytes[i].is_ascii_digit() && b_bytes[j].is_ascii_digit() {
            let a_end = i + a_bytes[i..]
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .count();
            let b_end = j + b_bytes[j..]
                .iter()
                .take_while(|c| c.is_ascii_digit())
                .count();
            let ar = &a_bytes[i..a_end];
            let br = &b_bytes[j..b_end];
            let av = &ar[ar.iter().take_while(|c| **c == b'0').count()..];
            let bv = &br[br.iter().take_while(|c| **c == b'0').count()..];
            let cmp = av
                .len()
                .cmp(&bv.len())
                .then_with(|| av.cmp(bv))
                .then_with(|| ar.len().cmp(&br.len()));
            if cmp != Ordering::Equal {
                return cmp;
            }
            i = a_end;
            j = b_end;
        } else {
            let cmp = a_bytes[i].cmp(&b_bytes[j]);
            if cmp != Ordering::Equal {
                return cmp;
            }
            i += 1;
            j += 1;
        }
    }
    (a_bytes.len() - i).cmp(&(b_bytes.len() - j))
}

#[cfg(windows)]
fn filetime(ticks: u64) -> Option<SystemTime> {
    const UNIX_TICKS: u64 = 116_444_736_000_000_000;
    let delta = ticks.abs_diff(UNIX_TICKS);
    let duration =
        std::time::Duration::new(delta / 10_000_000, ((delta % 10_000_000) * 100) as u32);
    if ticks >= UNIX_TICKS {
        UNIX_EPOCH.checked_add(duration)
    } else {
        UNIX_EPOCH.checked_sub(duration)
    }
}

/// ISO calendar date in UTC. No timezone dependency or locale-dependent names.
/// Metadata before the Unix epoch is handled with floor division.
pub fn date_utc(time: SystemTime) -> String {
    let seconds = match time.duration_since(UNIX_EPOCH) {
        Ok(d) => i128::from(d.as_secs()),
        Err(e) => {
            -i128::from(e.duration().as_secs())
                - if e.duration().subsec_nanos() != 0 {
                    1
                } else {
                    0
                }
        }
    };
    let z = seconds.div_euclid(86400) + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::Rule;

    fn row(id: u64, path: &str) -> FileEntry {
        FileEntry {
            id,
            #[cfg(windows)]
            captured: None,
            path: PathBuf::from(path),
            selected: true,
            target_override: None,
            length: 10,
            created: Some(UNIX_EPOCH),
            modified: Some(UNIX_EPOCH),
        }
    }

    #[test]
    fn natural_order_has_no_number_overflow() {
        let mut names = [
            "File10",
            "File2",
            "File1",
            "File0002",
            "File99999999999999999999999999999",
        ];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(
            names,
            [
                "File1",
                "File2",
                "File0002",
                "File10",
                "File99999999999999999999999999999"
            ]
        );
    }

    #[test]
    fn sort_keys_preserve_natural_ties_and_metadata_order() {
        let mut a = row(1, "folder/File10.jpg");
        let mut b = row(2, "folder/File2.png");
        let mut c = row(3, "other/File2.jpg");
        a.length = 5;
        b.length = 10;
        c.length = 5;
        let mut job = Job {
            files: vec![a, b, c],
            ..Job::default()
        };
        job.sort(SortBy::Name, false);
        assert_eq!(
            job.files().iter().map(FileEntry::id).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
        job.sort(SortBy::Extension, false);
        assert_eq!(
            job.files().iter().map(FileEntry::id).collect::<Vec<_>>(),
            vec![3, 1, 2]
        );
        job.sort(SortBy::Size, true);
        assert_eq!(
            job.files().iter().map(FileEntry::id).collect::<Vec<_>>(),
            vec![2, 1, 3]
        );
        job.sort(SortBy::Created, false);
        assert_eq!(
            job.files().iter().map(FileEntry::id).collect::<Vec<_>>(),
            vec![3, 2, 1]
        );
    }

    #[test]
    fn snapshot_keeps_its_rule_revision_after_editor_changes() {
        let mut job = Job {
            files: vec![row(1, "folder/a.jpg")],
            ..Job::default()
        };
        job.set_rules(vec![Entry {
            enabled: true,
            rule: Rule::Prefix("old-".into()),
        }]);
        let old = job.preview_snapshot();
        job.set_rules(vec![Entry {
            enabled: true,
            rule: Rule::Prefix("new-".into()),
        }]);
        assert_eq!(old.preview().rows[0].target.as_deref(), Ok("old-a.jpg"));
        assert_eq!(job.preview().rows[0].target.as_deref(), Ok("new-a.jpg"));
        job.set_override(1, Some("manual.jpg".into()));
        assert_eq!(old.preview().rows[0].target.as_deref(), Ok("old-a.jpg"));
    }

    #[test]
    fn hidden_selection_keeps_numbering_and_filter_is_view_only() {
        let mut job = Job {
            files: vec![
                row(1, "folder/a.jpg"),
                row(2, "folder/b.png"),
                row(3, "other/c.jpg"),
            ],
            ..Job::default()
        };
        job.set_rules(vec![Entry {
            enabled: true,
            rule: Rule::Number {
                start: 1,
                step: 1,
                digits: 3,
            },
        }]);
        job.set_filter(Some("jpg"));
        let p = job.preview();
        assert_eq!(p.hidden_selected, 1);
        assert_eq!(p.changes, 3);
        assert_eq!(p.rows[2].target.as_deref(), Ok("c_003.jpg"));
        job.set_numbering(Numbering::PerFolder);
        assert_eq!(job.preview().rows[2].target.as_deref(), Ok("c_001.jpg"));
        job.select(2, false);
        assert_eq!(job.preview().selected, 2);
    }

    #[test]
    fn override_and_invalid_rule_block_preflight() {
        let mut job = Job {
            files: vec![row(1, "folder/a.jpg")],
            ..Job::default()
        };
        job.set_override(1, Some("NUL.txt".into()));
        assert!(!job.preview().can_check());
        job.set_override(1, Some("b.png".into()));
        assert!(!job.preview().can_check());
        job.set_override(1, Some("b.jpg".into()));
        assert!(job.preview().can_check());
        job.set_rules(vec![Entry {
            enabled: true,
            rule: Rule::Regex {
                pattern: "[".into(),
                replacement: "".into(),
            },
        }]);
        assert!(!job.preview().can_check());
    }

    #[test]
    fn utc_dates() {
        assert_eq!(date_utc(UNIX_EPOCH), "1970-01-01");
        assert_eq!(
            date_utc(UNIX_EPOCH - std::time::Duration::from_secs(1)),
            "1969-12-31"
        );
        assert_eq!(
            date_utc(UNIX_EPOCH + std::time::Duration::from_secs(951782400)),
            "2000-02-29"
        );
    }

    #[test]
    fn import_deduplicates_and_clear_never_deletes_files() {
        let root = std::env::temp_dir().join(format!(
            "renamexar-import-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("a.txt"), b"a").unwrap();
        fs::write(root.join("sub/b.txt"), b"b").unwrap();
        let mut job = Job::default();
        let report = job.import(&[root.clone(), root.join("a.txt")], false);
        assert_eq!(report.added, 1);
        assert_eq!(report.duplicates, 1);
        job.set_rules(vec![Entry {
            enabled: true,
            rule: Rule::Prefix("keep-".into()),
        }]);
        let old_id = job.files()[0].id();
        job.select(old_id, false);
        let mut delta = Job::default();
        let report = delta.import(std::slice::from_ref(&root), true);
        assert_eq!(report.added, 2);
        let report = job.merge_import(delta, report);
        assert_eq!(report.added, 1);
        assert_eq!(report.duplicates, 1);
        assert_eq!(job.files()[0].id(), old_id);
        assert!(!job.files()[0].selected());
        assert_ne!(job.files()[1].id(), old_id);
        assert_eq!(job.preview().rows[1].target.as_deref(), Ok("keep-b.txt"));
        job.clear();
        assert!(root.join("a.txt").is_file());
        assert!(root.join("sub/b.txt").is_file());
        fs::remove_file(root.join("a.txt")).unwrap();
        fs::remove_file(root.join("sub/b.txt")).unwrap();
        fs::remove_dir(root.join("sub")).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
