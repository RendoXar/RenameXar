//! Single canonical workspace with immutable confirmation and worker execution.
//! Windows integration must pass the combined native acceptance before delivery.
use crate::updater_core::{self, Offer, Package};
use crate::{FileRow, MainWindow, ReviewRow, RuleRow};
use renamexar::settings::{self, Profile, Settings};
use renamexar::{
    files::{ImportReport, Job, Numbering, Preview, SortBy},
    rules::{Entry, Rule},
};
use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, ModelRc, SharedString, VecModel};
use std::{cell::RefCell, collections::HashSet, path::PathBuf, rc::Rc, sync::mpsc};

fn t(en: bool, de: &'static str, english: &'static str) -> &'static str {
    if en {
        english
    } else {
        de
    }
}
fn model<T: Clone + 'static>(rows: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(rows))
}

#[cfg(windows)]
struct PendingDialog {
    purpose: PickPurpose,
    request: crate::native_dialog::Request,
    receiver: mpsc::Receiver<crate::native_dialog::Selection>,
}
#[cfg(windows)]
enum PickPurpose {
    Files,
    Folder,
    ProfileImport,
    ProfileExport(Profile),
}
type Imported = (Job, ImportReport);

/// Always publish one terminal result, even if a worker panics. A failed
/// thread start is returned immediately; no busy state may depend on it.
fn spawn_worker<T: Send + 'static>(
    name: &'static str,
    weak: slint::Weak<MainWindow>,
    finish: fn(MainWindow),
    task: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<mpsc::Receiver<Result<T, String>>, String> {
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
                .unwrap_or_else(|_| Err(format!("{name}: worker stopped unexpectedly")));
            let _ = tx.send(result);
            let _ = weak.upgrade_in_event_loop(finish);
        })
        .map_err(|error| error.to_string())?;
    Ok(rx)
}

#[cfg(windows)]
enum Checked {
    Rename(renamexar::executor::Prepared, HashSet<u64>),
    Restore(renamexar::executor::RestoreReview),
    Archive(String),
}
#[cfg(windows)]
impl Checked {
    fn review_rows(&self) -> Result<Vec<ReviewRow>, String> {
        let pairs = match self {
            Self::Rename(plan, _) => plan.name_pairs(),
            Self::Restore(plan) => plan.name_pairs().map_err(|e| e.to_string())?,
            Self::Archive(_) => Vec::new(),
        };
        Ok(pairs
            .into_iter()
            .map(|p| ReviewRow {
                directory: p.directory.to_string_lossy().as_ref().into(),
                source: p.source.into(),
                target: p.target.into(),
            })
            .collect())
    }

    fn counts(&self) -> (usize, usize) {
        match self {
            Self::Rename(p, _) => (p.changed_files(), p.operations()),
            Self::Restore(p) => (p.changed_files(), p.operations()),
            Self::Archive(_) => (0, 0),
        }
    }
}
#[cfg(windows)]
struct Finished {
    result: Result<renamexar::executor::Outcome, String>,
    renamed: HashSet<u64>,
    archival: bool,
    retention_warning: Option<String>,
}
#[cfg(windows)]
type CancelFlag = std::sync::Arc<std::sync::atomic::AtomicBool>;
#[derive(Clone)]
struct HistoryChoice {
    name: String,
    from_history: bool,
    actionable: bool,
}

struct HistorySnapshot {
    rows: Vec<String>,
    details: Vec<String>,
    choices: Vec<HistoryChoice>,
    errors: Vec<String>,
    recovery_blocked: bool,
}

#[derive(Default)]
enum UpdateState {
    #[default]
    Idle,
    Checking,
    Current,
    Available(Offer),
    Downloading,
    Ready(Package),
    Error(String),
}

pub struct Controller {
    ui: slint::Weak<MainWindow>,
    job: Job,
    preview_revision: u64,
    rendered_revision: Option<u64>,
    preview_worker: Option<(u64, mpsc::Receiver<Result<Preview, String>>)>,
    prefs: Settings,
    update: UpdateState,
    update_rx: Option<mpsc::Receiver<UpdateState>>,
    update_started: bool,
    history_worker: Option<mpsc::Receiver<Result<HistorySnapshot, String>>>,
    history_details: Vec<String>,
    history_choices: Vec<HistoryChoice>,
    recovery_blocked: bool,
    active_file: Option<u64>,
    active_rule: Option<usize>,
    draft_error: Option<String>,
    importing: Option<mpsc::Receiver<Result<Imported, String>>>,
    queued_drops: Vec<PathBuf>,
    #[cfg(windows)]
    pending: Option<PendingDialog>,
    #[cfg(windows)]
    checking: Option<mpsc::Receiver<Result<Checked, String>>>,
    #[cfg(windows)]
    checked: Option<Checked>,
    #[cfg(windows)]
    running: Option<(CancelFlag, mpsc::Receiver<Result<Finished, String>>)>,
}
impl Controller {
    pub fn attach(ui: &MainWindow) -> Rc<RefCell<Self>> {
        let (prefs, load_error) = match settings::load() {
            Ok(s) => (s, None),
            Err(e) => (Settings::default(), Some(e.to_string())),
        };
        ui.set_english(prefs.english);
        ui.set_product_version(updater_core::VERSION.into());
        ui.set_history_limit(prefs.history_limit as i32);
        let mut warnings = load_error.into_iter().collect::<Vec<_>>();
        match settings::remnants() {
            Ok(paths) if !paths.is_empty() => warnings.push(format!(
                "{}:\n{}",
                t(
                    prefs.english,
                    "Erhaltene Einstellungsreste",
                    "Retained settings remnants"
                ),
                paths
                    .iter()
                    .map(|p| p.display().to_string())
                    .collect::<Vec<_>>()
                    .join("\n")
            )),
            Err(error) => warnings.push(error.to_string()),
            _ => {}
        }
        if !warnings.is_empty() {
            let message = warnings.join("\n");
            ui.set_settings_message(message.clone().into());
            ui.set_status(message.into());
        }
        let state = Rc::new(RefCell::new(Self {
            ui: ui.as_weak(),
            job: Job::default(),
            preview_revision: 0,
            rendered_revision: None,
            preview_worker: None,
            prefs,
            update: UpdateState::Idle,
            update_rx: None,
            update_started: false,
            history_worker: None,
            history_details: Vec::new(),
            history_choices: Vec::new(),
            recovery_blocked: false,
            active_file: None,
            active_rule: None,
            draft_error: None,
            importing: None,
            queued_drops: Vec::new(),
            #[cfg(windows)]
            pending: None,
            #[cfg(windows)]
            checking: None,
            #[cfg(windows)]
            checked: None,
            #[cfg(windows)]
            running: None,
        }));
        macro_rules! bind {
            ($callback:ident, || $method:ident()) => {{
                let state = state.clone();
                ui.$callback(move || state.borrow_mut().$method());
            }};
            ($callback:ident, |$($arg:ident),*| $method:ident($($expr:expr),*)) => {{
                let state = state.clone();
                ui.$callback(move |$($arg),*| state.borrow_mut().$method($($expr),*));
            }};
        }
        bind!(on_pick, |files| pick(files));
        bind!(on_sort_files, |field, desc| sort_files(field, desc));
        #[cfg(windows)]
        bind!(on_dialog_finished, || dialog_finished());
        bind!(on_import_finished, || import_finished());
        bind!(on_preview_finished, || preview_finished());
        bind!(on_select_file, |id, selected| select_file(id, selected));
        bind!(on_activate_file, |id| activate_file(id));
        bind!(on_file_command, |command| file_command(command));
        bind!(on_filter_changed, |value| filter(value));
        bind!(on_numbering_changed, |folder| numbering(folder));
        bind!(on_add_rule, |kind| add_rule(kind));
        bind!(on_select_rule, |index| select_rule(index));
        bind!(on_rule_command, |command| rule_command(command));
        bind!(on_edit_rule, |a, b, c| edit_rule(a, b, c));
        bind!(on_override_name, |value, apply| override_name(value, apply));
        bind!(on_language_changed, |en| language(en));
        bind!(on_check_job, || check_job());
        bind!(on_check_finished, || check_finished());
        bind!(on_review_history, |index| review_history(index));
        bind!(on_confirm_checked, || confirm_checked());
        bind!(on_dismiss_check, || dismiss_check());
        bind!(on_cancel_execution, || cancel_execution());
        bind!(on_execution_finished, || execution_finished());
        bind!(on_close_result, |history| close_result(history));
        bind!(on_history_limit_changed, |limit| history_limit(limit));
        bind!(on_profile_command, |command, index, name| profile_command(
            command, index, name
        ));
        bind!(on_open_history, || open_history());
        bind!(on_history_finished, || history_finished());
        bind!(on_select_history, |index| select_history(index));
        bind!(on_reset_settings, || reset_settings());
        bind!(on_ui_ready, || ui_ready());
        bind!(on_update_check, || check_updates());
        bind!(on_update_download, || download_update());
        bind!(on_update_finished, || finish_update());
        bind!(on_update_install, || install_update());
        bind!(on_update_discard, || discard_update());
        bind!(on_update_automatic, |value| automatic_update(value));
        let weak = Rc::downgrade(&state);
        let ready_ui = ui.as_weak();
        let mut first_redraw = true;
        ui.window().on_winit_window_event(move |_, event| {
            if first_redraw && matches!(event, winit::event::WindowEvent::RedrawRequested) {
                first_redraw = false;
                let _ = ready_ui.upgrade_in_event_loop(|ui| ui.invoke_ui_ready());
            }
            if let (Some(state), winit::event::WindowEvent::DroppedFile(path)) =
                (weak.upgrade(), event)
            {
                let mut s = state.borrow_mut();
                if s.importing.is_some() {
                    s.queued_drops.push(path.clone());
                } else if s.editable() {
                    s.start_import(vec![path.clone()]);
                }
            }
            EventResult::Propagate
        });
        state.borrow_mut().scan_recovery();
        state.borrow_mut().refresh();
        state.borrow().render_updates();
        state
    }

