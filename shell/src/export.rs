//! Export and import: one screen with what, format and destination, one
//! action, then progress and the result in the same frame.
//!
//! The shell never mounts or copies anything itself (rule 2 and the USB rules
//! live in the daemon). This screen only collects the three answers, remembers
//! them, and shows the path the daemon returns.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use serde::{Deserialize, Serialize};

use crate::daemon::{Client, Drive};
use crate::editor::EditorPage;
use crate::i18n::{self, tr, trf, trn};
use crate::nav::Navigator;
use crate::store::{display_path, write_later, Store};
use crate::ui;

const EXPORT_HINTS: [(&str, &str); 4] = [
    ("Enter", "hint.export"),
    ("← →", "hint.change"),
    ("↑ ↓", "hint.move"),
    ("Esc", "hint.back"),
];
const EXPORT_NO_DRIVE_HINTS: [(&str, &str); 3] = [
    ("← →", "hint.change"),
    ("↑ ↓", "hint.move"),
    ("Esc", "hint.back"),
];
const IMPORT_HINTS: [(&str, &str); 2] = [("Enter", "hint.import"), ("Esc", "hint.back")];
const IMPORT_NO_DRIVE_HINTS: [(&str, &str); 1] = [("Esc", "hint.back")];
const RUNNING_HINTS: [(&str, &str); 1] = [("Esc", "hint.back")];
const DONE_EXPORT_HINTS: [(&str, &str); 3] = [
    ("Enter", "hint.done"),
    ("E", "hint.export_else"),
    ("Esc", "hint.back"),
];
const DONE_IMPORT_HINTS: [(&str, &str); 3] = [
    ("Enter", "hint.done"),
    ("I", "hint.import_else"),
    ("Esc", "hint.back"),
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    #[default]
    Markdown,
    Text,
    Docx,
    Odt,
    Pdf,
    Html,
    Epub,
}

impl ExportFormat {
    pub const ALL: [Self; 7] = [
        Self::Markdown,
        Self::Text,
        Self::Docx,
        Self::Odt,
        Self::Pdf,
        Self::Html,
        Self::Epub,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Markdown => "Markdown",
            Self::Text => tr("export.plain_text"),
            Self::Docx => "Word .docx",
            Self::Odt => "OpenDocument .odt",
            Self::Pdf => "PDF",
            Self::Html => "HTML",
            Self::Epub => "EPUB",
        }
    }

    /// The extension of the file the writer finds on the drive.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Markdown => "md",
            Self::Text => "txt",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Pdf => "pdf",
            Self::Html => "html",
            Self::Epub => "epub",
        }
    }

    /// The value `Export(selection, format, drive_id)` receives.
    pub fn wire(self) -> &'static str {
        match self {
            Self::Markdown => "markdown",
            Self::Text => "text",
            Self::Docx => "docx",
            Self::Odt => "odt",
            Self::Pdf => "pdf",
            Self::Html => "html",
            Self::Epub => "epub",
        }
    }
}

/// The answer to "What": one file, one folder, or everything.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportTarget {
    #[default]
    Current,
    Folder,
    Everything,
}

