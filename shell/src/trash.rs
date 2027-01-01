//! The Trash screen: deleted files and folders, with their original folder
//! and deletion date. Enter restores the selected item to its original folder
//! (or a unique name when the name is taken); E empties the trash after the
//! shared confirmation card.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::editor::EditorPage;
use crate::i18n::{tr, trf};
use crate::icons::{icon, Icon};
use crate::nav::Navigator;
use crate::store::trash::TrashEntry;
use crate::store::{display_name, display_path, Store};
use crate::ui;

const LIST_HINTS: [(&str, &str); 2] = [("Enter", "hint.restore"), ("E", "hint.empty_trash")];
const LEFTOVER_HINTS: [(&str, &str); 1] = [("E", "hint.empty_trash")];
const EMPTY_HINTS: [(&str, &str); 0] = [];

static NEXT_EMPTY_ID: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// Main-thread pages waiting for a background empty-trash job. The worker
    /// sends the result through `glib::idle_add_once`, which must be `Send` and
    /// therefore cannot hold the `Rc<TrashPage>` directly.
    static EMPTY_PAGES: RefCell<BTreeMap<u64, Weak<TrashPage>>> = const {
        RefCell::new(BTreeMap::new())
    };
}

pub struct TrashPage {
    pub widget: gtk::Overlay,
    screen: Rc<ui::Screen>,
    list: gtk::ListBox,
    list_scroller: gtk::ScrolledWindow,
    entries: RefCell<Vec<TrashEntry>>,
    rows: RefCell<Vec<Option<String>>>,
    list_error: RefCell<Option<String>>,
    leftovers: Cell<bool>,
    busy: Cell<bool>,
    store: Store,
    editor: Rc<EditorPage>,
    nav: Rc<Navigator>,
    status_generation: Cell<u64>,
}

impl TrashPage {
    pub fn new(store: Store, editor: Rc<EditorPage>, nav: Rc<Navigator>) -> Rc<Self> {
        let screen = ui::Screen::new(tr("trash.title"));
        let list = ui::list();
        let list_scroller = ui::scroller(&list);
        screen.content.append(&ui::fade_top(&list_scroller));

        let page = Rc::new(Self {
            widget: screen.root.clone(),
            screen,
            list,
            list_scroller,
            entries: RefCell::new(Vec::new()),
            rows: RefCell::new(Vec::new()),
            list_error: RefCell::new(None),
            leftovers: Cell::new(false),
            busy: Cell::new(false),
            store,
            editor,
            nav,
            status_generation: Cell::new(0),
        });
        page.install();
        page
    }