    pub fn close_requested(&self) -> bool {
        #[cfg(windows)]
        if self.pending.is_some() || self.checking.is_some() || self.running.is_some() {
            return false;
        }
        self.importing.is_none() && self.update_rx.is_none() && self.history_worker.is_none()
    }
    fn english(&self) -> bool {
        self.ui.upgrade().is_some_and(|ui| ui.get_english())
    }
    fn editable(&self) -> bool {
        self.ui.upgrade().is_some_and(|ui| {
            !ui.get_busy()
                && !ui.get_settings_open()
                && !ui.get_check_open()
                && !ui.get_history_open()
                && !ui.get_result_open()
                && !ui.get_import_details_open()
        })
    }
    fn status(&self, value: impl Into<SharedString>) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_status(value.into());
        }
    }
    fn refresh(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        self.preview_revision = self.preview_revision.wrapping_add(1);
        self.rendered_revision = None;
        ui.set_has_check(false);
        ui.set_recovery_blocked(self.recovery_blocked);
        self.render_updates();
        self.refresh_chrome();
        self.start_preview();
    }

    fn start_preview(&mut self) {
        const WORKER_THRESHOLD: usize = 2000;
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if self.preview_worker.is_some() {
            ui.set_preview_pending(true);
            return;
        }
        if self.job.files().len() < WORKER_THRESHOLD {
            let preview = self.job.preview();
            self.render_preview(preview);
            return;
        }
        ui.set_preview_pending(true);
        let revision = self.preview_revision;
        let snapshot = self.job.preview_snapshot();
        match spawn_worker(
            "renamexar-preview",
            self.ui.clone(),
            |ui| ui.invoke_preview_finished(),
            move || Ok(snapshot.preview()),
        ) {
            Ok(rx) => self.preview_worker = Some((revision, rx)),
            Err(error) => {
                ui.set_preview_pending(false);
                ui.set_summary(error.clone().into());
                self.status(error);
            }
        }
    }

    fn preview_finished(&mut self) {
        let Some((revision, rx)) = self.preview_worker.take() else {
            return;
        };
        if revision != self.preview_revision {
            // At most one preview task exists; coalesce intermediate edits.
            self.start_preview();
            return;
        }
        match rx.try_recv() {
            Ok(Ok(preview)) => self.render_preview(preview),
            result => {
                if let Some(ui) = self.ui.upgrade() {
                    let error = match result {
                        Ok(Err(error)) => error,
                        Err(error) => error.to_string(),
                        Ok(Ok(_)) => unreachable!(),
                    };
                    ui.set_preview_pending(false);
                    ui.set_summary(error.clone().into());
                    self.status(error);
                }
            }
        }
    }

    fn render_preview(&mut self, p: Preview) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let en = ui.get_english();
        let count = p.rows.len();
        let error = self.draft_error.as_ref().or(p.rule_error.as_ref());
        ui.set_rule_error(error.map_or_else(SharedString::default, |e| e.as_str().into()));
        ui.set_summary(
            format!(
                "{} {} · {} {} · {} {} · {} {} · {} {}",
                count,
                t(en, "Dateien", "files"),
                p.selected,
                t(en, "ausgewählt", "selected"),
                p.hidden_selected,
                t(en, "davon ausgeblendet", "hidden selected"),
                p.changes,
                t(en, "Änderungen", "changes"),
                p.invalid_selected,
                t(en, "ungültig", "invalid")
            )
            .into(),
        );
        self.rendered_revision = Some(self.preview_revision);
        ui.set_preview_pending(false);
        ui.set_has_check(p.can_check() && self.draft_error.is_none() && !self.recovery_blocked);
        ui.set_recovery_blocked(self.recovery_blocked);
        self.render_updates();
        let invalid_draft = self.draft_error.is_some();
        let rows = p
            .rows
            .into_iter()
            .filter(|r| r.visible)
            .map(|r| {
                let invalid = r.target.is_err() || (invalid_draft && r.selected);
                let proposed = if invalid_draft && r.selected {
                    t(en, "Regel ungültig", "Invalid rule").into()
                } else {
                    r.target.unwrap_or_else(|e| e)
                };
                FileRow {
                    id: r.id.to_string().into(),
                    original: r.original.into(),
                    proposed: proposed.into(),
                    selected: r.selected,
                    invalid,
                    changed: r.changed && !invalid,
                }
            })
            .collect();
        ui.set_rows(model(rows));
    }

    fn refresh_chrome(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let en = ui.get_english();
        ui.set_profiles(model(
            std::iter::once(t(en, "Profil laden", "Load profile").into())
                .chain(
                    Settings::samples(en)
                        .into_iter()
                        .map(|p| {
                            SharedString::from(format!(
                                "{}: {}",
                                t(en, "Beispiel", "Sample"),
                                p.name
                            ))
                        })
                        .chain(
                            self.prefs
                                .profiles
                                .iter()
                                .map(|p| SharedString::from(p.name.as_str())),
                        ),
                )
                .collect(),
        ));
        ui.set_rule_types(model(
            std::iter::once(t(en, "+ Regel hinzufügen", "+ Add rule").into())
                .chain((0..13).map(|k| rule_label(k, en).into()))
                .collect(),
        ));
        ui.set_rule_rows(model(
            self.job
                .rules()
                .iter()
                .map(|e| RuleRow {
                    label: rule_label(kind(&e.rule), en).into(),
                    enabled: e.enabled,
                })
                .collect(),
        ));
        ui.set_active_rule(self.active_rule.map_or(-1, |i| i as i32));
        self.refresh_active();
    }

    fn refresh_active(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let active = self.active_file.and_then(|id| {
            self.job
                .files()
                .iter()
                .find(|f| f.id() == id && self.job.is_visible(f))
        });
        if let Some(f) = active {
            ui.set_active_file(f.id().to_string().into());
            ui.set_active_path(f.path().to_string_lossy().as_ref().into());
        } else {
            self.active_file = None;
            ui.set_active_file("".into());
            ui.set_active_path("".into());
            ui.set_override_text("".into());
        }
    }

    #[cfg(windows)]
    fn pick(&mut self, files: bool) {
        if !self.editable() {
            return;
        }
        self.pick_native(if files {
            PickPurpose::Files
        } else {
            PickPurpose::Folder
        });
    }
    #[cfg(windows)]
    fn pick_native(&mut self, purpose: PickPurpose) {
        use raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if ui.get_busy() || self.pending.is_some() {
            return;
        }
        let kind = match &purpose {
            PickPurpose::Files => "files",
            PickPurpose::Folder => "folder",
            PickPurpose::ProfileImport => "profile-import",
            PickPurpose::ProfileExport(_) => "profile-export",
        };
        let owner = ui
            .window()
            .with_winit_window(|window| match window.window_handle().ok()?.as_raw() {
                RawWindowHandle::Win32(handle) => Some(handle.hwnd),
                _ => None,
            })
            .flatten();
        let Some(owner) = owner else {
            self.status(t(
                self.english(),
                "Fensterkennung fehlt.",
                "Native window unavailable.",
            ));
            return;
        };
        let (tx, receiver) = mpsc::channel();
        let weak = self.ui.clone();
        match crate::native_dialog::Request::start(owner, self.english(), kind, move |r| {
            let _ = tx.send(r);
            let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_dialog_finished());
        }) {
            Ok(request) => {
                self.pending = Some(PendingDialog {
                    purpose,
                    request,
                    receiver,
                });
                ui.set_busy(true);
            }
            Err(error) => self.status(error),
        }
    }
    #[cfg(not(windows))]
    fn pick(&mut self, files: bool) {
        if !self.editable() {
            return;
        }
        let picker = rfd::FileDialog::new();
        let paths = if files {
            picker.pick_files().unwrap_or_default()
        } else {
            picker.pick_folder().into_iter().collect()
        };
        self.start_import(paths);
    }
    #[cfg(windows)]
    fn dialog_finished(&mut self) {
        let Some(p) = self.pending.take() else {
            return;
        };
        let result = p.receiver.try_recv();
        drop(p.request);
        if let Some(ui) = self.ui.upgrade() {
            ui.set_busy(false);
        }
        match result {
            Ok(Ok(paths)) => match p.purpose {
                PickPurpose::Files | PickPurpose::Folder => self.start_import(paths),
                PickPurpose::ProfileImport => {
                    if let Some(path) = paths.first() {
                        self.import_profile(path);
                    }
                }
                PickPurpose::ProfileExport(profile) => {
                    if let Some(path) = paths.first() {
                        self.export_profile(path, &profile);
                    }
                }
            },
            Ok(Err(e)) => self.status(e),
            Err(e) => self.status(e.to_string()),
        }
    }

    fn start_import(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty() || self.importing.is_some() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let recursive = ui.get_recursive();
        // A worker builds only an import delta. The existing job and
        // rule chain stay in the controller even if the worker fails.
        match spawn_worker(
            "renamexar-import",
            self.ui.clone(),
            |ui| ui.invoke_import_finished(),
            move || {
                let mut delta = Job::default();
                let report = delta.import(&paths, recursive);
                Ok((delta, report))
            },
        ) {
            Ok(rx) => {
                self.importing = Some(rx);
                ui.set_busy(true);
                self.status(t(self.english(), "Import läuft …", "Importing …"));
            }
            Err(error) => self.status(error),
        }
    }
    fn import_finished(&mut self) {
        let Some(receiver) = self.importing.take() else {
            return;
        };
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        ui.set_busy(false);
        match receiver.try_recv() {
            Ok(Ok((delta, report))) => {
                let report = self.job.merge_import(delta, report);
                let en = self.english();
                if !report.issues.is_empty() {
                    let mut details = ui.get_import_details().to_string();
                    for issue in &report.issues {
                        use std::fmt::Write as _;
                        // Bound temporary diagnostic memory; preserve counts.
                        if details.len() >= 256 * 1024 {
                            if !details.ends_with("\n…\n") {
                                details.push_str("\n…\n");
                            }
                            break;
                        }
                        let _ = writeln!(details, "{}: {}", issue.path.display(), issue.message);
                    }
                    ui.set_import_details(details.into());
                }
                self.status(format!(
                    "{} {} · {} {} · {} {}",
                    report.added,
                    t(en, "hinzugefügt", "added"),
                    report.duplicates,
                    t(en, "Duplikate", "duplicates"),
                    report.issues.len(),
                    t(en, "Importfehler", "import issues")
                ));
            }
            Ok(Err(error)) => self.status(error),
            Err(e) => self.status(e.to_string()),
        }
        self.refresh();
        let paths = std::mem::take(&mut self.queued_drops);
        if !paths.is_empty() {
            self.start_import(paths);
        }
    }
    fn select_file(&mut self, id: SharedString, selected: bool) {
        if !self.editable() || self.ui.upgrade().is_none_or(|ui| ui.get_preview_pending()) {
            return;
        }
        if let Ok(id) = id.parse() {
            self.job.select(id, selected);
            self.refresh();
        }
    }
    fn activate_file(&mut self, id: SharedString) {
        if !self.editable() || self.ui.upgrade().is_none_or(|ui| ui.get_preview_pending()) {
            return;
        }
        let id = id.parse::<u64>().ok();
        let file = id.and_then(|id| {
            self.job
                .files()
                .iter()
                .find(|f| f.id() == id && self.job.is_visible(f))
        });
        self.active_file = file.map(|f| f.id());
        if let Some(ui) = self.ui.upgrade() {
            ui.set_override_text(
                file.and_then(|f| f.target_override())
                    .unwrap_or_default()
                    .into(),
            );
        }
        self.refresh_active();
    }
    fn file_command(&mut self, command: i32) {
        if !self.editable() {
            return;
        }
        match command {
            0 => self.job.sort_natural(false),
            1 => self.job.sort_natural(true),
            2 => {
                if let Some(id) = self.active_file.take() {
                    self.job.remove(&HashSet::from([id]));
                }
            }
            3 => {
                self.job.clear();
                self.active_file = None;
            }
            4 => self.job.select_visible(true),
            5 => self.job.select_visible(false),
            6 | 7 => {
                if let Some(id) = self.active_file {
                    if let Some(i) = self.job.files().iter().position(|f| f.id() == id) {
                        self.job.move_file(
                            id,
                            if command == 6 {
                                i.saturating_sub(1)
                            } else {
                                i.saturating_add(1)
                            },
                        );
                    }
                }
            }
            _ => {}
        }
        self.refresh();
    }
    fn sort_files(&mut self, field: i32, descending: bool) {
        if !self.editable() {
            return;
        }
        let field = match field {
            0 => SortBy::Name,
            1 => SortBy::Extension,
            2 => SortBy::Size,
            3 => SortBy::Created,
            4 => SortBy::Modified,
            _ => return,
        };
        self.job.sort(field, descending);
        self.refresh();
    }
    fn filter(&mut self, value: SharedString) {
        if self.editable() {
            self.job.set_filter(Some(value.as_str()));
            self.refresh();
        }
    }
    fn numbering(&mut self, folder: bool) {
        if self.editable() {
            self.job.set_numbering(if folder {
                Numbering::PerFolder
            } else {
                Numbering::Global
            });
            self.refresh();
        }
    }
    fn override_name(&mut self, value: SharedString, apply: bool) {
        if !self.editable() {
            return;
        }
        if let Some(id) = self.active_file {
            self.job.set_override(id, apply.then(|| value.to_string()));
            self.refresh();
        }
    }
    fn save_prefs(&mut self, next: Settings) -> bool {
        let Some(ui) = self.ui.upgrade() else {
            return false;
        };
        if ui.get_busy() {
            return false;
        }
        match settings::save_if_current(&self.prefs, &next) {
            Ok(()) => {
                self.prefs = next;
                ui.set_english(self.prefs.english);
                ui.set_history_limit(self.prefs.history_limit as i32);
                ui.set_settings_message(t(self.prefs.english, "Gespeichert", "Saved").into());
                true
            }
            Err(e) => {
                ui.set_english(self.prefs.english);
                ui.set_history_limit(self.prefs.history_limit as i32);
                ui.set_settings_message(e.to_string().into());
                false
            }
        }
    }
    fn language(&mut self, en: bool) {
        let mut next = self.prefs.clone();
        next.english = en;
        if self.save_prefs(next) {
            // Do not discard an invalid in-progress numeric draft.
            if self.draft_error.is_none() {
                self.load_editor();
            }
            self.refresh();
        }
    }
    fn history_limit(&mut self, limit: i32) {
        let Ok(limit) = usize::try_from(limit) else {
            return;
        };
        if ![20, 50, 100].contains(&limit) {
            return;
        }
        let mut next = self.prefs.clone();
        next.history_limit = limit;
        if self.save_prefs(next) {
            #[cfg(windows)]
            if let Err(e) = renamexar::executor::trim_history(limit) {
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_settings_message(e.to_string().into());
                }
            }
        }
    }
    fn reset_settings(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if ui.get_busy() || !ui.get_settings_open() {
            return;
        }
        match settings::reset() {
            Ok(backup) => {
                self.prefs = Settings::default();
                ui.set_english(self.prefs.english);
                ui.set_history_limit(self.prefs.history_limit as i32);
                ui.set_profile_index(0);
                ui.set_profile_name("".into());
                let message = match backup {
                    Some(path) => {
                        format!("Beschädigte Einstellungen gesichert:\n{}", path.display())
                    }
                    None => "Einstellungen zurückgesetzt".to_owned(),
                };
                ui.set_settings_message(message.into());
                if self.draft_error.is_none() {
                    self.load_editor();
                }
                self.refresh();
            }
            Err(error) => ui.set_settings_message(error.to_string().into()),
        }
    }
    fn profile_command(&mut self, command: i32, index: i32, name: SharedString) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if ui.get_busy() || ui.get_check_open() || ui.get_history_open() {
            return;
        }
        let en = self.english();
        let result = (|| -> Result<(), String> {
            match command {
                0 => {
                    if self.draft_error.is_some() {
                        return Err(t(
                            en,
                            "Ungültige Regel zuerst korrigieren.",
                            "Correct invalid rule first.",
                        )
                        .into());
                    }
                    let i = usize::try_from(index)
                        .map_err(|_| "Invalid profile")?
                        .checked_sub(1)
                        .ok_or("Select a profile")?;
                    let p = Settings::samples(en)
                        .into_iter()
                        .chain(self.prefs.profiles.iter().cloned())
                        .nth(i)
                        .ok_or("Unknown profile")?;
                    self.job.set_rules(p.rules);
                    self.job.set_numbering(if p.per_folder {
                        Numbering::PerFolder
                    } else {
                        Numbering::Global
                    });
                    ui.set_per_folder(p.per_folder);
                    self.active_rule = Some(0);
                    self.load_editor();
                    ui.set_settings_message(t(en, "Profil geladen", "Profile loaded").into());
                    self.status(t(en, "Profil geladen", "Profile loaded"));
                }
                1 => {
                    if self.draft_error.is_some() {
                        return Err(t(en, "Ungültige Regel", "Invalid rule").into());
                    }
                    let p = Profile {
                        name: name.trim().to_owned(),
                        rules: self.job.rules().to_vec(),
                        per_folder: ui.get_per_folder(),
                    };
                    p.validate().map_err(|e| e.to_string())?;
                    if Settings::samples(false)
                        .iter()
                        .chain(Settings::samples(true).iter())
                        .chain(self.prefs.profiles.iter())
                        .any(|x| x.name.to_uppercase() == p.name.to_uppercase())
                    {
                        return Err(t(
                            en,
                            "Profilname bereits vorhanden",
                            "Profile name already exists",
                        )
                        .into());
                    }
                    let mut next = self.prefs.clone();
                    next.profiles.push(p);
                    if self.save_prefs(next) {
                        ui.set_profile_name("".into());
                        ui.set_profile_index(0);
                    }
                }
                2 => {
                    let i = usize::try_from(index)
                        .map_err(|_| "Invalid profile")?
                        .checked_sub(3)
                        .ok_or("Sample profile is read-only")?;
                    let mut next = self.prefs.clone();
                    if i >= next.profiles.len() {
                        return Err("Unknown profile".into());
                    }
                    next.profiles.remove(i);
                    if self.save_prefs(next) {
                        ui.set_profile_index(0);
                    }
                }
                3 => {
                    if !ui.get_settings_open() {
                        return Err("Open profile settings first".into());
                    }
                    #[cfg(windows)]
                    self.pick_native(PickPurpose::ProfileImport);
                    #[cfg(not(windows))]
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("RenameXar JSON", &["json"])
                        .pick_file()
                    {
                        self.import_profile(&path);
                    }
                }
                4 => {
                    if !ui.get_settings_open() {
                        return Err("Open profile settings first".into());
                    }
                    let i = usize::try_from(index)
                        .map_err(|_| "Invalid profile")?
                        .checked_sub(1)
                        .ok_or("Select a profile")?;
                    let p = Settings::samples(en)
                        .into_iter()
                        .chain(self.prefs.profiles.iter().cloned())
                        .nth(i)
                        .ok_or("Unknown profile")?;
                    #[cfg(windows)]
                    self.pick_native(PickPurpose::ProfileExport(p));
                    #[cfg(not(windows))]
                    if let Some(path) = rfd::FileDialog::new()
                        .add_filter("RenameXar JSON", &["json"])
                        .set_file_name("RenameXar-profile.json")
                        .save_file()
                    {
                        self.export_profile(&path, &p);
                    }
                }
                _ => return Err("Unknown profile action".into()),
            }
            Ok(())
        })();
        if let Err(e) = result {
            ui.set_settings_message(e.clone().into());
            self.status(e);
        }
        self.refresh();
    }
    fn import_profile(&mut self, path: &std::path::Path) {
        let en = self.english();
        let result = (|| -> Result<Settings, String> {
            let profile = settings::import_profile(path).map_err(|e| e.to_string())?;
            if Settings::samples(false)
                .iter()
                .chain(Settings::samples(true).iter())
                .chain(self.prefs.profiles.iter())
                .any(|x| x.name.to_uppercase() == profile.name.to_uppercase())
            {
                return Err(t(
                    en,
                    "Profilname bereits vorhanden",
                    "Profile name already exists",
                )
                .into());
            }
            let mut next = self.prefs.clone();
            next.profiles.push(profile);
            Ok(next)
        })();
        match result {
            Ok(next) => {
                if self.save_prefs(next) {
                    self.refresh();
                }
            }
            Err(e) => {
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_settings_message(e.into());
                }
            }
        }
    }
    fn export_profile(&self, path: &std::path::Path, profile: &Profile) {
        let en = self.english();
        let message = match settings::export_profile(path, profile) {
            Ok(()) => t(en, "Profil exportiert", "Profile exported").to_owned(),
            Err(e) => e.to_string(),
        };
        if let Some(ui) = self.ui.upgrade() {
            ui.set_settings_message(message.into());
        }
    }
    fn ui_ready(&mut self) {
        updater_core::acknowledge_start();
        if self.update_started {
            return;
        }
        self.update_started = true;
        if self.prefs.check_updates {
            self.check_updates();
        }
    }
    fn render_updates(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let en = self.english();
        let (phase, msg) = match &self.update {
            UpdateState::Idle => (0, t(en, "Noch nicht geprüft", "Not checked").into()),
            UpdateState::Checking => (1, t(en, "Suche läuft …", "Checking …").into()),
            UpdateState::Current => (
                2,
                t(
                    en,
                    "Keine neuere stabile Version",
                    "No newer stable version",
                )
                .into(),
            ),
            UpdateState::Available(offer) => (
                3,
                format!("{} {}", t(en, "Verfügbar:", "Available:"), offer.tag),
            ),
            UpdateState::Downloading => (
                4,
                t(en, "Download und Prüfung …", "Downloading and verifying …").into(),
            ),
            UpdateState::Ready(package) => (
                5,
                format!("{} {}", t(en, "Geprüft:", "Verified:"), package.offer.tag),
            ),
            UpdateState::Error(e) => (6, e.clone()),
        };
        ui.set_update_phase(phase);
        ui.set_update_message(msg.into());
        ui.set_update_auto(self.prefs.check_updates);
        ui.set_update_allowed(
            cfg!(windows)
                && !self.recovery_blocked
                && self.job.files().is_empty()
                && self.job.rules().is_empty()
                && self.draft_error.is_none(),
        );
    }
    fn automatic_update(&mut self, value: bool) {
        let mut next = self.prefs.clone();
        next.check_updates = value;
        self.save_prefs(next);
        self.render_updates();
    }
    fn run_update(
        &mut self,
        phase: UpdateState,
        task: impl FnOnce() -> UpdateState + Send + 'static,
    ) {
        if self.update_rx.is_some() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let weak = self.ui.clone();
        let spawn = std::thread::Builder::new()
            .name("renamexar-update".into())
            .spawn(move || {
                let state = std::panic::catch_unwind(std::panic::AssertUnwindSafe(task))
                    .unwrap_or_else(|_| UpdateState::Error("Update worker stopped".into()));
                let _ = tx.send(state);
                let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_update_finished());
            });
        match spawn {
            Ok(_) => {
                self.update_rx = Some(rx);
                self.update = phase;
            }
            Err(e) => self.update = UpdateState::Error(e.to_string()),
        }
        self.render_updates();
    }
    fn check_updates(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if ui.get_busy() || self.update_rx.is_some() || matches!(self.update, UpdateState::Ready(_))
        {
            return;
        }
        self.run_update(UpdateState::Checking, || match updater_core::check() {
            Ok(Some(offer)) => UpdateState::Available(offer),
            Ok(None) => UpdateState::Current,
            Err(e) => UpdateState::Error(e.to_string()),
        });
    }
    fn download_update(&mut self) {
        if self.ui.upgrade().is_none_or(|ui| ui.get_busy()) {
            return;
        }
        let UpdateState::Available(offer) = &self.update else {
            return;
        };
        let offer = offer.clone();
        self.run_update(
            UpdateState::Downloading,
            move || match updater_core::download(offer) {
                Ok(package) => UpdateState::Ready(package),
                Err(e) => UpdateState::Error(e.to_string()),
            },
        );
    }
    fn finish_update(&mut self) {
        let Some(rx) = self.update_rx.take() else {
            return;
        };
        self.update = rx
            .try_recv()
            .unwrap_or_else(|e| UpdateState::Error(e.to_string()));
        self.render_updates();
    }
    fn discard_update(&mut self) {
        if self.update_rx.is_none() {
            self.update = UpdateState::Idle;
            self.render_updates();
        }
    }
    fn install_update(&mut self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        if !cfg!(windows)
            || ui.get_busy()
            || !ui.get_settings_open()
            || !self.job.files().is_empty()
            || !self.job.rules().is_empty()
            || self.draft_error.is_some()
            || self.update_rx.is_some()
        {
            return;
        }
        self.scan_recovery();
        if self.recovery_blocked {
            self.render_updates();
            return;
        }
        let UpdateState::Ready(package) = &self.update else {
            return;
        };
        let result = settings::save_if_current(&self.prefs, &self.prefs)
            .map_err(|e| e.to_string())
            .and_then(|_| updater_core::stage(package, self.english()).map_err(|e| e.to_string()));
        match result {
            Ok(()) => {
                let _ = slint::quit_event_loop();
            }
            Err(e) => {
                self.update = UpdateState::Error(e);
                self.render_updates();
            }
        }
    }
    fn scan_recovery(&mut self) {
        #[cfg(windows)]
        {
            self.recovery_blocked = match renamexar::executor::recovery_pending() {
                Ok(names) => !names.is_empty(),
                Err(e) => {
                    self.status(e.to_string());
                    true
                }
            };
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_recovery_blocked(self.recovery_blocked);
        }
    }
    fn read_history(en: bool) -> HistorySnapshot {
        let mut rows: Vec<String> = Vec::new();
        let mut details = Vec::new();
        let mut choices = Vec::new();
        let mut errors = Vec::new();
        // Fail closed until the recovery directory is successfully scanned.
        let mut recovery_blocked = cfg!(windows);
        #[cfg(windows)]
        {
            match renamexar::executor::recovery_pending() {
                Ok(names) => {
                    recovery_blocked = !names.is_empty();
                    let single = names.len() == 1;
                    for name in names {
                        rows.push(format!(
                            "{} · {}",
                            t(en, "Wiederherstellung", "Recovery"),
                            name
                        ));
                        let detail = renamexar::executor::recovery_detail(&name);
                        let actionable = match &detail {
                            Ok(terminal) => *terminal || single,
                            Err(_) => false,
                        };
                        let explanation = match detail {
                            Ok(true) => t(
                                en,
                                "Abgeschlossenes Journal kann archiviert werden.",
                                "Completed journal can be archived.",
                            )
                            .to_owned(),
                            Ok(false) if single => {
                                t(en, "Wiederherstellung prüfen.", "Review recovery.").to_owned()
                            }
                            Ok(false) => t(
                                en,
                                "Weitere offene Journale verhindern die Wiederherstellung.",
                                "Other unresolved journals prevent recovery.",
                            )
                            .to_owned(),
                            Err(error) => error.to_string(),
                        };
                        details.push(format!("{name}\n{explanation}"));
                        choices.push(HistoryChoice {
                            name,
                            from_history: false,
                            actionable,
                        });
                    }
                }
                Err(e) => errors.push(e.to_string()),
            }
            match renamexar::executor::history_with_issues() {
                Ok((entries, issues)) => {
                    for entry in entries {
                        let state = if !entry.verified {
                            t(en, "Altjournal (ungeprüft)", "Legacy journal (unverified)")
                        } else if entry.operations == 0 {
                            t(en, "Keine Änderungen", "No changes")
                        } else if entry.restored {
                            t(en, "Wiederhergestellt", "Restored")
                        } else {
                            t(en, "Abgeschlossen", "Completed")
                        };
                        let timestamp = entry.created_ns / 1_000_000_000;
                        let date = u64::try_from(timestamp)
                            .ok()
                            .and_then(|secs| {
                                std::time::UNIX_EPOCH
                                    .checked_add(std::time::Duration::from_secs(secs))
                            })
                            .map(renamexar::files::date_utc)
                            .unwrap_or_default();
                        rows.push(format!(
                            "{date} · {} {} · {state}",
                            entry.files,
                            t(en, "Dateien", "files")
                        ));
                        details.push(format!(
                            "{}\n{} / {} {} · {state}",
                            entry.name,
                            entry.operations,
                            entry.planned_operations,
                            t(
                                en,
                                "ausgeführte/geplante Operationen",
                                "executed/planned operations"
                            )
                        ));
                        choices.push(HistoryChoice {
                            name: entry.name,
                            from_history: true,
                            actionable: entry.verified && !entry.restored && !recovery_blocked,
                        });
                    }
                    for issue in issues {
                        rows.push(format!(
                            "{} · {}",
                            t(en, "Gesperrt", "Blocked"),
                            issue.path.display()
                        ));
                        details.push(format!("{}\n{}", issue.path.display(), issue.reason));
                        choices.push(HistoryChoice {
                            name: String::new(),
                            from_history: true,
                            actionable: false,
                        });
                    }
                }
                Err(e) => errors.push(e.to_string()),
            }
        }
        HistorySnapshot {
            rows,
            details,
            choices,
            errors,
            recovery_blocked,
        }
    }

    fn open_history(&mut self) {
        if !self.editable() || self.history_worker.is_some() {
            return;
        }
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let en = self.english();
        match spawn_worker(
            "renamexar-history",
            self.ui.clone(),
            |ui| ui.invoke_history_finished(),
            move || Ok(Self::read_history(en)),
        ) {
            Ok(rx) => {
                self.history_worker = Some(rx);
                ui.set_busy(true);
                self.history_details.clear();
                self.history_choices.clear();
                ui.set_history_index(-1);
                ui.set_history_action(false);
                ui.set_history_rows(model(Vec::<SharedString>::new()));
                ui.set_history_detail(t(en, "Verlauf wird geladen…", "Loading history…").into());
                ui.set_history_open(true);
            }
            Err(error) => self.status(error),
        }
    }

    fn history_finished(&mut self) {
        let Some(rx) = self.history_worker.take() else {
            return;
        };
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        ui.set_busy(false);
        let en = self.english();
        match rx.try_recv() {
            Ok(Ok(snapshot)) => {
                self.recovery_blocked = snapshot.recovery_blocked;
                self.history_details = snapshot.details;
                self.history_choices = snapshot.choices;
                ui.set_history_rows(model(
                    snapshot.rows.into_iter().map(SharedString::from).collect(),
                ));
                ui.set_history_detail(if snapshot.errors.is_empty() {
                    t(en, "Auftrag auswählen", "Select a job").into()
                } else {
                    snapshot.errors.join("\n").into()
                });
            }
            result => {
                self.recovery_blocked = true;
                let error = match result {
                    Ok(Err(error)) => error,
                    Err(error) => error.to_string(),
                    Ok(Ok(_)) => unreachable!(),
                };
                ui.set_history_detail(error.into());
            }
        }
        ui.set_recovery_blocked(self.recovery_blocked);
        if self.recovery_blocked {
            ui.set_has_check(false);
        }
        self.render_updates();
    }

    fn select_history(&mut self, index: i32) {
        if let Some(detail) = usize::try_from(index)
            .ok()
            .and_then(|i| self.history_details.get(i))
        {
            if let Some(ui) = self.ui.upgrade() {
                ui.set_history_detail(detail.as_str().into());
                ui.set_history_index(index);
                ui.set_history_action(
                    self.history_choices
                        .get(index as usize)
                        .is_some_and(|x| x.actionable),
                );
            }
        }
    }

    fn add_rule(&mut self, k: i32) {
        if !self.editable() || self.draft_error.is_some() {
            return;
        }
        let Some(rule) = default_rule(k) else {
            return;
        };
        let mut rules = self.job.rules().to_vec();
        rules.push(Entry {
            enabled: true,
            rule,
        });
        self.active_rule = Some(rules.len() - 1);
        self.job.set_rules(rules);
        self.load_editor();
        self.refresh();
    }
    fn select_rule(&mut self, index: i32) {
        if !self.editable() || self.draft_error.is_some() {
            return;
        }
        if let Ok(i) = usize::try_from(index) {
            if i < self.job.rules().len() {
                self.active_rule = Some(i);
                self.load_editor();
                if let Some(ui) = self.ui.upgrade() {
                    ui.set_active_rule(i as i32);
                }
            }
        }
    }
    fn load_editor(&self) {
        let Some(ui) = self.ui.upgrade() else {
            return;
        };
        let en = ui.get_english();
        let (labels, values) = self
            .active_rule
            .and_then(|i| self.job.rules().get(i))
            .map(|r| editor(&r.rule, en))
            .unwrap_or_default();
        let selected = self.active_rule.and_then(|i| self.job.rules().get(i));
        ui.set_rule_kind(selected.map_or(-1, |r| kind(&r.rule)));
        let hint = if let Some(i) = self.active_rule {
            let later_template = self
                .job
                .rules()
                .iter()
                .skip(i + 1)
                .any(|r| r.enabled && matches!(r.rule, Rule::Template(_)));
            if later_template {
                t(
                    en,
                    "Eine spätere Namensvorlage ersetzt den bisherigen Namen.",
                    "A later template replaces the preceding name.",
                )
            } else if selected.is_some_and(|r| matches!(r.rule, Rule::Template(_))) {
                t(
                    en,
                    "Vorlage ersetzt den Namen. Präfix/Suffix danach anwenden.",
                    "Template replaces the name. Apply prefix/suffix afterwards.",
                )
            } else {
                ""
            }
        } else {
            ""
        };
        ui.set_rule_hint(hint.into());
        ui.set_label_a(labels[0].into());
        ui.set_label_b(labels[1].into());
        ui.set_label_c(labels[2].into());
        ui.set_rule_a(values[0].as_str().into());
        ui.set_rule_b(values[1].as_str().into());
        ui.set_rule_c(values[2].as_str().into());
    }
    fn rule_command(&mut self, command: i32) {
        if !self.editable() {
            return;
        }
        let Some(i) = self.active_rule else {
            return;
        };
        let mut rules = self.job.rules().to_vec();
        if i >= rules.len() {
            return;
        }
        if self.draft_error.is_some() && command != 3 {
            return;
        }
        match command {
            0 => rules[i].enabled = !rules[i].enabled,
            1 if i > 0 => {
                rules.swap(i, i - 1);
                self.active_rule = Some(i - 1);
            }
            2 if i + 1 < rules.len() => {
                rules.swap(i, i + 1);
                self.active_rule = Some(i + 1);
            }
            3 => {
                rules.remove(i);
                self.active_rule = if rules.is_empty() {
                    None
                } else {
                    Some(i.min(rules.len() - 1))
                };
                self.draft_error = None;
            }
            _ => {}
        }
        self.job.set_rules(rules);
        self.load_editor();
        self.refresh();
    }
    fn edit_rule(&mut self, a: SharedString, b: SharedString, c: SharedString) {
        if !self.editable() {
            return;
        }
        let Some(i) = self.active_rule else {
            return;
        };
        let mut rules = self.job.rules().to_vec();
        let Some(entry) = rules.get_mut(i) else {
            return;
        };
        match parse_rule(kind(&entry.rule), a.as_str(), b.as_str(), c.as_str()) {
            Ok(rule) => {
                entry.rule = rule;
                self.job.set_rules(rules);
                self.draft_error = None;
            }
            Err(e) => self.draft_error = Some(e),
        }
        self.refresh();
    }
    fn check_job(&mut self) {
        if !self.editable() || self.draft_error.is_some() {
            return;
        }
        self.scan_recovery();
        if self.recovery_blocked {
            self.refresh();
            return;
        }
        if self.rendered_revision != Some(self.preview_revision)
            || self.ui.upgrade().is_none_or(|ui| !ui.get_has_check())
        {
            return;
        }
        #[cfg(windows)]
        {
            use renamexar::executor::{prepare, RequestedChange};
            let snapshot = self.job.preview_snapshot();
            let Some(ui) = self.ui.upgrade() else {
                return;
            };
            match spawn_worker(
                "renamexar-check",
                self.ui.clone(),
                |ui| ui.invoke_check_finished(),
                move || {
                    let preview = snapshot.preview();
                    if !preview.can_check() {
                        return Err("Preview is not valid".into());
                    }
                    let ids: HashSet<u64> = preview
                        .rows
                        .iter()
                        .filter(|r| r.changed)
                        .map(|r| r.id)
                        .collect();
                    let requests: Result<Vec<_>, String> = snapshot
                        .files()
                        .iter()
                        .zip(preview.rows)
                        .filter(|(_, row)| row.selected)
                        .map(|(file, row)| {
                            if file.id() != row.id {
                                return Err("Preview row identity changed".into());
                            }
                            Ok(RequestedChange {
                                captured: file
                                    .captured()
                                    .ok_or("Missing captured file identity")?
                                    .clone(),
                                target: row.target?,
                            })
                        })
                        .collect();
                    prepare(requests?)
                        .map(|p| Checked::Rename(p, ids))
                        .map_err(|e| e.to_string())
                },
            ) {
                Ok(rx) => {
                    self.checking = Some(rx);
                    ui.set_busy(true);
                }
                Err(error) => self.status(error),
            }
        }
        #[cfg(not(windows))]
        self.status(t(
            self.english(),
            "Native Prüfung erfordert Windows.",
            "Native preflight requires Windows.",
        ));
    }
    fn review_history(&mut self, index: i32) {
        #[cfg(windows)]
        {
            let Some(ui) = self.ui.upgrade() else {
                return;
            };
            if !ui.get_history_open() || ui.get_busy() || ui.get_check_open() {
                return;
            }
            let Some(choice) = usize::try_from(index)
                .ok()
                .and_then(|i| self.history_choices.get(i))
                .cloned()
            else {
                return;
            };
            if !choice.actionable {
                return;
            }
            match spawn_worker(
                "renamexar-review",
                self.ui.clone(),
                |ui| ui.invoke_check_finished(),
                move || {
                    use renamexar::executor::{recovery_is_terminal, review_restore};
                    (|| -> std::io::Result<Checked> {
                        if !choice.from_history && recovery_is_terminal(&choice.name)? {
                            return Ok(Checked::Archive(choice.name));
                        }
                        review_restore(&choice.name, choice.from_history).map(Checked::Restore)
                    })()
                    .map_err(|e| e.to_string())
                },
            ) {
                Ok(rx) => {
                    self.checking = Some(rx);
                    ui.set_busy(true);
                }
                Err(error) => ui.set_history_detail(error.into()),
            }
        }
        #[cfg(not(windows))]
        let _ = index;
    }
    fn check_finished(&mut self) {
        #[cfg(windows)]
        {
            let Some(rx) = self.checking.take() else {
                return;
            };
            let Some(ui) = self.ui.upgrade() else {
                return;
            };
            ui.set_busy(false);
            self.checked = None;
            ui.set_confirm_label("".into());
            ui.set_review_rows(model(Vec::<ReviewRow>::new()));
            ui.set_review_detail("".into());
            let en = self.english();
            let msg = match rx.try_recv() {
                Ok(Ok(checked)) => {
                    match checked.review_rows() {
                        Ok(rows) => ui.set_review_rows(model(rows)),
                        Err(error) => {
                            ui.set_check_message(error.into());
                            ui.set_check_open(true);
                            return;
                        }
                    }
                    let (files, steps) = checked.counts();
                    let (label,message)=match &checked {
                        Checked::Rename(..)=>(format!("{} {}",files,t(en,"Dateien umbenennen","files — Rename")),
                            format!("{} {} · {} {}.\n{}",files,t(en,"Dateien","files"),steps,t(en,"Operationen","operations"),t(en,"Die angezeigten Zielnamen werden angewendet. Bestehende Dateien werden nicht überschrieben.","Apply the reviewed names. Existing files will not be overwritten."))),
                        Checked::Restore(_)=>(format!("{} {}",files,t(en,"Dateien wiederherstellen","files — Restore")),
                            format!("{} {} · {} {}.\n{}",files,t(en,"Dateien","files"),steps,t(en,"Operationen","operations"),t(en,"Rückwärtsausführung: ursprüngliche Namen wiederherstellen. Kein Überschreiben.","Reverse the recorded operations to restore original names. No overwriting."))),
                        Checked::Archive(_)=>(t(en,"Journal archivieren","Archive journal").to_owned(),t(en,"Der Auftrag ist bereits beendet. Nur das abgeschlossene Journal wird in den Verlauf verschoben.","The job is already terminal. Only its completed journal will be archived.").to_owned()),
                    };
                    ui.set_confirm_label(label.into());
                    self.checked = Some(checked);
                    message
                }
                Ok(Err(e)) => format!("{}: {e}", t(en, "Auftrag gesperrt", "Job blocked")),
                Err(e) => e.to_string(),
            };
            ui.set_check_message(msg.into());
            ui.set_check_open(true);
        }
    }
    fn dismiss_check(&mut self) {
        #[cfg(windows)]
        {
            self.checked = None;
        }
        if let Some(ui) = self.ui.upgrade() {
            ui.set_check_open(false);
            ui.set_confirm_label("".into());
        }
    }
    fn confirm_checked(&mut self) {
        #[cfg(windows)]
        {
            use renamexar::executor::{self, Outcome};
            use std::sync::{atomic::AtomicBool, Arc};
            let Some(ui) = self.ui.upgrade() else {
                return;
            };
            if !ui.get_check_open() || ui.get_busy() || self.running.is_some() {
                return;
            }
            let Some(checked) = self.checked.take() else {
                return;
            };
            let flag = Arc::new(AtomicBool::new(false));
            let cancel = flag.clone();
            let weak = self.ui.clone();
            let limit = self.prefs.history_limit;
            ui.set_check_open(false);
            ui.set_history_open(false);
            ui.set_busy(true);
            ui.set_executing(true);
            ui.set_cancel_requested(false);
            ui.set_progress_text("0".into());
            ui.set_progress_value(0.0);
            let worker = spawn_worker(
                "renamexar-execute",
                self.ui.clone(),
                |ui| ui.invoke_execution_finished(),
                move || {
                    let mut last = std::time::Instant::now();
                    let mut progress = |done: usize, total: usize| {
                        if done != total && last.elapsed() < std::time::Duration::from_millis(100) {
                            return;
                        }
                        last = std::time::Instant::now();
                        let text = format!("{done} / {total}");
                        let fraction = if total == 0 {
                            1.0
                        } else {
                            done as f32 / total as f32
                        };
                        let _ = weak.upgrade_in_event_loop(move |ui| {
                            ui.set_progress_text(text.into());
                            ui.set_progress_value(fraction);
                        });
                    };
                    let (result, renamed, archival) = match checked {
                        Checked::Rename(plan, ids) => {
                            (executor::execute(plan, &cancel, &mut progress), ids, false)
                        }
                        Checked::Restore(review) => (
                            executor::restore(review, &cancel, &mut progress),
                            HashSet::new(),
                            false,
                        ),
                        Checked::Archive(name) => (
                            executor::archive_terminal(&name).map(|journal| Outcome::Completed {
                                journal,
                                operations: 0,
                            }),
                            HashSet::new(),
                            true,
                        ),
                    };
                    let retention_warning = if matches!(&result, Ok(Outcome::Completed { .. })) {
                        executor::trim_history(limit).err().map(|e| e.to_string())
                    } else {
                        None
                    };
                    Ok(Finished {
                        result: result.map_err(|e| e.to_string()),
                        renamed,
                        archival,
                        retention_warning,
                    })
                },
            );
            match worker {
                Ok(rx) => self.running = Some((flag, rx)),
                Err(error) => {
                    ui.set_busy(false);
                    ui.set_executing(false);
                    self.scan_recovery();
                    self.refresh();
                    ui.set_result_message(error.into());
                    ui.set_result_open(true);
                }
            }
        }
    }
    fn cancel_execution(&mut self) {
        #[cfg(windows)]
        if let Some((flag, _)) = &self.running {
            flag.store(true, std::sync::atomic::Ordering::Release);
            if let Some(ui) = self.ui.upgrade() {
                ui.set_cancel_requested(true);
            }
        }
    }
    fn execution_finished(&mut self) {
        #[cfg(windows)]
        {
            use renamexar::executor::Outcome;
            let Some((_, rx)) = self.running.take() else {
                return;
            };
            let Some(ui) = self.ui.upgrade() else {
                return;
            };
            ui.set_executing(false);
            ui.set_busy(false);
            ui.set_cancel_requested(false);
            let en = self.english();
            let message = match rx.try_recv() {
                Ok(Ok(done)) => {
                    let mut msg = match done.result {
                        Ok(Outcome::Completed { operations, .. }) => {
                            // Changed rows are no longer the imported originals.
                            // Remove those rows only, preserving all other work.
                            self.job.remove(&done.renamed);
                            if done.archival {
                                t(en, "Journal archiviert.", "Journal archived.").to_owned()
                            } else {
                                format!(
                                    "{} · {} {}",
                                    t(en, "Auftrag abgeschlossen", "Job completed"),
                                    operations,
                                    t(en, "Operationen", "operations")
                                )
                            }
                        }
                        Ok(Outcome::CompletedUnarchived {
                            operations, reason, ..
                        }) => {
                            self.job.remove(&done.renamed);
                            format!("{} · {operations}\n{}",t(en,"Dateioperationen abgeschlossen. Journal noch nicht archiviert.","File operations completed. Journal not archived."),reason)
                        }
                        Ok(Outcome::Cancelled { applied, .. }) => format!(
                            "{} · {applied}\n{}",
                            t(
                                en,
                                "Abgebrochen nach Operationen",
                                "Cancelled after operations"
                            ),
                            t(
                                en,
                                "Wiederherstellung im Verlauf prüfen.",
                                "Review recovery in History."
                            )
                        ),
                        Ok(Outcome::Stopped {
                            applied, reason, ..
                        }) => format!(
                            "{} · {applied}\n{reason}\n{}",
                            t(
                                en,
                                "Angehalten nach protokollierten Operationen",
                                "Stopped after recorded operations"
                            ),
                            t(
                                en,
                                "Wiederherstellung im Verlauf prüfen.",
                                "Review recovery in History."
                            )
                        ),
                        Err(error) => format!(
                            "{}: {error}\n{}",
                            t(
                                en,
                                "Auftrag nicht bestätigt abgeschlossen",
                                "Job completion not confirmed"
                            ),
                            t(
                                en,
                                "Verlauf und Wiederherstellung prüfen.",
                                "Check History and recovery."
                            )
                        ),
                    };
                    if let Some(warning) = done.retention_warning {
                        msg.push('\n');
                        msg.push_str(&warning);
                    }
                    msg
                }
                Ok(Err(error)) => format!(
                    "{}: {error}",
                    t(
                        en,
                        "Ergebnis unbekannt – Wiederherstellung prüfen",
                        "Result unknown – review recovery"
                    )
                ),
                Err(error) => format!("{}: {error}", t(en, "Ergebnis unbekannt", "Result unknown")),
            };
            self.scan_recovery();
            self.refresh();
            ui.set_result_message(message.into());
            ui.set_result_open(true);
        }
    }
    fn close_result(&mut self, history: bool) {
        if let Some(ui) = self.ui.upgrade() {
            ui.set_result_open(false);
        }
        if history {
            self.open_history();
        }
    }
}