impl ExportTarget {
    pub const ALL: [Self; 3] = [Self::Current, Self::Folder, Self::Everything];
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExportMode {
    #[default]
    Export,
    Import,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ExportStep {
    #[default]
    Configure,
    Running,
    Done,
}

/// One of the screen's compact rows. The Folder row appears only when What is
/// "A folder…", so the other choices stay three rows tall.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportRow {
    What,
    Folder,
    Format,
    To,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportOutcome {
    Exported {
        path: String,
        drive: String,
        file: Option<String>,
    },
    Imported {
        paths: Vec<String>,
        drive: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    pub selection: Vec<String>,
    pub format: String,
    pub drive_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportEffect {
    Export {
        request: ExportRequest,
        drive: String,
        file: Option<String>,
    },
    Import {
        drive_id: String,
        drive: String,
    },
}

/// The choices Carrel remembers between exports, in `.carrel/export.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportPrefs {
    pub what: ExportTarget,
    pub folder: String,
    pub format: ExportFormat,
    pub drive_id: String,
}

impl Default for ExportPrefs {
    fn default() -> Self {
        Self {
            what: ExportTarget::Current,
            folder: String::new(),
            format: ExportFormat::Markdown,
            drive_id: String::new(),
        }
    }
}

impl ExportPrefs {
    pub fn load(root: &Path) -> Self {
        crate::store::read_latest(&prefs_path(root))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, root: &Path) {
        let Ok(json) = serde_json::to_vec_pretty(self) else {
            return;
        };
        write_later(&prefs_path(root), json);
    }
}

fn prefs_path(root: &Path) -> PathBuf {
    root.join(".carrel").join("export.json")
}

/// The pure Export screen state.
#[derive(Debug, Default)]
pub struct ExportState {
    pub mode: ExportMode,
    pub step: ExportStep,
    pub row: usize,
    pub target: ExportTarget,
    pub format: ExportFormat,
    pub folder: String,
    pub folders: Vec<String>,
    pub drives: Vec<Drive>,
    pub drive_id: String,
    pub current_file: Option<String>,
    pub running_drive: String,
    pub outcome: Option<ExportOutcome>,
    pub error: Option<String>,
}

impl ExportState {
    /// Show the screen with the choices Carrel remembers.
    pub fn open(
        &mut self,
        prefs: &ExportPrefs,
        current_file: Option<String>,
        folders: Vec<String>,
    ) {
        self.mode = ExportMode::Export;
        self.step = ExportStep::Configure;
        self.row = 0;
        self.target = prefs.what;
        self.folder = prefs.folder.clone();
        self.folders = folders;
        self.format = prefs.format;
        self.drive_id = prefs.drive_id.clone();
        self.current_file = current_file;
        self.running_drive.clear();
        self.outcome = None;
        self.error = None;
        self.normalize();
    }

    pub fn prefs(&self) -> ExportPrefs {
        ExportPrefs {
            what: self.target,
            folder: self.folder.clone(),
            format: self.format,
            drive_id: self.drive_id.clone(),
        }
    }

    fn normalize(&mut self) {
        if !self.folders.iter().any(|folder| folder == &self.folder) {
            self.folder.clear();
        }
    }

    pub fn rows(&self) -> Vec<ExportRow> {
        if self.mode == ExportMode::Import {
            return vec![ExportRow::To];
        }
        let mut rows = vec![ExportRow::What];
        if self.target == ExportTarget::Folder {
            rows.push(ExportRow::Folder);
        }
        rows.push(ExportRow::Format);
        rows.push(ExportRow::To);
        rows
    }

    pub fn selected_row(&self) -> ExportRow {
        self.rows()
            .get(self.row)
            .copied()
            .unwrap_or(ExportRow::What)
    }

    pub fn select(&mut self, index: usize) {
        self.row = index.min(self.rows().len().saturating_sub(1));
    }

    pub fn move_by(&mut self, delta: i32) {
        let rows = self.rows().len() as i32;
        if rows == 0 {
            return;
        }
        self.row = ((self.row as i32 + delta).rem_euclid(rows)) as usize;
    }

    /// Change the selected row's value. Left/Right in the screen.
    pub fn cycle(&mut self, delta: i32) {
        match self.selected_row() {
            ExportRow::What => {
                self.target = cycle(&ExportTarget::ALL, &self.target, delta);
                self.normalize();
                self.row = self.row.min(self.rows().len().saturating_sub(1));
            }
            ExportRow::Folder => {
                let choices = self.folder_choices();
                let current = self.folder.clone();
                self.folder = cycle(&choices, &current, delta);
            }
            ExportRow::Format => {
                self.format = cycle(&ExportFormat::ALL, &self.format, delta);
            }
            ExportRow::To => self.cycle_drive(delta),
        }
    }

    /// "Writing" for the root, then one entry per folder. Stored as the folder
    /// relative path; the empty string is the whole writing folder.
    pub fn folder_choices(&self) -> Vec<String> {
        let mut choices = vec![String::new()];
        choices.extend(self.folders.iter().cloned());
        choices
    }

    pub fn folder_label(&self) -> String {
        if self.folder.is_empty() {
            tr("export.writing").to_owned()
        } else {
            self.folder.clone()
        }
    }

    pub fn current_drive(&self) -> Option<&Drive> {
        self.drives
            .iter()
            .find(|drive| drive.id == self.drive_id)
            .or_else(|| self.drives.first())
    }

    fn cycle_drive(&mut self, delta: i32) {
        if self.drives.len() < 2 {
            return;
        }
        let current = self
            .current_drive()
            .map(|drive| drive.id.clone())
            .unwrap_or_default();
        let ids: Vec<String> = self.drives.iter().map(|drive| drive.id.clone()).collect();
        self.drive_id = cycle(&ids, &current, delta);
    }

    pub fn on_drives(&mut self, drives: Vec<Drive>) {
        self.drives = drives;
        // The remembered drive keeps its turn while it is unplugged; the
        // first drive answers until it comes back.
    }

    /// The action is enabled exactly when there is somewhere to write.
    pub fn can_export(&self) -> bool {
        self.step == ExportStep::Configure && self.current_drive().is_some()
    }

    /// Enter on the configured screen.
    pub fn choose(&mut self) -> Option<ExportEffect> {
        if !self.can_export() {
            return None;
        }
        self.error = None;
        let drive = self.current_drive()?.clone();
        if self.mode == ExportMode::Import {
            return Some(ExportEffect::Import {
                drive_id: drive.id,
                drive: drive.label,
            });
        }
        if self.target == ExportTarget::Current && self.current_file.is_none() {
            self.error = Some(tr("export.open_first").to_owned());
            return None;
        }
        Some(ExportEffect::Export {
            request: ExportRequest {
                selection: self.selection(),
                format: self.format.wire().to_owned(),
                drive_id: drive.id,
            },
            drive: drive.label,
            file: self.exported_file(),
        })
    }

    /// `carreld` takes one path below the writing folder (a file or a
    /// folder) or `all` for everything.
    fn selection(&self) -> Vec<String> {
        match self.target {
            ExportTarget::Current => self.current_file.clone().into_iter().collect(),
            ExportTarget::Folder => vec![self.folder.clone()],
            ExportTarget::Everything => vec!["all".to_owned()],
        }
    }

    /// The name of the file the writer will find on the drive, with its new
    /// extension. Nothing for a folder or everything.
    pub fn exported_file(&self) -> Option<String> {
        if self.target != ExportTarget::Current {
            return None;
        }
        let path = self.current_file.as_ref()?;
        let stem = Path::new(path).file_stem()?.to_string_lossy();
        Some(format!("{stem}.{}", self.format.extension()))
    }

    pub fn on_running(&mut self, drive: String) {
        self.step = ExportStep::Running;
        self.running_drive = drive;
        self.error = None;
    }

    pub fn on_exported(&mut self, path: String, drive: String, file: Option<String>) {
        self.step = ExportStep::Done;
        self.outcome = Some(ExportOutcome::Exported { path, drive, file });
        self.error = None;
    }

    pub fn on_imported(&mut self, paths: Vec<String>, drive: String) {
        self.step = ExportStep::Done;
        self.outcome = Some(ExportOutcome::Imported { paths, drive });
        self.error = None;
    }

    pub fn on_error(&mut self, message: String) {
        self.step = ExportStep::Configure;
        self.error = Some(message);
    }

    /// The one-line status under the title: what the screen will do. A failure
    /// is a state block of its own, so it is not repeated here.
    pub fn status(&self, dated_folder: &str) -> String {
        match self.step {
            ExportStep::Configure if self.current_drive().is_none() => {
                tr("export.plug_in").to_owned()
            }
            ExportStep::Configure if self.mode == ExportMode::Import => {
                tr("export.import_status").to_owned()
            }
            ExportStep::Configure => match self.target {
                ExportTarget::Current => tr("export.offline").to_owned(),
                ExportTarget::Folder => {
                    trf("export.folder_keeps", &[("folder", &self.folder_label())])
                }
                ExportTarget::Everything => {
                    // The folder's name on the drive, which is not translated.
                    let folder = format!("Carrel export {dated_folder}");
                    trf("export.everything_into", &[("folder", &folder)])
                }
            },
            ExportStep::Running | ExportStep::Done => String::new(),
        }
    }

    pub fn progress_heading(&self) -> String {
        if self.mode == ExportMode::Import {
            trf("export.copying_from", &[("drive", &self.running_drive)])
        } else {
            trf("export.exporting_to", &[("drive", &self.running_drive)])
        }
    }

    pub fn progress_line(&self) -> &'static str {
        if self.mode == ExportMode::Import {
            tr("export.copying")
        } else {
            tr("export.writing_files")
        }
    }

    pub fn outcome_heading(&self) -> Option<String> {
        match &self.outcome {
            Some(ExportOutcome::Exported { drive, .. }) => {
                Some(trf("export.exported_to", &[("drive", drive)]))
            }
            Some(ExportOutcome::Imported { paths, drive }) => {
                Some(imported_heading(paths.len(), drive))
            }
            None => None,
        }
    }

    /// The result, one line per fact: where it went, then the file and the
    /// safe-to-remove sentence. The import result names the drive in its
    /// heading and says where the files are in one detail line.
    pub fn outcome_lines(&self) -> Vec<String> {
        match &self.outcome {
            Some(ExportOutcome::Exported { path, file, .. }) => {
                let mut lines = Vec::new();
                if let Some(folder) = export_location(path) {
                    lines.push(folder);
                }
                lines.push(match file {
                    Some(file) => trf("export.file_safe", &[("file", file)]),
                    None => tr("export.safe").to_owned(),
                });
                lines
            }
            Some(ExportOutcome::Imported { .. }) => {
                vec![tr("export.saved_imported").to_owned()]
            }
            None => Vec::new(),
        }
    }

    /// What a finished export says it did, for tests and the result screen.
    pub fn is_import(&self) -> bool {
        self.mode == ExportMode::Import
            || matches!(self.outcome, Some(ExportOutcome::Imported { .. }))
    }
}

fn cycle<T: Clone + PartialEq>(list: &[T], current: &T, delta: i32) -> T {
    if list.is_empty() {
        return current.clone();
    }
    let len = list.len() as i32;
    let index = list.iter().position(|item| item == current).unwrap_or(0) as i32;
    list[((index + delta).rem_euclid(len)) as usize].clone()
}

/// The folder on the drive a finished export went into, or nothing when it
/// went to the drive's top level. The daemon returns the folder (or the file)
/// it wrote under udisks2's mount point `/media/<user>/<drive>/`; that mount
/// folder is named after the file system's UUID or label and means nothing
/// to the writer, so only what lies below it counts.
pub fn export_location(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    let on_drive = match trimmed.strip_prefix("/media/") {
        // Skip `<user>/<drive>`.
        Some(rest) => rest.splitn(3, '/').nth(2).unwrap_or_default(),
        None => trimmed.rsplit_once('/').map_or(trimmed, |(_, name)| name),
    };
    let name = on_drive.rsplit('/').next().unwrap_or_default();
    let looks_like_file = name
        .rsplit_once('.')
        .map(|(stem, extension)| {
            !stem.is_empty()
                && !extension.is_empty()
                && extension.len() <= 6
                && !extension.contains(' ')
        })
        .unwrap_or(false);
    let folder = if looks_like_file {
        on_drive.rsplit_once('/').map(|(parent, _)| parent)?
    } else {
        on_drive
    };
    let folder = folder.rsplit('/').next().unwrap_or_default();
    if folder.is_empty() {
        None
    } else {
        Some(folder.to_owned())
    }
}

/// The import result headline, matching "Exported to …": who did what, and
/// from which drive.
pub fn imported_heading(files: usize, drive: &str) -> String {
    if files == 0 {
        return trf("export.imported_none", &[("drive", drive)]);
    }
    trn(
        "export.imported",
        files as u64,
        &files.to_string(),
        &[("drive", drive)],
    )
}

fn drive_size(bytes: u64) -> String {
    const GB: f64 = 1_000_000_000.0;
    if bytes >= 1_000_000_000 {
        format!("{:.1} GB", bytes as f64 / GB)
    } else {
        format!("{} MB", bytes / 1_000_000)
    }
}

pub struct ExportPage {
    pub widget: gtk::Overlay,
    screen: Rc<ui::Screen>,
    rows: gtk::ListBox,
    configure: gtk::Box,
    action: gtk::Button,
    action_cap: gtk::Label,
    action_word: gtk::Label,
    quiet: gtk::Button,
    quiet_cap: gtk::Label,
    quiet_word: gtk::Label,
    /// Running, done and error states: the shared headline + detail block.
    state_view: ui::State,
    state: RefCell<ExportState>,
    prefs: RefCell<ExportPrefs>,
    client: Client,
    nav: Rc<Navigator>,
    editor: Rc<EditorPage>,
    store: Store,
    updating: Cell<bool>,
    /// Two-second drive check, alive only while Export is mapped and on the
    /// Configure step (issue #117: no idle wakeups while hidden).
    drive_poll: Cell<Option<glib::SourceId>>,
}

impl Drop for ExportPage {
    fn drop(&mut self) {
        if let Some(id) = self.drive_poll.take() {
            id.remove();
        }
    }
}

impl ExportPage {
    pub fn new(
        client: Client,
        nav: Rc<Navigator>,
        editor: Rc<EditorPage>,
        store: Store,
    ) -> Rc<Self> {
        let screen = ui::Screen::new(tr("export.title"));
        screen.set_hints(&EXPORT_HINTS);

        let rows = ui::list();
        rows.add_css_class("list-bleed");
        rows.set_selection_mode(gtk::SelectionMode::Single);

        let (action, action_cap, action_word) =
            action_button("Enter", tr("hint.export"), "export-action", "action-word");
        action.set_margin_top(22);
        let (quiet, quiet_cap, quiet_word) =
            action_button("I", tr("export.import_usb"), "quiet-action", "quiet-word");
        quiet.set_margin_top(12);

        // Running, done and error all use the shared state block: one headline
        // and one small detail line, the same shape as Import's result. It
        // sits directly under the status, where the eye lands first.
        let state_view = ui::State::new();
        screen.content.append(&state_view.widget);

        let configure = gtk::Box::new(gtk::Orientation::Vertical, 0);
        configure.append(&rows);
        configure.append(&action);
        configure.append(&quiet);
        screen.content.append(&configure);

        let prefs = ExportPrefs::load(store.root());
        let page = Rc::new(Self {
            widget: screen.root.clone(),
            screen,
            rows,
            configure,
            action,
            action_cap,
            action_word,
            quiet,
            quiet_cap,
            quiet_word,
            state_view,
            state: RefCell::new(ExportState::default()),
            prefs: RefCell::new(prefs),
            client,
            nav,
            editor,
            store,
            updating: Cell::new(false),
            drive_poll: Cell::new(None),
        });
        page.install();
        page
    }

    fn install(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.rows.connect_row_selected(move |_, row| {
            if let Some(page) = weak.upgrade() {
                if page.updating.get() {
                    return;
                }
                if let Some(row) = row {
                    page.state.borrow_mut().select(row.index().max(0) as usize);
                }
            }
        });
        let weak = Rc::downgrade(self);
        self.rows.connect_row_activated(move |_, row| {
            if let Some(page) = weak.upgrade() {
                page.state.borrow_mut().select(row.index().max(0) as usize);
                page.state.borrow_mut().cycle(1);
                page.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        self.action.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.choose();
            }
        });
        let weak = Rc::downgrade(self);
        self.quiet.connect_clicked(move |_| {
            if let Some(page) = weak.upgrade() {
                page.quiet_action();
            }
        });
        let weak = Rc::downgrade(self);
        self.widget.connect_map(move |_| {
            if let Some(page) = weak.upgrade() {
                page.on_open();
                page.screen.focus_page();
                page.sync_drive_poll();
            }
        });
        let weak = Rc::downgrade(self);
        self.widget.connect_unmap(move |_| {
            if let Some(page) = weak.upgrade() {
                page.stop_drive_poll();
            }
        });

        // A drive can arrive at any moment. Two quiet checks a second are
        // enough for the To row to turn into the drive while the writer
        // watches; the timer starts only while Export is mapped and on the
        // Configure step (issue #117).
    }

    fn stop_drive_poll(&self) {
        if let Some(id) = self.drive_poll.take() {
            id.remove();
        }
    }

    fn sync_drive_poll(self: &Rc<Self>) {
        let wanted = self.widget.is_mapped() && self.state.borrow().step == ExportStep::Configure;
        if !wanted {
            self.stop_drive_poll();
            return;
        }
        if let Some(id) = self.drive_poll.take() {
            self.drive_poll.set(Some(id));
            return;
        }
        self.start_drive_poll();
    }

    fn start_drive_poll(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_seconds_local(2, move || {
            let Some(page) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if page.widget.is_mapped() && page.state.borrow().step == ExportStep::Configure {
                page.load_drives();
                glib::ControlFlow::Continue
            } else {
                page.drive_poll.set(None);
                glib::ControlFlow::Break
            }
        });
        self.drive_poll.set(Some(id));
    }

    /// Open the screen with the choices it remembers. Used when Ctrl+E is
    /// pressed while the finished result is already on screen.
    pub fn reopen(self: &Rc<Self>) {
        if self.state.borrow().step == ExportStep::Running {
            return;
        }
        self.prefs.borrow_mut().what = self.state.borrow().target;
        self.prefs.borrow_mut().folder = self.state.borrow().folder.clone();
        self.prefs.borrow_mut().format = self.state.borrow().format;
        {
            let mut state = self.state.borrow_mut();
            state.mode = ExportMode::Export;
            state.step = ExportStep::Configure;
            state.row = 0;
            state.outcome = None;
            state.error = None;
            state.normalize();
        }
        self.refresh();
        self.load_drives();
    }

    /// Show the destination directly, as if "Everything" had been chosen.
    /// Used by the screenshot script; harmless otherwise.
    pub fn start_at_drive(self: &Rc<Self>) {
        self.nav.show("export");
        {
            let mut state = self.state.borrow_mut();
            state.open(
                &self.prefs.borrow(),
                self.state_current_file(),
                self.state_folders(),
            );
            state.target = ExportTarget::Everything;
        }
        self.refresh();
        self.load_drives();
    }

    fn on_open(self: &Rc<Self>) {
        let current_file = self
            .editor
            .current_rel()
            .map(|path| path.to_string_lossy().to_string());
        let folders = self
            .store
            .list(Path::new(""))
            .map(|entries| {
                entries
                    .into_iter()
                    .filter(|entry| entry.is_dir)
                    .map(|entry| entry.name)
                    .collect()
            })
            .unwrap_or_default();
        {
            let mut state = self.state.borrow_mut();
            // A running export keeps its progress screen if the writer comes
            // back to it; anything else starts fresh with the remembered
            // choices.
            if state.step != ExportStep::Running {
                state.open(&self.prefs.borrow(), current_file, folders);
            }
        }
        self.refresh();
        self.load_drives();
    }

    fn state_current_file(&self) -> Option<String> {
        self.editor
            .current_rel()
            .map(|path| path.to_string_lossy().to_string())
    }

    fn state_folders(&self) -> Vec<String> {
        self.store
            .list(Path::new(""))
            .map(|entries| {
                entries
                    .into_iter()
                    .filter(|entry| entry.is_dir)
                    .map(|entry| entry.name)
                    .collect()
            })
            .unwrap_or_default()
    }

    fn load_drives(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.client.spawn(
            |daemon| daemon.list_drives(),
            move |result| {
                let Some(page) = weak.upgrade() else {
                    return;
                };
                match result {
                    Ok(drives) => page.state.borrow_mut().on_drives(drives),
                    Err(error) => page.state.borrow_mut().error = Some(error.message),
                }
                page.refresh();
            },
        );
    }

    fn choose(self: &Rc<Self>) {
        let effect = self.state.borrow_mut().choose();
        if effect.is_none() {
            self.refresh();
            return;
        }
        let prefs = self.state.borrow().prefs();
        prefs.save(self.store.root());
        *self.prefs.borrow_mut() = prefs;
        if let Some(effect) = effect {
            self.run_effect(effect);
        }
    }

    fn quiet_action(self: &Rc<Self>) {
        if self.state.borrow().step == ExportStep::Running {
            return;
        }
        let to_import = self.state.borrow().mode == ExportMode::Export;
        self.show_mode(if to_import {
            ExportMode::Import
        } else {
            ExportMode::Export
        });
    }

    /// One screen, two jobs: the three export rows or the import row.
    fn show_mode(self: &Rc<Self>, mode: ExportMode) {
        {
            let mut state = self.state.borrow_mut();
            state.mode = mode;
            state.step = ExportStep::Configure;
            state.row = 0;
            state.outcome = None;
            state.error = None;
        }
        self.refresh();
        self.load_drives();
    }

    fn run_effect(self: &Rc<Self>, effect: ExportEffect) {
        match effect {
            ExportEffect::Export {
                request,
                drive,
                file,
            } => {
                {
                    let mut state = self.state.borrow_mut();
                    state.on_running(drive.clone());
                }
                self.refresh();
                let weak = Rc::downgrade(self);
                self.client.spawn(
                    move |daemon| {
                        daemon.export(
                            request.selection.clone(),
                            request.format.clone(),
                            request.drive_id.clone(),
                        )
                    },
                    move |result| {
                        let Some(page) = weak.upgrade() else {
                            return;
                        };
                        match result {
                            Ok(path) => {
                                page.state.borrow_mut().on_exported(
                                    path,
                                    drive.clone(),
                                    file.clone(),
                                );
                            }
                            Err(error) => page.state.borrow_mut().on_error(error.message),
                        }
                        page.refresh();
                    },
                );
            }
            ExportEffect::Import { drive_id, drive } => {
                {
                    let mut state = self.state.borrow_mut();
                    state.on_running(drive.clone());
                }
                self.refresh();
                let weak = Rc::downgrade(self);
                self.client.spawn(
                    move |daemon| daemon.import(drive_id, Vec::new()),
                    move |result| {
                        let Some(page) = weak.upgrade() else {
                            return;
                        };
                        match result {
                            Ok(paths) => {
                                page.state.borrow_mut().on_imported(paths, drive.clone());
                            }
                            Err(error) => page.state.borrow_mut().on_error(error.message),
                        }
                        page.refresh();
                    },
                );
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn drive_poll_active(&self) -> bool {
        if let Some(id) = self.drive_poll.take() {
            self.drive_poll.set(Some(id));
            true
        } else {
            false
        }
    }

    /// Whether the action is enabled, for the GTK scenario that plugs a drive
    /// in after the screen opened.
    #[cfg(test)]
    pub(crate) fn can_export(&self) -> bool {
        self.state.borrow().can_export()
    }

    pub(crate) fn handle_key(
        self: &Rc<Self>,
        keyval: gdk::Key,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        if state.contains(gdk::ModifierType::CONTROL_MASK) {
            return glib::Propagation::Proceed;
        }
        let step = self.state.borrow().step;
        match keyval {
            gdk::Key::Escape => {
                self.nav.show_editor();
                glib::Propagation::Stop
            }
            gdk::Key::Up if step == ExportStep::Configure => {
                self.state.borrow_mut().move_by(-1);
                self.refresh();
                glib::Propagation::Stop
            }
            gdk::Key::Down if step == ExportStep::Configure => {
                self.state.borrow_mut().move_by(1);
                self.refresh();
                glib::Propagation::Stop
            }
            gdk::Key::Left if step == ExportStep::Configure => {
                self.state.borrow_mut().cycle(-1);
                self.refresh();
                glib::Propagation::Stop
            }
            gdk::Key::Right if step == ExportStep::Configure => {
                self.state.borrow_mut().cycle(1);
                self.refresh();
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                match step {
                    ExportStep::Configure => self.choose(),
                    ExportStep::Done => self.nav.show_editor(),
                    ExportStep::Running => {}
                }
                glib::Propagation::Stop
            }
            _ if keyval.to_lower() == gdk::Key::i && step != ExportStep::Running => {
                // I is always "Import": the quiet action on the export rows,
                // and "Import something else" on the finished result.
                self.show_mode(ExportMode::Import);
                glib::Propagation::Stop
            }
            _ if keyval.to_lower() == gdk::Key::e && step != ExportStep::Running => {
                // E is always "Export": the quiet action while importing, and
                // "Export something else" on the finished result.
                self.show_mode(ExportMode::Export);
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    fn refresh(self: &Rc<Self>) {
        let (step, error, import) = {
            let state = self.state.borrow();
            (state.step, state.error.clone(), state.is_import())
        };
        self.screen.set_title(if import {
            tr("export.import_title")
        } else {
            tr("export.title")
        });
        // An error is a state, not a second line under the title: the block
        // below says what happened and what Enter does next.
        let status = self.state.borrow().status(&ui::local_date());
        self.screen.set_status(&status);

        self.configure.set_visible(step == ExportStep::Configure);
        if let Some(message) = &error {
            self.state_view.set(
                &i18n::daemon_message(message),
                &[tr("export.untouched")],
                true,
            );
        } else {
            self.state_view.hide();
        }

        match step {
            ExportStep::Configure => {
                self.rebuild_rows();
                let state = self.state.borrow();
                let exporting = state.mode == ExportMode::Export;
                self.action_cap.set_text("Enter");
                self.action_word.set_text(if exporting {
                    tr("hint.export")
                } else {
                    tr("hint.import")
                });
                let can = state.can_export();
                self.action.set_sensitive(can);
                if can {
                    self.action.remove_css_class("action-disabled");
                } else {
                    self.action.add_css_class("action-disabled");
                }
                self.quiet_cap.set_text(if exporting { "I" } else { "E" });
                self.quiet_word.set_text(if exporting {
                    tr("export.import_usb")
                } else {
                    tr("export.instead")
                });
                let hints = match (exporting, can) {
                    (true, true) => &EXPORT_HINTS[..],
                    (true, false) => &EXPORT_NO_DRIVE_HINTS[..],
                    (false, true) => &IMPORT_HINTS[..],
                    (false, false) => &IMPORT_NO_DRIVE_HINTS[..],
                };
                drop(state);
                self.screen.set_hints(hints);
            }
            ExportStep::Running => {
                let state = self.state.borrow();
                self.state_view
                    .set(&state.progress_heading(), &[state.progress_line()], false);
                drop(state);
                self.screen.set_hints(&RUNNING_HINTS);
            }
            ExportStep::Done => {
                let state = self.state.borrow();
                let heading = state.outcome_heading().unwrap_or_default();
                let lines = state.outcome_lines();
                let details: Vec<&str> = lines.iter().map(String::as_str).collect();
                self.state_view.set(&heading, &details, false);
                let hints = if state.is_import() {
                    &DONE_IMPORT_HINTS[..]
                } else {
                    &DONE_EXPORT_HINTS[..]
                };
                drop(state);
                self.screen.set_hints(hints);
            }
        }
        self.sync_drive_poll();
    }

    fn rebuild_rows(self: &Rc<Self>) {
        while let Some(child) = self.rows.first_child() {
            self.rows.remove(&child);
        }
        self.updating.set(true);
        let (row, target, format, folder, drive, has_file, current_path, folder_count, drive_count) = {
            let state = self.state.borrow();
            (
                state.row,
                state.target,
                state.format,
                state.folder_label(),
                state.current_drive().map(|drive| {
                    trf(
                        "export.drive",
                        &[
                            ("drive", &drive.label),
                            ("size", &drive_size(drive.size_bytes)),
                        ],
                    )
                }),
                state.current_file.is_some(),
                state.current_file.clone(),
                state.folders.len(),
                state.drives.len(),
            )
        };
        let importing = self.state.borrow().mode == ExportMode::Import;
        for kind in self.state.borrow().rows() {
            let (name, value, dim, changeable) = match kind {
                ExportRow::What => (
                    tr("export.what"),
                    match target {
                        ExportTarget::Current if has_file => trf(
                            "export.current",
                            &[(
                                "name",
                                &display_path(Path::new(
                                    current_path.as_deref().unwrap_or_default(),
                                )),
                            )],
                        ),
                        ExportTarget::Current => tr("export.current_none").to_owned(),
                        ExportTarget::Folder => tr("export.folder_choice").to_owned(),
                        ExportTarget::Everything => tr("export.everything").to_owned(),
                    },
                    target == ExportTarget::Current && !has_file,
                    true,
                ),
                ExportRow::Folder => (tr("export.folder"), folder.clone(), false, folder_count > 0),
                ExportRow::Format => (tr("export.format"), format.label().to_owned(), false, true),
                ExportRow::To => (
                    if importing {
                        tr("export.from")
                    } else {
                        tr("export.to")
                    },
                    drive
                        .clone()
                        .unwrap_or_else(|| tr("export.insert_drive").to_owned()),
                    drive.is_none(),
                    drive_count > 1,
                ),
            };
            let element = ui::form_row(name, &value, dim, changeable);
            self.rows.append(&element);
        }
        ui::select(&self.rows, row);
        self.updating.set(false);
    }
}

/// A button that reads as a key cap and its action, not as chrome.
fn action_button(
    cap: &str,
    word: &str,
    class: &str,
    word_class: &str,
) -> (gtk::Button, gtk::Label, gtk::Label) {
    let content = gtk::Box::new(gtk::Orientation::Horizontal, 10);
    content.set_halign(gtk::Align::Start);
    let cap = gtk::Label::new(Some(cap));
    cap.add_css_class("key-cap");
    cap.set_valign(gtk::Align::Center);
    let word = gtk::Label::new(Some(word));
    word.add_css_class(word_class);
    word.set_valign(gtk::Align::Center);
    content.append(&cap);
    content.append(&word);
    let button = gtk::Button::new();
    button.set_child(Some(&content));
    button.add_css_class(class);
    // The page owns the keyboard; a click still works.
    button.set_focusable(false);
    button.set_can_focus(false);
    (button, cap, word)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::{DaemonClient, FakeDaemon};
    use tempfile::tempdir;

    fn drive() -> Drive {
        Drive {
            id: "usb-1".into(),
            label: "CARREL USB".into(),
            size_bytes: 12_400_000_000,
        }
    }

    fn state_with_file() -> ExportState {
        let mut state = ExportState::default();
        state.open(
            &ExportPrefs::default(),
            Some("The quiet morning.md".into()),
            vec!["Novel".into(), "Notes".into()],
        );
        state.on_drives(vec![drive()]);
        state
    }

    #[test]
    fn every_format_from_the_spec_is_listed() {
        let labels: Vec<&str> = ExportFormat::ALL
            .iter()
            .map(|format| format.label())
            .collect();
        assert_eq!(
            labels,
            vec![
                "Markdown",
                "Plain text",
                "Word .docx",
                "OpenDocument .odt",
                "PDF",
                "HTML",
                "EPUB",
            ]
        );
        assert_eq!(ExportFormat::Docx.wire(), "docx");
        assert_eq!(ExportFormat::Docx.extension(), "docx");
        assert_eq!(ExportFormat::Text.extension(), "txt");
    }

    #[test]
    fn the_screen_opens_as_one_compact_set_of_rows() {
        let state = state_with_file();
        assert_eq!(
            state.rows(),
            vec![ExportRow::What, ExportRow::Format, ExportRow::To]
        );
        assert_eq!(state.selected_row(), ExportRow::What);
        assert_eq!(state.target, ExportTarget::Current);
        assert_eq!(state.format, ExportFormat::Markdown);
        assert_eq!(state.current_drive().unwrap().label, "CARREL USB");
    }

    #[test]
    fn a_folder_adds_one_row_and_keeps_its_name() {
        let mut state = state_with_file();
        state.cycle(1);
        assert_eq!(state.target, ExportTarget::Folder);
        assert_eq!(
            state.rows(),
            vec![
                ExportRow::What,
                ExportRow::Folder,
                ExportRow::Format,
                ExportRow::To
            ]
        );
        state.move_by(1);
        assert_eq!(state.selected_row(), ExportRow::Folder);
        state.cycle(1);
        assert_eq!(state.folder, "Novel");
        assert_eq!(state.folder_label(), "Novel");
        state.cycle(-1);
        assert_eq!(state.folder, "");
        assert_eq!(state.folder_label(), "Writing");
    }

    #[test]
    fn left_and_right_change_format_and_drive_without_a_list_screen() {
        let mut state = state_with_file();
        state.move_by(1);
        assert_eq!(state.selected_row(), ExportRow::Format);
        state.cycle(1);
        assert_eq!(state.format, ExportFormat::Text);
        state.cycle(1);
        assert_eq!(state.format, ExportFormat::Docx);
        state.cycle(-1);
        assert_eq!(state.format, ExportFormat::Text);
        state.cycle(3);
        assert_eq!(state.format, ExportFormat::Pdf);

        state.on_drives(vec![
            drive(),
            Drive {
                id: "usb-2".into(),
                label: "ARCHIVE".into(),
                size_bytes: 2_000_000_000,
            },
        ]);
        state.move_by(1);
        assert_eq!(state.selected_row(), ExportRow::To);
        state.cycle(1);
        assert_eq!(state.current_drive().unwrap().id, "usb-2");
        state.cycle(1);
        assert_eq!(state.current_drive().unwrap().id, "usb-1");
    }

    #[test]
    fn enter_exports_the_current_file_in_the_chosen_format() {
        let mut state = state_with_file();
        state.move_by(1);
        state.cycle(1);
        state.cycle(1); // Word .docx
        let effect = state.choose().unwrap();
        assert_eq!(
            effect,
            ExportEffect::Export {
                request: ExportRequest {
                    selection: vec!["The quiet morning.md".into()],
                    format: "docx".into(),
                    drive_id: "usb-1".into(),
                },
                drive: "CARREL USB".into(),
                file: Some("The quiet morning.docx".into()),
            }
        );
    }

    #[test]
    fn everything_is_one_selection_and_a_dated_folder() {
        let mut state = state_with_file();
        state.cycle(1);
        state.cycle(1); // Everything
        assert_eq!(state.target, ExportTarget::Everything);
        let ExportEffect::Export { request, file, .. } = state.choose().unwrap() else {
            panic!("expected an export");
        };
        assert_eq!(request.selection, vec!["all"]);
        assert_eq!(file, None);
        assert!(state
            .status("2026-11-12")
            .contains("Carrel export 2026-11-12/"));
    }

    #[test]
    fn a_folder_keeps_its_path_in_the_selection() {
        let mut state = state_with_file();
        state.cycle(1);
        state.move_by(1);
        state.cycle(1);
        let ExportEffect::Export { request, .. } = state.choose().unwrap() else {
            panic!("expected an export");
        };
        assert_eq!(request.selection, vec!["Novel"]);
    }

    #[test]
    fn no_drive_says_insert_and_disables_the_action() {
        let mut state = state_with_file();
        state.on_drives(Vec::new());
        assert!(!state.can_export());
        assert_eq!(state.choose(), None);
        assert!(state.status("2026-11-13").contains("Plug in a drive"));
    }

    #[test]
    fn a_drive_that_appears_updates_the_state_without_moving_the_file() {
        let mut state = state_with_file();
        state.on_drives(Vec::new());
        assert!(!state.can_export());
        state.on_drives(vec![drive()]);
        assert!(state.can_export());
        assert_eq!(state.current_drive().unwrap().label, "CARREL USB");
    }

    #[test]
    fn the_result_names_the_drive_the_folder_and_the_file() {
        let mut state = state_with_file();
        state.on_exported(
            "/media/carrel/usb-1/Carrel export 2026-11-13/".into(),
            "CARREL USB".into(),
            Some("The quiet morning.docx".into()),
        );
        assert_eq!(
            state.outcome_heading().as_deref(),
            Some("Exported to CARREL USB")
        );
        assert_eq!(
            state.outcome_lines(),
            vec![
                "Carrel export 2026-11-13".to_owned(),
                "The quiet morning.docx. Safe to remove.".to_owned()
            ]
        );
        assert_eq!(state.step, ExportStep::Done);
    }

    #[test]
    fn a_file_path_still_yields_the_folder_above_it() {
        assert_eq!(
            export_location("/media/carrel/usb-1/Carrel export 2026-11-13/").as_deref(),
            Some("Carrel export 2026-11-13")
        );
        assert_eq!(
            export_location("/media/carrel/usb-1/Novel/Part one.docx").as_deref(),
            Some("Novel")
        );
        assert_eq!(export_location(""), None);
    }

    #[test]
    fn the_drive_top_level_names_no_folder() {
        // A single file goes to the top of the drive; the mount folder
        // (named after the file system) is not a folder the writer knows.
        assert_eq!(export_location("/media/root/C42E-EF92"), None);
        assert_eq!(export_location("/media/root/C42E-EF92/"), None);
        assert_eq!(
            export_location("/media/root/C42E-EF92/The quiet morning.docx"),
            None
        );
        assert_eq!(
            export_location("/media/root/STICK/Novel").as_deref(),
            Some("Novel")
        );
    }

    #[test]
    fn the_import_result_is_said_once() {
        let mut state = state_with_file();
        state.mode = ExportMode::Import;
        assert_eq!(state.rows(), vec![ExportRow::To]);
        let effect = state.choose().unwrap();
        assert_eq!(
            effect,
            ExportEffect::Import {
                drive_id: "usb-1".into(),
                drive: "CARREL USB".into(),
            }
        );
        state.on_imported(
            vec!["Imported/one.md".into(), "Imported/two.txt".into()],
            "CARREL USB".into(),
        );
        assert_eq!(
            state.outcome_heading().as_deref(),
            Some("Imported 2 files from CARREL USB")
        );
        assert_eq!(
            state.outcome_lines(),
            vec!["Saved in the Imported folder. Safe to remove.".to_owned()]
        );
        assert!(state.is_import());
        assert_eq!(
            imported_heading(1, "CARREL USB"),
            "Imported 1 file from CARREL USB"
        );
        assert_eq!(
            imported_heading(0, "CARREL USB"),
            "No files imported from CARREL USB"
        );
    }

    #[test]
    fn an_export_error_returns_to_the_configured_screen_with_one_line() {
        let mut state = state_with_file();
        state.on_running("CARREL USB".into());
        state.on_error("the drive was removed".into());
        assert_eq!(state.step, ExportStep::Configure);
        assert_eq!(state.error.as_deref(), Some("the drive was removed"));
        // The error is a state block on the screen; the status under the title
        // stays the quiet sentence about what the screen will do.
        assert!(state
            .status("2026-11-13")
            .contains("Nothing leaves the device"));
    }

    #[test]
    fn the_choices_are_remembered_in_the_writing_folder() {
        let dir = tempdir().unwrap();
        let prefs = ExportPrefs {
            what: ExportTarget::Everything,
            folder: "Novel".into(),
            format: ExportFormat::Epub,
            drive_id: "usb-1".into(),
        };
        prefs.save(dir.path());
        assert_eq!(ExportPrefs::load(dir.path()), prefs);

        let mut state = ExportState::default();
        state.open(&prefs, Some("Draft.md".into()), vec!["Novel".into()]);
        assert_eq!(state.target, ExportTarget::Everything);
        assert_eq!(state.format, ExportFormat::Epub);
        assert_eq!(state.drive_id, "usb-1");
        state.on_drives(vec![drive()]);
        assert_eq!(state.current_drive().unwrap().id, "usb-1");

        // A missing file is simply the spec defaults.
        let empty = tempdir().unwrap();
        assert_eq!(ExportPrefs::load(empty.path()), ExportPrefs::default());
    }

    #[test]
    fn a_remembered_folder_that_is_gone_falls_back_to_writing() {
        let prefs = ExportPrefs {
            what: ExportTarget::Folder,
            folder: "Gone".into(),
            ..ExportPrefs::default()
        };
        let mut state = ExportState::default();
        state.open(&prefs, Some("Draft.md".into()), Vec::new());
        assert_eq!(state.target, ExportTarget::Folder);
        assert_eq!(state.folder, "");
        assert_eq!(state.folder_label(), "Writing");
    }

    #[test]
    fn open_a_file_first_is_the_only_error_left_on_the_screen() {
        let mut state = ExportState::default();
        state.open(&ExportPrefs::default(), None, Vec::new());
        state.on_drives(vec![drive()]);
        assert!(state.can_export());
        assert_eq!(state.choose(), None);
        assert_eq!(state.error.as_deref(), Some("Open a file first."));
    }

    #[test]
    fn the_remembered_drive_is_used_again_when_it_comes_back() {
        let prefs = ExportPrefs {
            drive_id: "usb-2".into(),
            ..ExportPrefs::default()
        };
        let mut state = ExportState::default();
        state.open(&prefs, Some("Draft.md".into()), Vec::new());
        state.on_drives(vec![drive()]);
        assert_eq!(
            state.current_drive().unwrap().id,
            "usb-1",
            "the first drive answers while the remembered one is away"
        );
        state.on_drives(vec![
            drive(),
            Drive {
                id: "usb-2".into(),
                label: "ARCHIVE".into(),
                size_bytes: 2_000_000_000,
            },
        ]);
        assert_eq!(state.current_drive().unwrap().label, "ARCHIVE");
    }

    #[test]
    fn drive_size_is_readable() {
        assert_eq!(drive_size(12_400_000_000), "12.4 GB");
        assert_eq!(drive_size(620_000_000), "620 MB");
    }

    #[test]
    fn the_fake_daemon_records_the_export_request() {
        let fake = FakeDaemon::new();
        let path = fake
            .export(vec!["all".into()], "epub".into(), "usb-1".into())
            .unwrap();
        assert!(path.contains("Carrel export"));
        assert_eq!(
            fake.exported(),
            vec![(vec!["all".into()], "epub".into(), "usb-1".into())]
        );
        assert_eq!(fake.list_drives().unwrap(), vec![drive()]);
    }
}
