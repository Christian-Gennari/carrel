//! "Your writing": the last documents as small pages, then one calm list of
//! everything. Keyboard first, destructive actions behind a confirmation
//! dialog, and rename in place.
//!
//! Typing letters searches every document under the writing root at once, so a
//! writer never has to find a field first. Conflict copies made by a sync are marked
//! and can be resolved from the shared card.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::editor::EditorPage;
use crate::files_conflict::{self, ConflictCopy};
use crate::i18n::{tr, trf};
use crate::icons::{icon, Icon};
use crate::paper;
use crate::store::{display_name, is_document_name, Entry, Store};
use crate::ui;

#[derive(Clone, Copy, PartialEq, Eq)]
enum EntryMode {
    None,
    Rename,
    NewFolder,
    /// A short list of destination folders for the selected document.
    Move,
}

/// What a list row acts on. Header and message rows map to `None`.
#[derive(Clone, PartialEq, Eq)]
enum Target {
    Document(PathBuf),
    Folder(PathBuf),
    NewFolder,
}

/// How many of the last documents lie on the screen as pages.
const CARD_LIMIT: usize = 3;
/// Three pages and their gaps fill the 720 px column.
const CARD_WIDTH: i32 = 222;
const CARD_GAP: i32 = 24;
const PAPER_HEIGHT: i32 = 176;

/// What is special to this screen; Enter and the arrows need no words.
const HINTS: [(&str, &str); 5] = [
    ("Type", "hint.search"),
    ("F2", "hint.rename"),
    ("Shift+M", "hint.move_doc"),
    ("Del", "hint.delete"),
    ("Ctrl+T", "hint.trash"),
];
const MOVE_HINTS: [(&str, &str); 2] = [("Enter", "hint.move_here"), ("Esc", "hint.cancel")];
const RENAME_HINTS: [(&str, &str); 2] = [("Enter", "hint.save"), ("Esc", "hint.cancel")];
const FOLDER_HINTS: [(&str, &str); 2] = [("Enter", "hint.create"), ("Esc", "hint.cancel")];

pub struct FilesPage {
    pub widget: gtk::Overlay,
    screen: Rc<ui::Screen>,
    list: gtk::ListBox,
    list_scroller: gtk::ScrolledWindow,
    entry: RefCell<Option<gtk::Entry>>,
    mode: Cell<EntryMode>,
    rename_target: RefCell<Option<PathBuf>>,
    current_dir: RefCell<PathBuf>,
    entries: RefCell<Vec<Entry>>,
    /// One slot per list row, parallel to the ListBox children.
    rows: RefCell<Vec<Option<Target>>>,
    query: RefCell<String>,
    move_source: RefCell<Option<PathBuf>>,
    move_dirs: RefCell<Vec<PathBuf>>,
    /// The recent pages: one list row that holds them side by side. That row's
    /// target follows the chosen page, so every action finds its document the
    /// same way as on any other row.
    cards: RefCell<Vec<(PathBuf, gtk::Box)>>,
    card: Cell<usize>,
    /// Whether the cursor is on the pages. A document can be a page and a row
    /// at once; the cursor and the rename field stay where the writer is.
    on_cards: Cell<bool>,
    /// False until this page first appears. The first appearance starts on
    /// the newest recent document, so Ctrl+O then Enter reopens it.
    shown: Cell<bool>,
    status_generation: Cell<u64>,
    store: Store,
    editor: Rc<EditorPage>,
    stack: gtk::Stack,
}

impl FilesPage {
    pub fn new(store: Store, editor: Rc<EditorPage>, stack: gtk::Stack) -> Rc<Self> {
        let screen = ui::Screen::new(tr("files.title"));
        screen.set_hints(&HINTS);

        let list = ui::list();
        // The inline rename and new-folder fields live inside a row of this
        // list, and GTK4 blocks keyboard focus on descendants when any ancestor
        // has `can-focus = false`. Regular rows keep `can-focus = false` so
        // there is no unwanted focus ring; only the row holding an entry
        // allows focus.
        list.set_can_focus(true);
        let list_scroller = ui::scroller(&list);
        screen.content.append(&ui::fade_top(&list_scroller));

        let page = Rc::new(Self {
            widget: screen.root.clone(),
            screen,
            list,
            list_scroller,
            entry: RefCell::new(None),
            mode: Cell::new(EntryMode::None),
            rename_target: RefCell::new(None),
            current_dir: RefCell::new(PathBuf::new()),
            entries: RefCell::new(Vec::new()),
            rows: RefCell::new(Vec::new()),
            query: RefCell::new(String::new()),
            move_source: RefCell::new(None),
            move_dirs: RefCell::new(Vec::new()),
            cards: RefCell::new(Vec::new()),
            card: Cell::new(0),
            on_cards: Cell::new(true),
            shown: Cell::new(false),
            status_generation: Cell::new(0),
            store,
            editor,
            stack,
        });
        page.install();
        page.update_status();
        page.refresh();
        page
    }