fn kind(rule: &Rule) -> i32 {
    match rule {
        Rule::Replace { .. } => 0,
        Rule::Regex { .. } => 1,
        Rule::Prefix(_) => 2,
        Rule::Suffix(_) => 3,
        Rule::Insert { .. } => 4,
        Rule::Remove { .. } => 5,
        Rule::RemoveText(_) => 6,
        Rule::Lower => 7,
        Rule::Upper => 8,
        Rule::Clean => 9,
        Rule::Template(_) => 10,
        Rule::Number { .. } => 11,
        Rule::Extension(_) => 12,
    }
}
fn rule_label(k: i32, en: bool) -> &'static str {
    match k {
        0 => t(en, "Ersetzen", "Replace"),
        1 => "Regex",
        2 => t(en, "Präfix", "Prefix"),
        3 => t(en, "Suffix", "Suffix"),
        4 => t(en, "Einfügen", "Insert"),
        5 => t(en, "Position löschen", "Remove position"),
        6 => t(en, "Text löschen", "Remove text"),
        7 => t(en, "Kleinbuchstaben", "Lowercase"),
        8 => t(en, "Großbuchstaben", "Uppercase"),
        9 => t(en, "Bereinigen", "Clean"),
        10 => t(en, "Namensvorlage", "Template"),
        11 => t(en, "Nummerieren", "Number"),
        12 => t(en, "Dateiendung", "Extension"),
        _ => "",
    }
}
fn default_rule(k: i32) -> Option<Rule> {
    Some(match k {
        0 => Rule::Replace {
            from: "".into(),
            to: "".into(),
        },
        1 => Rule::Regex {
            pattern: "".into(),
            replacement: "".into(),
        },
        2 => Rule::Prefix("".into()),
        3 => Rule::Suffix("".into()),
        4 => Rule::Insert {
            at: 0,
            text: "".into(),
        },
        5 => Rule::Remove { at: 0, count: 1 },
        6 => Rule::RemoveText("".into()),
        7 => Rule::Lower,
        8 => Rule::Upper,
        9 => Rule::Clean,
        10 => Rule::Template("<Name>".into()),
        11 => Rule::Number {
            start: 1,
            step: 1,
            digits: 3,
        },
        12 => Rule::Extension("".into()),
        _ => return None,
    })
}
fn editor(rule: &Rule, en: bool) -> ([&'static str; 3], [String; 3]) {
    let empty = String::new;
    let text = t(en, "Text", "Text");
    let position = t(en, "Position (0+)", "Position (0+)");
    match rule {
        Rule::Replace { from, to } => (
            [t(en, "Suchen", "Find"), t(en, "Ersetzen", "Replace"), ""],
            [from.clone(), to.clone(), empty()],
        ),
        Rule::Regex {
            pattern,
            replacement,
        } => (
            ["Regex", t(en, "Ersetzen", "Replace"), ""],
            [pattern.clone(), replacement.clone(), empty()],
        ),
        Rule::Prefix(s) => (
            [t(en, "Präfix (Anfang)", "Prefix (beginning)"), "", ""],
            [s.clone(), empty(), empty()],
        ),
        Rule::Suffix(s) => (
            [t(en, "Suffix (Ende)", "Suffix (end)"), "", ""],
            [s.clone(), empty(), empty()],
        ),
        Rule::RemoveText(s) => ([text, "", ""], [s.clone(), empty(), empty()]),
        Rule::Insert { at, text: s } => {
            ([position, text, ""], [at.to_string(), s.clone(), empty()])
        }
        Rule::Remove { at, count } => (
            [position, t(en, "Anzahl", "Count"), ""],
            [at.to_string(), count.to_string(), empty()],
        ),
        Rule::Template(s) => (
            [t(en, "Vorlage", "Template"), "", ""],
            [s.clone(), empty(), empty()],
        ),
        Rule::Number {
            start,
            step,
            digits,
        } => (
            [
                "Start",
                t(en, "Schritt", "Step"),
                t(en, "Stellen", "Digits"),
            ],
            [start.to_string(), step.to_string(), digits.to_string()],
        ),
        Rule::Extension(s) => (
            [t(en, "Endung", "Extension"), "", ""],
            [s.clone(), empty(), empty()],
        ),
        _ => (["", "", ""], [empty(), empty(), empty()]),
    }
}
fn parse_rule(k: i32, a: &str, b: &str, c: &str) -> Result<Rule, String> {
    let number_error = || "Ungültige Zahl / Invalid number".to_owned();
    Ok(match k {
        0 => Rule::Replace {
            from: a.into(),
            to: b.into(),
        },
        1 => Rule::Regex {
            pattern: a.into(),
            replacement: b.into(),
        },
        2 => Rule::Prefix(a.into()),
        3 => Rule::Suffix(a.into()),
        4 => Rule::Insert {
            at: a.parse().map_err(|_| number_error())?,
            text: b.into(),
        },
        5 => Rule::Remove {
            at: a.parse().map_err(|_| number_error())?,
            count: b.parse().map_err(|_| number_error())?,
        },
        6 => Rule::RemoveText(a.into()),
        7 => Rule::Lower,
        8 => Rule::Upper,
        9 => Rule::Clean,
        10 => Rule::Template(a.into()),
        11 => Rule::Number {
            start: a.parse().map_err(|_| number_error())?,
            step: b.parse().map_err(|_| number_error())?,
            digits: c.parse().map_err(|_| number_error())?,
        },
        12 => Rule::Extension(a.into()),
        _ => return Err("Unknown rule".into()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rule_editor_round_trip() {
        for k in 0..13 {
            let rule = default_rule(k).unwrap();
            let (_, v) = editor(&rule, false);
            let parsed = parse_rule(k, &v[0], &v[1], &v[2]).unwrap();
            assert_eq!(
                serde_json::to_string(&rule).unwrap(),
                serde_json::to_string(&parsed).unwrap()
            );
        }
        assert!(parse_rule(11, "x", "1", "3").is_err());
    }
}