    fn install(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(page) = weak.upgrade() {
                page.restore_index(row.index());
            }
        });
        let weak = Rc::downgrade(self);
        self.widget.connect_map(move |_| {
            if let Some(page) = weak.upgrade() {
                page.refresh();
                if !page.screen.is_dialog_open() {
                    page.screen.focus_page();
                }
            }
        });
    }

    pub(crate) fn is_dialog_open(&self) -> bool {
        self.screen.is_dialog_open()
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.borrow().len()
    }

    #[cfg(test)]
    pub(crate) fn is_busy(&self) -> bool {
        self.busy.get()
    }

    pub(crate) fn handle_key(
        self: &Rc<Self>,
        keyval: gdk::Key,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        if self.screen.is_dialog_open() {
            return self.screen.dialog_key(keyval, state);
        }
        if self.busy.get() {
            if keyval == gdk::Key::Escape {
                self.nav.show_editor();
            }
            return glib::Propagation::Stop;
        }
        let control = state.contains(gdk::ModifierType::CONTROL_MASK);
        let alt = state.contains(gdk::ModifierType::ALT_MASK);
        let super_key = state.contains(gdk::ModifierType::SUPER_MASK);
        match keyval {
            gdk::Key::Escape => {
                self.nav.show_editor();
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                self.restore_selected();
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
            gdk::Key::Home => {
                self.select_index(0);
                glib::Propagation::Stop
            }
            gdk::Key::End => {
                let last = self.entries.borrow().len().saturating_sub(1);
                self.select_index(last as i32);
                glib::Propagation::Stop
            }
            _ if !control && !alt && !super_key && keyval.to_lower() == gdk::Key::e => {
                self.confirm_empty();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    fn refresh(self: &Rc<Self>) {
        self.screen.set_title(tr("trash.title"));
        match self.store.trash_entries() {
            Ok(entries) => {
                *self.list_error.borrow_mut() = None;
                let leftovers = self.store.trash_has_leftovers().unwrap_or(false);
                self.leftovers.set(leftovers);
                self.entries.replace(entries);
            }
            Err(error) => {
                *self.list_error.borrow_mut() =
                    Some(trf("trash.cannot_list", &[("error", &error.to_string())]));
                self.leftovers.set(false);
                self.entries.replace(Vec::new());
            }
        }
        self.sync_hints();
        self.rebuild();
    }

    fn can_empty(&self) -> bool {
        !self.entries.borrow().is_empty() || self.leftovers.get()
    }

    #[cfg(test)]
    pub(crate) fn can_empty_for_test(&self) -> bool {
        self.can_empty()
    }

    fn sync_hints(&self) {
        let hints: &[(&str, &str)] = if self.list_error.borrow().is_some() {
            &EMPTY_HINTS
        } else if self.entries.borrow().is_empty() {
            if self.leftovers.get() {
                &LEFTOVER_HINTS
            } else {
                &EMPTY_HINTS
            }
        } else {
            &LIST_HINTS
        };
        self.screen.set_hints(hints);
    }

    fn rebuild(self: &Rc<Self>) {
        let keep = self.selected_id();
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.rows.borrow_mut().clear();
        if let Some(error) = self.list_error.borrow().clone() {
            self.push_state(&error, "", true);
            return;
        }
        let entries = self.entries.borrow().clone();
        if entries.is_empty() {
            if self.leftovers.get() {
                self.push_state(tr("trash.leftovers"), tr("trash.leftovers_detail"), false);
            } else {
                self.push_state(tr("trash.empty"), tr("trash.empty_detail"), false);
            }
            return;
        }
        for entry in &entries {
            self.push_entry(entry);
        }
        let selected = keep
            .and_then(|id| {
                self.rows
                    .borrow()
                    .iter()
                    .position(|row| row.as_deref() == Some(id.as_str()))
            })
            .or_else(|| self.rows.borrow().iter().position(Option::is_some));
        if let Some(index) = selected {
            self.select_index(index as i32);
        }
    }

    fn push_entry(self: &Rc<Self>, entry: &TrashEntry) {
        let row = gtk::ListBoxRow::new();
        row.set_can_focus(false);
        row.add_css_class("ui-row");
        row.add_css_class("file-row");

        let name = entry
            .rel
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_default();
        let shown = if entry.is_dir {
            name
        } else {
            display_name(&name)
        };
        let line = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        line.append(&icon(
            if entry.is_dir {
                Icon::Folder
            } else {
                Icon::Document
            },
            18,
        ));
        let label = gtk::Label::new(Some(&shown));
        label.set_xalign(0.0);
        label.set_ellipsize(pango::EllipsizeMode::End);
        label.add_css_class(if entry.is_dir {
            "folder-name"
        } else {
            "file-name"
        });
        line.append(&label);

        let folder = match entry.rel.parent() {
            Some(parent) if !parent.as_os_str().is_empty() => ui::folder_path(parent),
            _ => tr("files.writing").to_owned(),
        };
        let folder_label = gtk::Label::new(Some(&folder));
        folder_label.set_xalign(0.0);
        folder_label.set_hexpand(true);
        folder_label.set_ellipsize(pango::EllipsizeMode::End);
        folder_label.add_css_class("row-note");
        line.append(&folder_label);

        let date = ui::format_moment(entry.deleted_at / 1000);
        let date_label = gtk::Label::new(Some(&date));
        date_label.set_xalign(1.0);
        date_label.add_css_class("row-note");
        line.append(&date_label);

        row.set_child(Some(&line));
        self.rows.borrow_mut().push(Some(entry.id.clone()));
        self.list.append(&row);
    }

    fn push_state(self: &Rc<Self>, headline: &str, detail: &str, error: bool) {
        let state = ui::State::new();
        state.set(headline, &[detail], error);
        let row = gtk::ListBoxRow::new();
        row.set_selectable(false);
        row.set_activatable(false);
        row.set_can_focus(false);
        state.widget.set_margin_start(14);
        state.widget.set_margin_bottom(10);
        row.add_css_class("quiet-row");
        row.set_child(Some(&state.widget));
        self.rows.borrow_mut().push(None);
        self.list.append(&row);
    }

    fn selected_id(&self) -> Option<String> {
        let index = self.list.selected_row()?.index().max(0) as usize;
        self.rows.borrow().get(index).cloned().flatten()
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
            .is_none_or(|row| row.is_none())
        {
            return;
        }
        if let Some(row) = self.list.row_at_index(index) {
            self.list.select_row(Some(&row));
            ui::scroll_to_row(&self.list_scroller, &self.list, &row);
        }
    }

    fn restore_selected(self: &Rc<Self>) {
        if let Some(row) = self.list.selected_row() {
            self.restore_index(row.index());
        }
    }

    fn restore_index(self: &Rc<Self>, index: i32) {
        if self.busy.get() {
            return;
        }
        let Some(id) = self
            .rows
            .borrow()
            .get(index.max(0) as usize)
            .cloned()
            .flatten()
        else {
            return;
        };
        self.editor.finish_rename();
        match self.store.restore_from_trash(&id) {
            Ok(restored) => {
                self.refresh();
                let path = display_path(&restored);
                self.flash_status(&trf("trash.restored", &[("path", &path)]), false);
            }
            Err(error) => {
                self.refresh();
                self.flash_error(trf(
                    "trash.cannot_restore",
                    &[("error", &error.to_string())],
                ));
            }
        }
    }

    fn confirm_empty(self: &Rc<Self>) {
        if self.busy.get() || !self.can_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        self.screen.ask(
            tr("trash.empty_title"),
            tr("trash.empty_text"),
            tr("button.empty_trash"),
            move || {
                if let Some(page) = weak.upgrade() {
                    page.empty();
                }
            },
        );
    }

    fn empty(self: &Rc<Self>) {
        if self.busy.replace(true) {
            return;
        }
        let store = self.store.clone();
        if let Err(error) = store.detach_trash_for_empty() {
            self.busy.set(false);
            self.refresh();
            self.flash_error(trf("trash.cannot_empty", &[("error", &error.to_string())]));
            return;
        }
        // `.carrel/trash/` is now a fresh empty directory. Refresh at once so
        // new deletes can never be seen by the background purge worker.
        self.refresh();
        let id = NEXT_EMPTY_ID.fetch_add(1, Ordering::Relaxed);
        EMPTY_PAGES.with(|pages| {
            pages.borrow_mut().insert(id, Rc::downgrade(self));
        });
        let result_slot = Arc::new(Mutex::new(None));
        let worker_slot = Arc::clone(&result_slot);
        std::thread::spawn(move || {
            let result = store.purge_detached_trash();
            if let Ok(mut slot) = worker_slot.lock() {
                *slot = Some(result);
            }
            glib::idle_add_once(move || {
                let result = result_slot.lock().ok().and_then(|mut slot| slot.take());
                let page = EMPTY_PAGES
                    .with(|pages| pages.borrow_mut().remove(&id))
                    .and_then(|weak| weak.upgrade());
                let Some(page) = page else {
                    return;
                };
                page.busy.set(false);
                page.refresh();
                match result {
                    Some(Ok(())) => page.flash_status(tr("trash.emptied"), false),
                    Some(Err(error)) => {
                        page.flash_error(trf(
                            "trash.cannot_empty",
                            &[("error", &error.to_string())],
                        ));
                    }
                    None => {}
                }
            });
        });
    }

    fn flash_error(self: &Rc<Self>, message: impl Into<String>) {
        self.flash_status(&message.into(), true);
    }

    fn flash_status(self: &Rc<Self>, message: &str, error: bool) {
        let generation = self.status_generation.get().wrapping_add(1);
        self.status_generation.set(generation);
        if error {
            self.screen.set_status_error(message);
        } else {
            self.screen.set_status(message);
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(4), move || {
            if let Some(page) = weak.upgrade() {
                if page.status_generation.get() == generation {
                    page.screen.set_status("");
                }
            }
        });
    }
}