    fn install(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(page) = weak.upgrade() {
                page.activate_index(row.index());
            }
        });

        let weak = Rc::downgrade(self);
        self.list.connect_row_selected(move |_, row| {
            if let (Some(page), Some(row)) = (weak.upgrade(), row) {
                page.on_cards
                    .set(row.index() == 0 && !page.cards.borrow().is_empty());
                page.mark_card();
            }
        });

        // Refresh whenever the screen is shown, so changes made elsewhere are
        // visible without a separate notification path.
        let weak = Rc::downgrade(self);
        self.widget.connect_map(move |_| {
            if let Some(page) = weak.upgrade() {
                page.card.set(0);
                // A new file has its name when the writer looks for it here.
                page.editor.maybe_name_untitled(true);
                page.refresh();
                if !page.shown.replace(true)
                    && page.query.borrow().is_empty()
                    && matches!(page.mode.get(), EntryMode::None | EntryMode::Move)
                {
                    page.select_first();
                }
                if !matches!(page.mode.get(), EntryMode::Rename | EntryMode::NewFolder) {
                    page.screen.focus_page();
                }
            }
        });
    }

    /// A delete or conflict card is open; the command palette waits for it.
    pub(crate) fn is_dialog_open(&self) -> bool {
        self.screen.is_dialog_open()
    }

    #[cfg(test)]
    pub(crate) fn query(&self) -> String {
        self.query.borrow().clone()
    }

    #[cfg(test)]
    pub(crate) fn is_move_mode(&self) -> bool {
        self.mode.get() == EntryMode::Move
    }

    pub(crate) fn handle_key(
        self: &Rc<Self>,
        keyval: gdk::Key,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        if self.screen.is_dialog_open() {
            return self.screen.dialog_key(keyval, state);
        }

        match self.mode.get() {
            EntryMode::Rename | EntryMode::NewFolder => {
                return match keyval {
                    gdk::Key::Escape => {
                        self.cancel_entry();
                        glib::Propagation::Stop
                    }
                    gdk::Key::Return | gdk::Key::KP_Enter => {
                        self.commit_entry();
                        glib::Propagation::Stop
                    }
                    gdk::Key::Tab | gdk::Key::ISO_Left_Tab | gdk::Key::KP_Tab => {
                        glib::Propagation::Stop
                    }
                    _ => glib::Propagation::Proceed,
                };
            }
            EntryMode::Move => return self.handle_move_key(keyval, state),
            EntryMode::None => {}
        }

        let control = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let key = keyval.to_lower();

        if control && key == gdk::Key::n {
            if shift {
                self.start_new_folder();
            } else {
                self.new_file();
            }
            return glib::Propagation::Stop;
        }
        if control && key == gdk::Key::o {
            self.show_editor();
            return glib::Propagation::Stop;
        }
        if control && key == gdk::Key::t {
            self.stack.set_visible_child_name("trash");
            return glib::Propagation::Stop;
        }

        match keyval {
            gdk::Key::Escape => {
                // One step back, the one the top of the screen names: out of
                // the search, out of the folder, then to the text.
                if !self.query.borrow().is_empty() {
                    self.clear_query();
                } else if !self.go_up() {
                    self.show_editor();
                }
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                self.activate_selected();
                glib::Propagation::Stop
            }
            gdk::Key::Delete => {
                self.confirm_delete();
                glib::Propagation::Stop
            }
            gdk::Key::F2 => {
                self.start_rename();
                glib::Propagation::Stop
            }
            gdk::Key::BackSpace => {
                if !self.pop_query() {
                    self.go_up();
                }
                glib::Propagation::Stop
            }
            gdk::Key::Up => {
                self.move_selection(-1);
                glib::Propagation::Stop
            }
            gdk::Key::Down => {
                self.move_selection(1);
                glib::Propagation::Stop
            }
            gdk::Key::Left | gdk::Key::Right => {
                if self.on_cards.get() {
                    let delta = if keyval == gdk::Key::Left { -1 } else { 1 };
                    self.select_card(self.card.get() as i32 + delta);
                }
                glib::Propagation::Stop
            }
            gdk::Key::Home => {
                self.card.set(0);
                self.select_first();
                glib::Propagation::Stop
            }
            gdk::Key::End => {
                self.select_last();
                glib::Propagation::Stop
            }
            _ => {
                // Plain letters search; Shift+M moves only when no search query
                // is active, so typing a capital M inside a query still searches.
                if !control
                    && !state
                        .intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK)
                    && shift
                    && key == gdk::Key::m
                    && self.query.borrow().is_empty()
                {
                    self.start_move();
                    return glib::Propagation::Stop;
                }
                if let Some(character) = typed_character(keyval, state) {
                    self.push_query(character);
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        }
    }

    /// Move mode has no search and no rename: it is a short choice of folders.
    fn handle_move_key(
        self: &Rc<Self>,
        keyval: gdk::Key,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        let control = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        if control && shift && keyval.to_lower() == gdk::Key::n {
            self.start_move_new_folder();
            return glib::Propagation::Stop;
        }
        match keyval {
            gdk::Key::Escape => self.cancel_move(),
            gdk::Key::Return | gdk::Key::KP_Enter => self.activate_selected(),
            gdk::Key::Up => self.move_selection(-1),
            gdk::Key::Down => self.move_selection(1),
            gdk::Key::Home => self.select_first(),
            gdk::Key::End => self.select_last(),
            _ => {}
        }
        glib::Propagation::Stop
    }

    fn push_query(self: &Rc<Self>, character: char) {
        if self.query.borrow().is_empty() && character.is_whitespace() {
            return;
        }
        {
            let mut query = self.query.borrow_mut();
            if query.chars().count() >= 80 {
                return;
            }
            query.push(character);
        }
        self.refresh_first();
    }

    /// Returns false when there was nothing to erase, so Backspace can go up a
    /// folder instead. Esc clears the query first and leaves on the next press.
    fn pop_query(self: &Rc<Self>) -> bool {
        {
            let mut query = self.query.borrow_mut();
            if query.pop().is_none() {
                return false;
            }
        }
        self.refresh_first();
        true
    }

    fn clear_query(self: &Rc<Self>) {
        self.query.borrow_mut().clear();
        self.refresh_first();
    }

    fn move_selection(&self, delta: i32) {
        let current = self
            .list
            .selected_row()
            .map(|row| row.index())
            .unwrap_or(-1);
        let next = {
            let rows = self.rows.borrow();
            let count = rows.len() as i32;
            let mut index = current;
            loop {
                index += delta;
                if index < 0 || index >= count {
                    break None;
                }
                if rows[index as usize].is_some() {
                    break Some(index);
                }
            }
        };
        if let Some(index) = next {
            self.select_index(index);
        }
    }

    /// Choose one of the recent pages; past either end nothing moves.
    fn select_card(&self, index: i32) {
        let target = {
            let cards = self.cards.borrow();
            let Some((rel, _)) = usize::try_from(index)
                .ok()
                .and_then(|index| cards.get(index))
            else {
                return;
            };
            Some(Target::Document(rel.clone()))
        };
        self.card.set(index as usize);
        if let Some(row) = self.rows.borrow_mut().first_mut() {
            *row = target;
        }
        self.mark_card();
    }

    /// Draw the ring around the chosen page while the cursor is on the pages.
    fn mark_card(&self) {
        for (index, (_, card)) in self.cards.borrow().iter().enumerate() {
            if self.on_cards.get() && index == self.card.get() {
                card.add_css_class("chosen");
            } else {
                card.remove_css_class("chosen");
            }
        }
    }

    fn select_first(&self) {
        let first = self.rows.borrow().iter().position(Option::is_some);
        if let Some(index) = first {
            self.select_index(index as i32);
        }
    }

    fn select_last(&self) {
        let last = self.rows.borrow().iter().rposition(Option::is_some);
        if let Some(index) = last {
            self.select_index(index as i32);
        }
    }

    fn select_index(&self, index: i32) {
        let count = self.list.observe_children().n_items() as i32;
        if count == 0 {
            return;
        }
        let index = index.clamp(0, count - 1);
        if self
            .rows
            .borrow()
            .get(index as usize)
            .is_none_or(|target| target.is_none())
        {
            return;
        }
        if let Some(row) = self.list.row_at_index(index) {
            self.list.select_row(Some(&row));
            self.scroll_to_row(&row);
        }
    }

    fn scroll_to_row(&self, row: &gtk::ListBoxRow) {
        ui::scroll_to_row(&self.list_scroller, &self.list, row);
    }

    fn select_rel(&self, rel: &Path) {
        if let Some(index) = self.index_of(rel) {
            self.select_index(index as i32);
        }
    }

    /// The row that shows `rel`. When it is a page and a row, the one on the
    /// side where the cursor already is.
    fn index_of(&self, rel: &Path) -> Option<usize> {
        let card = self.cards.borrow().iter().position(|(path, _)| path == rel);
        let pages = usize::from(!self.cards.borrow().is_empty());
        let row = self
            .rows
            .borrow()
            .iter()
            .skip(pages)
            .position(|target| target_path(target) == Some(rel))
            .map(|index| index + pages);
        match (card, row) {
            (Some(card), row) if self.on_cards.get() || row.is_none() => {
                self.select_card(card as i32);
                Some(0)
            }
            (_, row) => row,
        }
    }

    fn selected_target(&self) -> Option<Target> {
        let index = self.list.selected_row()?.index().max(0) as usize;
        self.rows.borrow().get(index).cloned().flatten()
    }

    fn show_editor(&self) {
        self.stack.set_visible_child_name("editor");
        self.editor.focus_editor();
    }

    fn refresh(self: &Rc<Self>) {
        let previous = self
            .selected_target()
            .and_then(|target| target_path(&Some(target)).map(Path::to_path_buf));
        self.reload(previous);
    }

    /// Rebuild after a query edit: the first and best match is selected, not
    /// whichever row happened to be selected under the old query.
    fn refresh_first(self: &Rc<Self>) {
        self.reload(None);
    }

    fn reload(self: &Rc<Self>, keep: Option<PathBuf>) {
        self.editor.finish_rename();
        let dir = self.current_dir.borrow().clone();
        match self.store.list(&dir) {
            Ok(entries) => {
                self.entries.replace(entries);
                self.update_status();
                self.sync_hints();
                self.rebuild(keep);
            }
            Err(error) => {
                self.flash_error(trf("files.cannot_list", &[("error", &error.to_string())]))
            }
        }
    }

    /// The title says where the writer is and what is asked: "Your writing", the
    /// open folder, the search, or where a file goes. The way back names the
    /// step Esc takes.
    fn sync_title(&self) {
        let dir = self.current_dir.borrow();
        let name = |dir: &Path| {
            dir.file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| tr("files.title").to_owned())
        };
        let query = self.query.borrow().trim().to_string();
        let task = if let Some(source) = self.move_source.borrow().as_deref() {
            let name = source
                .file_name()
                .map(|name| display_name(&name.to_string_lossy()))
                .unwrap_or_default();
            let key = if self.mode.get() == EntryMode::NewFolder {
                "files.new_folder_for"
            } else {
                "files.move_to"
            };
            Some(trf(key, &[("name", &name)]))
        } else if !query.is_empty() {
            Some(trf("files.search", &[("query", &query)]))
        } else {
            None
        };
        if let Some(task) = task {
            self.screen.set_title(&task);
            self.screen.set_back(Some(&name(&dir)));
            return;
        }
        self.screen.set_title(&name(&dir));
        match dir.parent() {
            Some(parent) => self.screen.set_back(Some(&name(parent))),
            None => self.screen.set_back(None),
        }
    }

    /// Say the title again and take a passing message away.
    fn update_status(&self) {
        self.sync_title();
        self.screen.set_status("");
    }

    fn sync_hints(&self) {
        let hints: &[(&str, &str)] = match self.mode.get() {
            EntryMode::Move => &MOVE_HINTS,
            EntryMode::Rename => &RENAME_HINTS,
            EntryMode::NewFolder => &FOLDER_HINTS,
            EntryMode::None => &HINTS,
        };
        self.screen.set_hints(hints);
    }

    /// Draw the list. In rename mode the selected row itself becomes a field,
    /// so the name is edited where the writer sees it.
    fn rebuild(self: &Rc<Self>, keep: Option<PathBuf>) {
        let on_cards = self.on_cards.get();
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.rows.borrow_mut().clear();
        self.cards.borrow_mut().clear();
        self.on_cards.set(on_cards);
        *self.entry.borrow_mut() = None;

        let mode = self.mode.get();
        let query = self.query.borrow().trim().to_string();
        let entries = self.entries.borrow().clone();
        let moving_folder = mode == EntryMode::NewFolder && self.move_source.borrow().is_some();

        if mode == EntryMode::NewFolder {
            let row = self.row_shell();
            row.set_can_focus(true);
            let field = self.make_entry("", Some(tr("files.folder_name")));
            row.set_child(Some(&field));
            self.push_row(row, Some(Target::NewFolder));
            *self.entry.borrow_mut() = Some(field);
        }

        if mode == EntryMode::Move {
            self.build_move_rows(true);
        } else if moving_folder {
            self.build_move_rows(false);
        } else if !query.is_empty() {
            self.build_search_rows(&query);
        } else {
            self.build_normal_rows(&entries);
        }

        let selected = if mode == EntryMode::NewFolder {
            Some(0)
        } else {
            self.selection_index(mode, keep.as_deref())
        };
        if let Some(index) = selected {
            ui::select(&self.list, index);
            if let Some(row) = self.list.row_at_index(index as i32) {
                self.scroll_to_row(&row);
            }
        }

        if let Some(field) = self.entry.borrow().clone() {
            if field.grab_focus() {
                field.select_region(0, -1);
            } else {
                let page_weak = Rc::downgrade(self);
                field.connect_map(move |entry| {
                    let Some(page) = page_weak.upgrade() else {
                        return;
                    };
                    if page.entry.borrow().as_ref() != Some(entry) {
                        return;
                    }
                    entry.grab_focus();
                    entry.select_region(0, -1);
                    let entry_idle = entry.clone();
                    let page_idle = Rc::downgrade(&page);
                    glib::idle_add_local_once(move || {
                        if let Some(page) = page_idle.upgrade() {
                            if page.entry.borrow().as_ref() == Some(&entry_idle)
                                && entry_idle.is_mapped()
                                && !ui::entry_has_focus(&entry_idle)
                            {
                                entry_idle.grab_focus();
                                entry_idle.select_region(0, -1);
                            }
                        }
                    });
                });
            }
        } else {
            self.screen.focus_page();
        }
    }

    fn selection_index(&self, mode: EntryMode, keep: Option<&Path>) -> Option<usize> {
        let target = if mode == EntryMode::Rename {
            self.rename_target.borrow().clone()
        } else {
            keep.map(Path::to_path_buf)
        };
        if let Some(target) = target {
            if let Some(index) = self.index_of(&target) {
                return Some(index);
            }
        }
        self.rows.borrow().iter().position(Option::is_some)
    }

    fn build_normal_rows(self: &Rc<Self>, entries: &[Entry]) {
        // A folder shows what is in it, and nothing else.
        if self.current_dir.borrow().as_os_str().is_empty() {
            let mut recent = self.store.recent_files();
            recent.truncate(CARD_LIMIT);
            if !recent.is_empty() {
                self.push_cards(&recent);
                self.push_header(tr("files.all"));
            }
        }
        for entry in entries {
            if entry.is_dir {
                self.push_folder(entry);
            } else {
                self.push_document(&entry.rel, Some(entry.modified));
            }
        }
        if entries.is_empty() {
            self.push_state(tr("files.empty"), tr("files.empty_detail"));
        }
    }

    fn build_search_rows(self: &Rc<Self>, query: &str) {
        let mut documents = Vec::new();
        collect_documents(&self.store, Path::new(""), &mut documents);
        let mut hits: Vec<(PathBuf, i64)> = documents
            .into_iter()
            .filter_map(|rel| {
                let name = rel.file_name()?.to_string_lossy().to_string();
                // The full name includes the conflict suffix, so typing
                // "conflict" finds a copy even though the row shows its base.
                let key = display_name(&name);
                fuzzy_score(&key, query).map(|score| (rel, score))
            })
            .collect();
        hits.sort_by(|(left_path, left_score), (right_path, right_score)| {
            left_score.cmp(right_score).then_with(|| {
                left_path
                    .to_string_lossy()
                    .to_lowercase()
                    .cmp(&right_path.to_string_lossy().to_lowercase())
            })
        });
        if hits.is_empty() {
            self.push_state(
                &trf("files.no_match", &[("query", query)]),
                tr("files.clear_search"),
            );
            return;
        }
        for (rel, _) in hits {
            self.push_document(&rel, None);
        }
    }

    fn build_move_rows(self: &Rc<Self>, include_new_folder: bool) {
        let dirs = self.move_dirs.borrow().clone();
        for dir in dirs {
            let (row, _) = self.make_destination_row(&dir);
            self.push_row(row, Some(Target::Folder(dir)));
        }
        if !include_new_folder {
            return;
        }
        let row = self.row_shell();
        let label = gtk::Label::new(Some(tr("files.new_folder")));
        label.set_xalign(0.0);
        label.add_css_class("file-name");
        label.set_hexpand(true);
        label.set_ellipsize(pango::EllipsizeMode::End);
        row.set_child(Some(&label));
        self.push_row(row, Some(Target::NewFolder));
    }

    /// The last documents side by side, as the pages they are.
    fn push_cards(self: &Rc<Self>, recent: &[PathBuf]) {
        let strip = gtk::Box::new(gtk::Orientation::Horizontal, CARD_GAP);
        strip.set_halign(gtk::Align::Start);
        strip.set_margin_start(14);
        strip.set_margin_bottom(6);
        let mut cards = Vec::new();
        let mut renaming = false;
        for (index, rel) in recent.iter().enumerate() {
            let card = self.make_card(index, rel, &mut renaming);
            strip.append(&card);
            cards.push((rel.clone(), card));
        }
        self.card.set(self.card.get().min(cards.len() - 1));
        let chosen = cards[self.card.get()].0.clone();
        *self.cards.borrow_mut() = cards;
        let row = gtk::ListBoxRow::new();
        row.set_can_focus(renaming);
        row.add_css_class("quiet-row");
        row.set_child(Some(&strip));
        self.push_row(row, Some(Target::Document(chosen)));
    }

    /// One page: the document's first lines on paper, its name and its day
    /// under it.
    fn make_card(self: &Rc<Self>, index: usize, rel: &Path, renaming: &mut bool) -> gtk::Box {
        let path = self.store.root().join(rel);
        // The open document shows what the writer sees, saved or not.
        let preview = match self.editor.opening_of(rel) {
            Some(text) => paper::preview(&text),
            None => paper::read(&path),
        };

        let text = gtk::Box::new(gtk::Orientation::Vertical, 6);
        text.add_css_class("paper-text");
        for (words, class) in [
            (&preview.heading, "paper-heading"),
            (&preview.body, "paper-body"),
        ] {
            if words.is_empty() {
                continue;
            }
            let label = gtk::Label::new(Some(words));
            label.set_xalign(0.0);
            label.set_wrap(true);
            label.set_wrap_mode(pango::WrapMode::WordChar);
            label.add_css_class(class);
            text.append(&label);
        }
        // The text goes on past the edge, like a page: the window cuts it and
        // a short fade softens the cut.
        let window = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::External)
            .vscrollbar_policy(gtk::PolicyType::External)
            .propagate_natural_width(false)
            .propagate_natural_height(false)
            .hexpand(true)
            .vexpand(true)
            .can_focus(false)
            .can_target(false)
            .child(&text)
            .build();
        let fade = gtk::Box::new(gtk::Orientation::Vertical, 0);
        fade.add_css_class("paper-fade");
        fade.set_valign(gtk::Align::End);
        fade.set_height_request(44);
        fade.set_can_target(false);
        let sheet = gtk::Overlay::new();
        sheet.add_css_class("paper");
        sheet.set_overflow(gtk::Overflow::Hidden);
        sheet.set_size_request(CARD_WIDTH, PAPER_HEIGHT);
        sheet.set_child(Some(&window));
        sheet.add_overlay(&fade);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("card");
        card.set_width_request(CARD_WIDTH);
        card.set_hexpand(false);
        card.append(&sheet);

        let (name, conflict) = shown_name(rel);
        if self.on_cards.get() && self.is_renaming(rel) {
            *renaming = true;
            let field = self.make_entry(&editable_name(rel), None);
            field.set_width_chars(8);
            field.set_margin_top(10);
            card.append(&field);
            *self.entry.borrow_mut() = Some(field);
        } else {
            let label = gtk::Label::new(Some(&name));
            label.set_xalign(0.0);
            label.set_max_width_chars(8);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.add_css_class("card-name");
            label.set_margin_top(12);
            card.append(&label);
        }
        let day = path
            .metadata()
            .and_then(|metadata| metadata.modified())
            .map(ui::format_day)
            .unwrap_or_default();
        let note = match rel.parent().map(folder_label) {
            _ if conflict => tr("files.conflict").to_owned(),
            Some(folder) if !folder.is_empty() => format!("{folder} · {day}"),
            _ => day,
        };
        let note_label = gtk::Label::new(Some(&note));
        note_label.set_xalign(0.0);
        note_label.set_max_width_chars(8);
        note_label.set_ellipsize(pango::EllipsizeMode::End);
        note_label.add_css_class("card-note");
        card.append(&note_label);

        let weak = Rc::downgrade(self);
        let click = gtk::GestureClick::new();
        click.connect_pressed(move |_, _, _, _| {
            if let Some(page) = weak.upgrade() {
                page.select_card(index as i32);
            }
        });
        card.add_controller(click);
        card
    }

    fn push_header(self: &Rc<Self>, text: &str) {
        self.push_row(ui::group_row(text), None);
    }

    /// An empty list is a state, not a sentence in a row: one headline and one
    /// small detail line, the same shape the finished Export uses. It sits on
    /// the page's own left edge, like the title above it.
    fn push_state(self: &Rc<Self>, headline: &str, detail: &str) {
        let state = ui::State::new();
        state.set(headline, &[detail], false);
        let row = gtk::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_can_focus(false);
        state.widget.set_margin_start(14);
        state.widget.set_margin_bottom(10);
        row.add_css_class("quiet-row");
        row.set_child(Some(&state.widget));
        self.push_row(row, None);
    }

    /// A document's row: in a folder it ends with the day it was last changed,
    /// in a search with the folder it is in.
    fn push_document(self: &Rc<Self>, rel: &Path, modified: Option<SystemTime>) {
        let (row, field) = self.make_document_row(rel, modified);
        if let Some(field) = field {
            *self.entry.borrow_mut() = Some(field);
        }
        self.push_row(row, Some(Target::Document(rel.to_path_buf())));
    }

    fn push_folder(self: &Rc<Self>, entry: &Entry) {
        let rel = &entry.rel;
        let (row, field) = self.make_folder_row(rel, &entry.name);
        if let Some(field) = field {
            *self.entry.borrow_mut() = Some(field);
        }
        self.push_row(row, Some(Target::Folder(rel.clone())));
    }

    fn push_row(self: &Rc<Self>, row: gtk::ListBoxRow, target: Option<Target>) {
        self.rows.borrow_mut().push(target);
        self.list.append(&row);
    }

    fn row_shell(&self) -> gtk::ListBoxRow {
        let row = gtk::ListBoxRow::new();
        row.set_can_focus(false);
        row.add_css_class("ui-row");
        row.add_css_class("file-row");
        row
    }

    fn is_renaming(&self, rel: &Path) -> bool {
        self.mode.get() == EntryMode::Rename && self.rename_target.borrow().as_deref() == Some(rel)
    }

    fn make_document_row(
        self: &Rc<Self>,
        rel: &Path,
        modified: Option<SystemTime>,
    ) -> (gtk::ListBoxRow, Option<gtk::Entry>) {
        let (shown, conflict) = shown_name(rel);
        let row = self.row_shell();
        if !self.on_cards.get() && self.is_renaming(rel) {
            row.set_can_focus(true);
            let field = self.make_entry(&editable_name(rel), None);
            row.set_child(Some(&field));
            return (row, Some(field));
        }

        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&icon(Icon::Document, 18));
        let label = gtk::Label::new(Some(&shown));
        label.set_xalign(0.0);
        label.set_hexpand(true);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.add_css_class("file-name");
        line.append(&label);
        if conflict {
            let tag = gtk::Label::new(Some(tr("files.conflict")));
            tag.set_valign(gtk::Align::Center);
            tag.add_css_class("conflict-tag");
            line.append(&tag);
        }
        let note = match modified {
            Some(modified) => ui::format_day(modified),
            None => rel.parent().map(folder_label).unwrap_or_default(),
        };
        if !note.is_empty() {
            let label = gtk::Label::new(Some(&note));
            label.set_xalign(1.0);
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.add_css_class("row-note");
            line.append(&label);
        }
        row.set_child(Some(&line));
        (row, None)
    }

    fn make_folder_row(
        self: &Rc<Self>,
        rel: &Path,
        name: &str,
    ) -> (gtk::ListBoxRow, Option<gtk::Entry>) {
        let row = self.row_shell();
        if self.is_renaming(rel) {
            row.set_can_focus(true);
            let field = self.make_entry(name, None);
            row.set_child(Some(&field));
            return (row, Some(field));
        }
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&icon(Icon::Folder, 18));
        let label = gtk::Label::new(Some(name));
        label.set_xalign(0.0);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.add_css_class("folder-name");
        line.append(&label);
        let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        spacer.set_hexpand(true);
        line.append(&spacer);
        line.append(&ui::row_arrow());
        row.set_child(Some(&line));
        (row, None)
    }

    fn make_destination_row(self: &Rc<Self>, dir: &Path) -> (gtk::ListBoxRow, Option<gtk::Entry>) {
        let row = self.row_shell();
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&icon(Icon::Folder, 18));
        let name = if dir.as_os_str().is_empty() {
            tr("files.writing").to_owned()
        } else {
            dir.file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default()
        };
        let label = gtk::Label::new(Some(&name));
        label.set_xalign(0.0);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.add_css_class("folder-name");
        line.append(&label);
        let note_text = match dir.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => folder_label(parent),
            _ if dir.as_os_str().is_empty() => tr("files.top_level").to_owned(),
            _ => String::new(),
        };
        let note = gtk::Label::new(Some(&note_text));
        note.set_xalign(0.0);
        note.set_hexpand(true);
        note.set_ellipsize(pango::EllipsizeMode::End);
        note.add_css_class("row-note");
        line.append(&note);
        row.set_child(Some(&line));
        (row, None)
    }

    fn make_entry(self: &Rc<Self>, text: &str, placeholder: Option<&str>) -> gtk::Entry {
        let entry = gtk::Entry::new();
        entry.set_text(text);
        entry.set_placeholder_text(placeholder);
        entry.set_hexpand(true);
        entry.add_css_class("renaming");
        let weak = Rc::downgrade(self);
        entry.connect_activate(move |_| {
            if let Some(page) = weak.upgrade() {
                page.commit_entry();
            }
        });
        entry
    }

    fn activate_selected(self: &Rc<Self>) {
        if let Some(row) = self.list.selected_row() {
            self.activate_index(row.index());
        }
    }

    fn activate_index(self: &Rc<Self>, index: i32) {
        // While a name is being edited, a stray double click must not leave
        // the screen or open a folder behind the entry.
        if matches!(self.mode.get(), EntryMode::Rename | EntryMode::NewFolder) {
            return;
        }
        let target = self
            .rows
            .borrow()
            .get(index.max(0) as usize)
            .cloned()
            .flatten();
        let Some(target) = target else {
            return;
        };
        match target {
            Target::Document(rel) => self.open_document(&rel),
            Target::Folder(rel) => {
                if self.mode.get() == EntryMode::Move {
                    self.move_selected_to(&rel);
                } else {
                    *self.current_dir.borrow_mut() = rel;
                    self.refresh_first();
                }
            }
            Target::NewFolder => {
                if self.mode.get() == EntryMode::Move {
                    self.start_move_new_folder();
                } else {
                    self.start_new_folder();
                }
            }
        }
    }

    fn open_document(self: &Rc<Self>, rel: &Path) {
        let name = rel
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        if !is_document_name(&name) {
            return;
        }
        if files_conflict::parse(&name).is_some() {
            self.ask_conflict(rel);
            return;
        }
        if let Err(error) = self.editor.open_rel(rel) {
            self.flash_error(error);
            return;
        }
        self.show_editor();
    }

    /// Out of the open folder. False at the top, where there is no way up.
    fn go_up(self: &Rc<Self>) -> bool {
        let child = self.current_dir.borrow().clone();
        let Some(parent) = child.parent().map(Path::to_path_buf) else {
            return false;
        };
        *self.current_dir.borrow_mut() = parent;
        // The folder that was open stays selected in its parent.
        self.reload(Some(child));
        true
    }

    fn new_file(self: &Rc<Self>) {
        let dir = match self.selected_target() {
            Some(Target::Folder(rel)) => rel,
            Some(Target::Document(rel)) => rel
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(PathBuf::new),
            _ => self.current_dir.borrow().clone(),
        };
        match self.editor.create_new_file_in(&dir) {
            Ok(()) => self.show_editor(),
            Err(error) => self.flash_error(error),
        }
    }

    fn start_new_folder(self: &Rc<Self>) {
        self.query.borrow_mut().clear();
        *self.move_source.borrow_mut() = None;
        self.mode.set(EntryMode::NewFolder);
        *self.rename_target.borrow_mut() = None;
        self.sync_hints();
        self.reload(None);
    }

    fn start_rename(self: &Rc<Self>) {
        let Some(target) = self.selected_target() else {
            return;
        };
        let rel = match target {
            Target::Document(rel) | Target::Folder(rel) => rel,
            Target::NewFolder => return,
        };
        self.mode.set(EntryMode::Rename);
        *self.rename_target.borrow_mut() = Some(rel.clone());
        self.sync_hints();
        self.rebuild(Some(rel));
    }

    fn cancel_entry(self: &Rc<Self>) {
        let mode = self.mode.get();
        let keep = self.rename_target.borrow().clone();
        if mode == EntryMode::NewFolder && self.move_source.borrow().is_some() {
            self.finish_entry();
            self.mode.set(EntryMode::Move);
            self.sync_hints();
            self.update_status();
            self.rebuild(None);
            return;
        }
        self.finish_entry();
        self.sync_hints();
        self.update_status();
        if mode == EntryMode::Rename {
            self.rebuild(keep);
        } else {
            self.refresh();
        }
    }

    fn commit_entry(self: &Rc<Self>) {
        let Some(field) = self.entry.borrow().clone() else {
            return;
        };
        let name = match validate_entry_name(&field.text()) {
            Ok(name) => name,
            Err(message) => {
                self.flash_error(tr(message));
                return;
            }
        };

        match self.mode.get() {
            EntryMode::None | EntryMode::Move => {}
            EntryMode::NewFolder => {
                let rel = self.current_dir.borrow().join(&name);
                match self.store.create_dir(&rel) {
                    Ok(()) => {
                        let moving = self.move_source.borrow().clone();
                        self.finish_entry();
                        self.sync_hints();
                        if let Some(source) = moving {
                            if !self.move_document(&source, &rel) {
                                self.mode.set(EntryMode::Move);
                                self.sync_hints();
                                self.update_status();
                                self.rebuild(None);
                            }
                        } else {
                            self.refresh();
                            self.select_rel(&rel);
                        }
                    }
                    Err(error) => self.flash_error(trf(
                        "files.cannot_create_folder",
                        &[("error", &error.to_string())],
                    )),
                }
            }
            EntryMode::Rename => {
                let Some(source) = self.rename_target.borrow().clone() else {
                    return;
                };
                let source_is_file = self.store.root().join(&source).is_file();
                let new_name = ensure_document_extension(name, &source, source_is_file);
                let target = source
                    .parent()
                    .map_or_else(|| PathBuf::from(&new_name), |parent| parent.join(&new_name));
                if target == source {
                    self.finish_entry();
                    self.sync_hints();
                    self.rebuild(Some(target));
                    return;
                }

                let reopen = match self.editor.close_if_affected(&source) {
                    Ok(reopen) => reopen,
                    Err(error) => {
                        self.flash_error(error);
                        return;
                    }
                };
                match self.store.rename(&source, &target) {
                    Ok(()) => {
                        self.finish_entry();
                        self.sync_hints();
                        self.refresh();
                        self.select_rel(&target);
                        if let Some(old) = reopen {
                            let moved = moved_path(&old, &source, &target);
                            if let Err(error) = self.editor.open_rel(&moved) {
                                eprintln!("carrel: cannot reopen {}: {error}", moved.display());
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(old) = reopen {
                            let _ = self.editor.open_rel(&old);
                        }
                        self.flash_error(trf(
                            "files.cannot_rename",
                            &[("error", &error.to_string())],
                        ));
                    }
                }
            }
        }
    }

    fn finish_entry(&self) {
        self.mode.set(EntryMode::None);
        *self.rename_target.borrow_mut() = None;
        *self.entry.borrow_mut() = None;
    }

    fn confirm_delete(self: &Rc<Self>) {
        let Some(target) = self.selected_target() else {
            return;
        };
        let (rel, is_dir) = match target {
            Target::Document(rel) => (rel, false),
            Target::Folder(rel) => (rel, true),
            Target::NewFolder => return,
        };
        let name = rel
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let conflict = files_conflict::parse(&name);
        let title = match &conflict {
            Some(copy) => trf("files.delete_copy", &[("name", &copy.base)]),
            None => trf("files.delete_named", &[("name", &display_name(&name))]),
        };
        let sentence = if is_dir {
            tr("files.delete_folder_text")
        } else if conflict.is_some() {
            tr("files.delete_copy_text")
        } else {
            tr("files.delete_text")
        };
        let weak = Rc::downgrade(self);
        self.screen
            .ask(&title, sentence, tr("button.delete"), move || {
                if let Some(page) = weak.upgrade() {
                    page.delete_rel(&rel);
                }
            });
    }

    fn delete_rel(self: &Rc<Self>, rel: &Path) {
        let neighbor = self.neighbor_after(rel);
        let affected = match self.editor.close_if_affected(rel) {
            Ok(affected) => affected,
            Err(error) => {
                self.flash_error(error);
                return;
            }
        };
        match self.store.delete(rel) {
            Ok(()) => {
                self.refresh();
                if let Some(neighbor) = neighbor {
                    self.select_rel(&neighbor);
                }
                if affected.is_some() {
                    if let Err(error) = self.editor.open_last_or_new() {
                        eprintln!("carrel: cannot open another file: {error}");
                    }
                }
            }
            Err(error) => {
                if let Some(old) = &affected {
                    let _ = self.editor.open_rel(old);
                }
                self.flash_error(trf("files.cannot_delete", &[("error", &error.to_string())]))
            }
        }
    }

    /// The row that takes the deleted row's place: the next entry in the same
    /// folder, else the previous one. `None` when the row was elsewhere.
    fn neighbor_after(&self, rel: &Path) -> Option<PathBuf> {
        let entries = self.entries.borrow();
        let index = entries
            .iter()
            .position(|entry| entry.rel.as_path() == rel)?;
        entries
            .get(index + 1)
            .or_else(|| index.checked_sub(1).and_then(|index| entries.get(index)))
            .map(|entry| entry.rel.clone())
    }

    /// The short list of places the selected document can go. Its current
    /// folder is not offered: moving a file to where it already is is not a
    /// choice worth a row.
    fn start_move(self: &Rc<Self>) {
        let Some(Target::Document(source)) = self.selected_target() else {
            self.flash_message(tr("files.choose_to_move"));
            return;
        };
        let parent = source
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(PathBuf::new);
        let mut dirs = vec![PathBuf::new()];
        collect_dirs(&self.store, Path::new(""), &mut dirs);
        dirs.retain(|dir| dir != &parent);
        self.move_dirs.replace(dirs);
        *self.move_source.borrow_mut() = Some(source);
        self.mode.set(EntryMode::Move);
        self.sync_hints();
        self.update_status();
        self.rebuild(None);
    }

    fn start_move_new_folder(self: &Rc<Self>) {
        self.mode.set(EntryMode::NewFolder);
        self.sync_hints();
        self.update_status();
        self.rebuild(None);
    }

    fn cancel_move(self: &Rc<Self>) {
        *self.move_source.borrow_mut() = None;
        self.mode.set(EntryMode::None);
        self.sync_hints();
        self.update_status();
        self.refresh();
    }

    fn move_selected_to(self: &Rc<Self>, dest_dir: &Path) {
        let Some(source) = self.move_source.borrow().clone() else {
            return;
        };
        if !self.move_document(&source, dest_dir) {
            self.rebuild(None);
        }
    }

    /// Move a document and reopen it if the editor was showing it. Returns
    /// false and shows the reason when the move failed.
    fn move_document(self: &Rc<Self>, source: &Path, dest_dir: &Path) -> bool {
        let Some(file_name) = source.file_name().map(PathBuf::from) else {
            return false;
        };
        let target = dest_dir.join(file_name);
        if target == source {
            return true;
        }
        let reopen = match self.editor.close_if_affected(source) {
            Ok(reopen) => reopen,
            Err(error) => {
                self.flash_error(error);
                return false;
            }
        };
        match self.store.rename(source, &target) {
            Ok(()) => {
                *self.move_source.borrow_mut() = None;
                self.mode.set(EntryMode::None);
                self.sync_hints();
                self.update_status();
                self.refresh();
                self.select_rel(&target);
                if let Some(old) = reopen {
                    let moved = moved_path(&old, source, &target);
                    if let Err(error) = self.editor.open_rel(&moved) {
                        eprintln!("carrel: cannot reopen {}: {error}", moved.display());
                    }
                }
                true
            }
            Err(error) => {
                if let Some(old) = reopen {
                    let _ = self.editor.open_rel(&old);
                }
                self.flash_error(trf("files.cannot_move", &[("error", &error.to_string())]));
                false
            }
        }
    }

    /// A conflict copy is never opened as a normal document: Enter offers the
    /// three ways out, and Esc leaves both files alone.
    fn ask_conflict(self: &Rc<Self>, rel: &Path) {
        let name = rel
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let Some(copy) = files_conflict::parse(&name) else {
            return;
        };
        let Some(original) = files_conflict::original_rel(rel) else {
            return;
        };
        let source = if copy.source.trim().is_empty() {
            tr("files.another_device").to_owned()
        } else {
            copy.source.clone()
        };
        let title = trf("files.two_versions", &[("name", &copy.base)]);
        let sentence = trf("files.two_versions_text", &[("source", &source)]);
        let weak = Rc::downgrade(self);
        let rel = rel.to_path_buf();
        self.screen.ask_choices(
            &title,
            &sentence,
            &[
                tr("button.keep_mine"),
                tr("button.keep_theirs"),
                tr("button.keep_both"),
            ],
            2,
            move |choice| {
                if let Some(page) = weak.upgrade() {
                    page.resolve_conflict(&rel, &original, &copy, choice);
                }
            },
        );
    }

    fn resolve_conflict(
        self: &Rc<Self>,
        copy: &Path,
        original: &Path,
        info: &ConflictCopy,
        choice: usize,
    ) {
        match choice {
            // Keep mine: the local document stays, the other side's copy goes.
            0 => {
                let affected = match self.editor.close_if_affected(copy) {
                    Ok(affected) => affected,
                    Err(error) => {
                        self.flash_error(error);
                        return;
                    }
                };
                match self.store.delete(copy) {
                    Ok(()) => {
                        self.refresh();
                        if affected.is_some() {
                            if let Err(error) = self.editor.open_last_or_new() {
                                eprintln!("carrel: cannot open another file: {error}");
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(old) = &affected {
                            let _ = self.editor.open_rel(old);
                        }
                        self.flash_error(trf(
                            "files.cannot_delete_copy",
                            &[("error", &error.to_string())],
                        ))
                    }
                }
            }
            // Keep theirs: the other side's copy becomes the document.
            1 => {
                let copy_affected = match self.editor.close_if_affected(copy) {
                    Ok(affected) => affected,
                    Err(error) => {
                        self.flash_error(error);
                        return;
                    }
                };
                let original_affected = match self.editor.close_if_affected(original) {
                    Ok(affected) => affected,
                    Err(error) => {
                        self.flash_error(error);
                        return;
                    }
                };
                let closed = copy_affected.or(original_affected);
                let affected = closed.is_some();
                let original_path = self.store.root().join(original);
                let result = if original_path.exists() {
                    self.store
                        .delete(original)
                        .and_then(|()| self.store.rename(copy, original))
                } else {
                    self.store.rename(copy, original)
                };
                match result {
                    Ok(()) => {
                        self.refresh();
                        self.select_rel(original);
                        if affected {
                            if let Err(error) = self.editor.open_rel(original) {
                                eprintln!("carrel: cannot reopen {}: {error}", original.display());
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(path) = &closed {
                            if self.store.root().join(path).is_file() {
                                let _ = self.editor.open_rel(path);
                            }
                        }
                        self.flash_error(trf(
                            "files.cannot_keep_theirs",
                            &[("error", &error.to_string())],
                        ));
                    }
                }
            }
            // Keep both: the copy gets an ordinary name and stays a document.
            _ => {
                let parent = copy.parent().map(Path::to_path_buf).unwrap_or_default();
                let extension = copy
                    .extension()
                    .map(|extension| extension.to_string_lossy().to_string())
                    .unwrap_or_else(|| "md".to_owned());
                let target = self.store.unique_rel_path(&parent, &info.base, &extension);
                let target = match target {
                    Ok(target) => target,
                    Err(error) => {
                        self.flash_error(trf(
                            "files.cannot_keep_both",
                            &[("error", &error.to_string())],
                        ));
                        return;
                    }
                };
                let affected = match self.editor.close_if_affected(copy) {
                    Ok(affected) => affected,
                    Err(error) => {
                        self.flash_error(error);
                        return;
                    }
                };
                match self.store.rename(copy, &target) {
                    Ok(()) => {
                        self.refresh();
                        self.select_rel(&target);
                        if affected.is_some() {
                            if let Err(error) = self.editor.open_rel(&target) {
                                eprintln!("carrel: cannot reopen {}: {error}", target.display());
                            }
                        }
                    }
                    Err(error) => {
                        if let Some(old) = &affected {
                            let _ = self.editor.open_rel(old);
                        }
                        self.flash_error(trf(
                            "files.cannot_keep_both",
                            &[("error", &error.to_string())],
                        ));
                    }
                }
            }
        }
    }

    fn flash_error(self: &Rc<Self>, message: impl Into<String>) {
        self.flash_status(message, true);
    }

    fn flash_message(self: &Rc<Self>, message: impl Into<String>) {
        self.flash_status(message, false);
    }

    fn flash_status(self: &Rc<Self>, message: impl Into<String>, error: bool) {
        let message = message.into();
        let generation = self.status_generation.get().wrapping_add(1);
        self.status_generation.set(generation);
        if error {
            self.screen.set_status_error(&message);
        } else {
            self.screen.set_status(&message);
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(4), move || {
            if let Some(page) = weak.upgrade() {
                if page.status_generation.get() == generation {
                    page.update_status();
                }
            }
        });
    }
}

fn target_path(target: &Option<Target>) -> Option<&Path> {
    match target {
        Some(Target::Document(path) | Target::Folder(path)) => Some(path.as_path()),
        _ => None,
    }
}

/// A lowercase, fuzzy match: a contiguous hit wins, and a subsequence still
/// finds "tqm" in "The quiet morning". Returns a lower-is-better score.
fn fuzzy_score(name: &str, query: &str) -> Option<i64> {
    let name = name.to_lowercase();
    let query = query.trim().to_lowercase();
    if query.is_empty() {
        return None;
    }
    let mut score = if let Some(position) = name.find(&query) {
        position as i64
    } else {
        let mut at = 0;
        let mut last_end = None;
        let mut score = 100;
        for needle in query.chars() {
            let (position, _) = name
                .char_indices()
                .skip_while(|(index, _)| *index < at)
                .find(|(_, character)| *character == needle)?;
            if last_end == Some(position) {
                score -= 3;
            }
            score += position.saturating_sub(at) as i64;
            at = position + needle.len_utf8();
            last_end = Some(at);
        }
        score
    };
    // Among equally good hits, a shorter name is the likelier one.
    score += name.chars().count() as i64 / 8;
    Some(score)
}

/// Every document under `dir`, relative to the writing root. Hidden entries
/// are skipped by `Store::list`, and only documents are returned.
fn collect_documents(store: &Store, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = store.list(dir) else {
        return;
    };
    for entry in entries {
        if entry.is_dir {
            collect_documents(store, &entry.rel, out);
        } else {
            out.push(entry.rel);
        }
    }
}

/// Every folder under `dir`, in the same order the folder tree shows them.
fn collect_dirs(store: &Store, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = store.list(dir) else {
        return;
    };
    for entry in entries {
        if entry.is_dir {
            out.push(entry.rel.clone());
            collect_dirs(store, &entry.rel, out);
        }
    }
}

fn folder_label(dir: &Path) -> String {
    ui::folder_path(dir)
}

/// The printable character a key press means, or `None` for a command chord,
/// a function key or an editing key. Shift is allowed: it is how the writer
/// types a capital in the query (and Shift+M moves when the query is empty).
fn typed_character(keyval: gdk::Key, state: gdk::ModifierType) -> Option<char> {
    if state.intersects(
        gdk::ModifierType::CONTROL_MASK
            | gdk::ModifierType::ALT_MASK
            | gdk::ModifierType::SUPER_MASK,
    ) {
        return None;
    }
    let character = keyval.to_unicode()?;
    if character.is_control() {
        return None;
    }
    if state.contains(gdk::ModifierType::SHIFT_MASK) && character.is_ascii_lowercase() {
        Some(character.to_ascii_uppercase())
    } else {
        Some(character)
    }
}

/// What a document is called on screen, and whether it is a conflict copy: a
/// copy goes by the name of its original.
fn shown_name(rel: &Path) -> (String, bool) {
    let name = rel
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    match files_conflict::parse(&name) {
        Some(copy) => (copy.base, true),
        None => (display_name(&name), false),
    }
}

/// Reject empty names, path separators, and hidden names.
pub(crate) fn validate_entry_name(name: &str) -> Result<String, &'static str> {
    let name = name.trim().to_owned();
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.starts_with('.') {
        return Err("files.bad_name");
    }
    Ok(name)
}

/// A document is edited by its name, not its extension: "Notes.md" shows
/// "Notes" in the row, and the extension comes back on save.
pub(crate) fn editable_name(rel: &Path) -> String {
    rel.file_name()
        .map(|name| display_name(&name.to_string_lossy()))
        .unwrap_or_default()
}

/// Where an open document moves to when its file or parent folder is renamed.
fn moved_path(current: &Path, from: &Path, to: &Path) -> PathBuf {
    if current == from {
        to.to_path_buf()
    } else if let Ok(suffix) = current.strip_prefix(from) {
        if suffix.as_os_str().is_empty() {
            to.to_path_buf()
        } else {
            to.join(suffix)
        }
    } else {
        current.to_path_buf()
    }
}

/// A renamed document keeps being a document the Files screen can show.
pub(crate) fn ensure_document_extension(
    name: String,
    source: &Path,
    source_is_file: bool,
) -> String {
    if !source_is_file || is_document_name(&name) {
        return name;
    }
    let extension = source
        .extension()
        .filter(|extension| !extension.is_empty())
        .map(|extension| extension.to_string_lossy().to_string())
        .unwrap_or_else(|| "md".to_owned());
    format!("{name}.{extension}")
}

#[cfg(test)]
mod tests {
    use super::{
        editable_name, ensure_document_extension, fuzzy_score, moved_path, shown_name,
        typed_character,
    };
    use gtk::gdk;
    use std::path::{Path, PathBuf};

    #[test]
    fn renames_keep_the_open_file() {
        assert_eq!(
            moved_path(Path::new("a.md"), Path::new("a.md"), Path::new("b.md")),
            PathBuf::from("b.md")
        );
    }

    #[test]
    fn folder_renames_move_nested_files() {
        assert_eq!(
            moved_path(
                Path::new("Novel/one.md"),
                Path::new("Novel"),
                Path::new("Book")
            ),
            PathBuf::from("Book/one.md")
        );
    }

    #[test]
    fn rename_keeps_a_markdown_extension() {
        assert_eq!(
            ensure_document_extension("Notes".to_owned(), Path::new("old.md"), true),
            "Notes.md"
        );
        assert_eq!(
            ensure_document_extension("Notes".to_owned(), Path::new("old.txt"), true),
            "Notes.txt"
        );
        assert_eq!(
            ensure_document_extension("Notes.doc".to_owned(), Path::new("old.md"), true),
            "Notes.doc.md"
        );
        assert_eq!(
            ensure_document_extension("Notes.markdown".to_owned(), Path::new("old.md"), true),
            "Notes.markdown"
        );
        assert_eq!(
            ensure_document_extension("Book".to_owned(), Path::new("Novel"), false),
            "Book"
        );
    }

    #[test]
    fn rename_shows_the_name_without_the_extension() {
        assert_eq!(editable_name(Path::new("Notes.md")), "Notes");
        assert_eq!(
            editable_name(Path::new("The quiet morning.md")),
            "The quiet morning"
        );
        assert_eq!(editable_name(Path::new("Novel")), "Novel");
    }

    #[test]
    fn search_is_fuzzy_and_case_insensitive() {
        assert!(fuzzy_score("The quiet morning", "quiet").is_some());
        assert!(fuzzy_score("The quiet morning", "QUIET").is_some());
        assert!(fuzzy_score("The quiet morning", "tqm").is_some());
        assert!(fuzzy_score("Chapter one", "chapter").is_some());
        assert!(fuzzy_score("Chapter one", "zzz").is_none());
        // A contiguous hit sorts before a scattered one.
        assert!(
            fuzzy_score("The quiet morning", "quiet") < fuzzy_score("The quiet morning", "qit")
        );
    }

    #[test]
    fn plain_letters_are_typed_and_commands_are_not() {
        assert_eq!(
            typed_character(gdk::Key::q, gdk::ModifierType::empty()),
            Some('q')
        );
        assert_eq!(
            typed_character(gdk::Key::space, gdk::ModifierType::empty()),
            Some(' ')
        );
        assert_eq!(
            typed_character(gdk::Key::q, gdk::ModifierType::CONTROL_MASK),
            None
        );
        assert_eq!(
            typed_character(gdk::Key::F2, gdk::ModifierType::empty()),
            None
        );
        assert_eq!(
            typed_character(gdk::Key::Return, gdk::ModifierType::empty()),
            None
        );
    }

    #[test]
    fn a_conflict_copy_goes_by_the_name_of_its_original() {
        assert_eq!(
            shown_name(Path::new("Novel/Chapter one.md")),
            ("Chapter one".to_owned(), false)
        );
        assert_eq!(
            shown_name(Path::new("Notes (conflict 2026-11-13 0912 from Studio).md")),
            ("Notes".to_owned(), true)
        );
    }
}
