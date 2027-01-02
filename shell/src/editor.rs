//! The editor screen: GtkSourceView, inline Markdown styling, typewriter
//! scrolling, the bottom line and the durability wiring.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib, pango};
use sourceview::prelude::*;

use crate::backlight::Backlight;
use crate::battery::{Battery, BatteryHint, BATTERY_NOTE_SECONDS};
use crate::focus::{self, Lines};
use crate::goal;
use crate::i18n::{tr, trf, trn};
use crate::idle::IdleController;
use crate::keys::{punctuation_shortcut, PunctuationShortcut};
use crate::markdown::{self, CachedLine, Kind, LineCache};
use crate::settings::{GoalDisplay, Settings};
use crate::speller::Speller;
use crate::storage::{self, StorageInfo, StorageProbe};
use crate::store::{display_name, naming, stats, DailyStats, Document, StatsWriter, Store};
use crate::theme;
use crate::time;

/// Line height of body text: 1.6 (spec/03-ui.md).
const LINE_HEIGHT: f64 = 1.6;
/// Average characters per line in the editor column. The spec asks for
/// 60–75; Pango's approximate width runs a little wide, so 66 measured
/// characters lands around 70 real ones in the serif.
const COLUMN_CHARACTERS: f64 = 66.0;
/// The comfortable margin above the first line of a file at the default
/// 1366×768 window (spec/03-ui.md: 96 px). Larger windows get a little more
/// air, up to [`EDITOR_TOP_MARGIN_MAX`], so the page keeps its proportions.
const EDITOR_TOP_MARGIN: i32 = 96;
const EDITOR_TOP_MARGIN_MAX: i32 = 152;
/// The band above the page that carries the open document's name. It is paper,
/// not a bar: there is no edge, no shadow and no second surface.
const DOCUMENT_NAME_BAND: i32 = 54;
/// The caret line rests here once it is past the middle of the page.
const TYPEWRITER_LINE: f64 = 0.5;
/// How long the bottom line and the document name stay away after a key.
const TYPING_REST: Duration = Duration::from_millis(2000);
/// The one quiet line an empty document shows, where the text will begin.
/// Its i18n key.
pub const START_HINT: &str = "editor.start_hint";

/// The delay after the last edit before an untitled document is named from
/// its first line (issue #117: one-shot per edit, no repeating timer).
const NAMING_DELAY: Duration = Duration::from_millis(1500);

static NEXT_DOCUMENT_ID: AtomicU64 = AtomicU64::new(0);

thread_local! {
    /// Main-thread pages waiting for document worker notifications. The
    /// worker sends through `glib::idle_add_once`, which must be `Send` and
    /// cannot hold the `Rc<EditorPage>` directly.
    static DOCUMENT_PAGES: RefCell<BTreeMap<u64, Weak<EditorPage>>> = const {
        RefCell::new(BTreeMap::new())
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OpenCite {
    line: usize,
    rel_start: usize,
    rel_end: usize,
}

pub struct EditorPage {
    pub widget: gtk::Box,
    view: sourceview::View,
    buffer: sourceview::Buffer,
    scroller: gtk::ScrolledWindow,
    status: gtk::Label,
    bottom: gtk::Box,
    /// The open document's name, without its extension: one quiet line above
    /// the page, never a bar or a tab.
    document_name: gtk::Label,
    start_hint: gtk::Label,
    note: gtk::Label,
    /// One quiet low-space line above the bottom line (issue #118). Never a
    /// pop-up, never focusable, never in the way of typing.
    storage_note: gtk::Label,
    storage_probe: StorageProbe,
    storage_in_flight: Cell<bool>,
    storage_again: Cell<bool>,
    hairline: gtk::DrawingArea,
    hairline_fraction: Rc<Cell<f64>>,
    hairline_color: Rc<RefCell<(f64, f64, f64)>>,
    note_generation: Cell<u64>,
    /// The bottom line and the name dim while this generation is current;
    /// the last key's timeout clears the class.
    typing_generation: Cell<u64>,
    battery_hint: RefCell<BatteryHint>,
    store: Store,
    stats_writer: StatsWriter,
    settings: Rc<RefCell<Settings>>,
    css: gtk::CssProvider,
    stack: gtk::Stack,
    doc: RefCell<Option<Document>>,
    current: RefCell<Option<PathBuf>>,
    untitled: Cell<bool>,
    renaming: Cell<bool>,
    loading: Cell<bool>,
    /// The start hint is gone for this opening of the document; it never
    /// comes back while the document stays open.
    start_hint_dismissed: Cell<bool>,
    last_edit_at: Cell<Instant>,
    last_words: Cell<u64>,
    today_words: Cell<u64>,
    today_date: RefCell<String>,
    stats_saved_at: Cell<Instant>,
    tags: Tags,
    /// The paragraph currently drawn at full strength in focus mode.
    focus_previous: Cell<Option<(i32, i32)>>,
    restyle_generation: Cell<u64>,
    dirty_start: gtk::TextMark,
    dirty_end: gtk::TextMark,
    has_dirty: Cell<bool>,
    dirty_needs_strip: Cell<bool>,
    line_cache: RefCell<LineCache>,
    /// The citation link the cursor is currently inside (drawn raw).
    cite_open: Cell<Option<OpenCite>>,
    /// The logical line whose Markdown syntax is shown; every other line
    /// hides it (spec/03-ui.md, "Markdown shown inline").
    caret_line: Cell<Option<usize>>,
    status_generation: Cell<u64>,
    battery: Rc<dyn Battery>,
    save_error: Cell<bool>,
    speller: Speller,
    /// The logical line the caret was on when Spellcheck last looked.
    spell_caret: Cell<usize>,
    /// The word at the caret is still being typed, so it is not marked yet.
    spell_typing: Cell<bool>,
    /// Where the document-wide pass goes on, while one is running.
    spell_next: gtk::TextMark,
    spell_pass: Cell<bool>,
    /// For the idle pass, which restyles start from `&self`.
    weak: OnceCell<Weak<EditorPage>>,
    /// Smart quotes: the typed straight quote waiting for its user action to
    /// end (see [`EditorPage::convert_quote`]).
    quote_typing: QuoteTyping,
    /// Idle dim and screen off (issue #117).
    pub idle: Rc<IdleController>,
    /// One-shot timer that names an untitled document after the last edit.
    naming_timer: Cell<Option<glib::SourceId>>,
    /// One-shot timer for the next minute boundary when the clock is visible.
    clock_timer: Cell<Option<glib::SourceId>>,
    document_id: u64,
    document_notify_scheduled: Arc<AtomicBool>,
}

impl Drop for EditorPage {
    fn drop(&mut self) {
        if let Some(id) = self.naming_timer.take() {
            id.remove();
        }
        if let Some(id) = self.clock_timer.take() {
            id.remove();
        }
        let id = self.document_id;
        DOCUMENT_PAGES.with(|pages| {
            pages.borrow_mut().remove(&id);
        });
    }
}

/// What the editor knows while a straight quote is typed. The quote is
/// replaced in its own user action once the typing action has ended, so the
/// first Ctrl+Z brings the straight quote back and the second removes it.
#[derive(Default)]
struct QuoteTyping {
    /// A user action (typing, an input method commit, a paste) is open.
    in_user_action: Cell<bool>,
    /// Undo or redo is replaying history: nothing it inserts was typed.
    replaying: Cell<bool>,
    /// The editor is replacing a quote itself.
    converting: Cell<bool>,
    /// The offset and character of a straight quote typed in this action.
    pending: Cell<Option<(i32, char)>>,
    /// The quote whose action has ended, waiting for the idle that replaces
    /// it. A paste ends its action before `paste-done`, which takes it back.
    scheduled: Cell<Option<(i32, char)>>,
}

impl EditorPage {
    pub fn new(
        store: Store,
        settings: Rc<RefCell<Settings>>,
        stack: gtk::Stack,
        css: gtk::CssProvider,
        battery: Rc<dyn Battery>,
        backlight: Rc<dyn Backlight>,
    ) -> Rc<Self> {
        Self::new_with_storage(
            store,
            settings,
            stack,
            css,
            battery,
            backlight,
            StorageProbe::real(),
        )
    }

    pub fn new_with_storage(
        store: Store,
        settings: Rc<RefCell<Settings>>,
        stack: gtk::Stack,
        css: gtk::CssProvider,
        battery: Rc<dyn Battery>,
        backlight: Rc<dyn Backlight>,
        storage_probe: StorageProbe,
    ) -> Rc<Self> {
        let buffer = sourceview::Buffer::new(None);
        buffer.set_highlight_syntax(false);
        buffer.set_highlight_matching_brackets(false);
        buffer.set_style_scheme(None);

        let view = sourceview::View::new();
        view.set_buffer(Some(&buffer));
        view.set_wrap_mode(gtk::WrapMode::WordChar);
        view.set_justification(gtk::Justification::Left);
        view.set_left_margin(32);
        view.set_right_margin(32);
        // A comfortable margin above the first line. The current line only
        // starts travelling to the middle once the writer is past the first
        // half of the page, so the start of a file is never clipped.
        view.set_top_margin(EDITOR_TOP_MARGIN);
        view.set_bottom_margin(240);
        view.set_highlight_current_line(false);
        view.set_show_line_numbers(false);
        view.set_auto_indent(false);
        view.set_tab_width(4);
        view.set_monospace(false);
        view.add_css_class("carrel-editor");

        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .halign(gtk::Align::Center)
            .hexpand(false)
            .vexpand(true)
            .child(&view)
            .build();
        scroller.set_width_request(860);

        let status = gtk::Label::new(None);
        status.set_xalign(0.0);
        status.set_hexpand(true);
        status.set_single_line_mode(true);
        status.set_ellipsize(pango::EllipsizeMode::End);
        status.add_css_class("bottom-line");

        // The bottom line ends with a dim "Menu Ctrl+K", so the palette is
        // discoverable without a tip or a pop-up.
        let menu = crate::ui::tr_label("editor.menu");
        menu.add_css_class("bottom-cap");
        menu.set_valign(gtk::Align::Center);
        let cap = gtk::Label::new(Some("Ctrl+K"));
        cap.add_css_class("bottom-cap");
        cap.set_valign(gtk::Align::Center);
        let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 10);
        bottom.add_css_class("bottom-line-row");
        bottom.set_halign(gtk::Align::Center);
        let menu_link = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        menu_link.add_css_class("menu-link");
        menu_link.append(&menu);
        menu_link.append(&cap);
        crate::ui::on_click(&menu_link, || {
            crate::ui::press(gdk::Key::k, gdk::ModifierType::CONTROL_MASK)
        });
        bottom.append(&status);
        bottom.append(&menu_link);
        bottom.set_visible(settings.borrow().show_bottom_line);

        // The document's name, quiet, in the page's top margin. The band is
        // the same paper as the page: no edge, no shadow, no second surface.
        let document_name = gtk::Label::new(None);
        document_name.add_css_class("document-name");
        document_name.set_halign(gtk::Align::Center);
        document_name.set_valign(gtk::Align::Center);
        document_name.set_hexpand(true);
        document_name.set_max_width_chars(48);
        document_name.set_ellipsize(pango::EllipsizeMode::Middle);
        document_name.set_can_target(false);
        document_name.set_focusable(false);
        document_name.set_visible(false);
        let name_band = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        name_band.add_css_class("document-name-band");
        name_band.set_height_request(DOCUMENT_NAME_BAND);
        name_band.set_valign(gtk::Align::Start);
        name_band.set_vexpand(false);
        name_band.append(&document_name);

        // Where the text will begin: one quiet line in an empty document. It
        // sits exactly over the first character and leaves with the first
        // typed key.
        let start_hint = crate::ui::tr_label(START_HINT);
        start_hint.add_css_class("start-hint");
        start_hint.set_halign(gtk::Align::Start);
        start_hint.set_valign(gtk::Align::Start);
        start_hint.set_margin_start(32);
        start_hint.set_margin_top(EDITOR_TOP_MARGIN);
        start_hint.set_can_target(false);
        start_hint.set_focusable(false);
        start_hint.set_visible(false);
        let view_overlay = gtk::Overlay::new();
        view_overlay.set_child(Some(&scroller));
        view_overlay.set_halign(gtk::Align::Center);
        view_overlay.set_hexpand(false);
        view_overlay.set_vexpand(true);
        view_overlay.add_overlay(&start_hint);

        // A page that is scrolled fades its top edge, so a line is never cut
        // in half under the document's name. It appears only while scrolled.
        let fade = gtk::DrawingArea::new();
        fade.set_content_height(56);
        fade.set_vexpand(false);
        fade.set_valign(gtk::Align::Start);
        fade.set_halign(gtk::Align::Fill);
        fade.set_can_target(false);
        fade.set_focusable(false);
        fade.add_css_class("scroll-fade-top");
        fade.set_visible(false);
        view_overlay.add_overlay(&fade);
        {
            let fade = fade.clone();
            scroller
                .vadjustment()
                .connect_value_changed(move |adjustment| {
                    fade.set_visible(adjustment.value() > 1.0);
                });
        }

        let note = gtk::Label::new(None);
        note.set_xalign(0.5);
        note.set_halign(gtk::Align::Center);
        note.set_wrap(true);
        note.set_margin_bottom(10);
        note.add_css_class("battery-note");
        note.set_visible(false);

        let storage_note = gtk::Label::new(None);
        storage_note.set_halign(gtk::Align::Center);
        storage_note.set_wrap(false);
        storage_note.set_ellipsize(pango::EllipsizeMode::End);
        storage_note.set_margin_bottom(6);
        storage_note.add_css_class("battery-note");
        storage_note.add_css_class("storage-note");
        storage_note.set_can_target(false);
        storage_note.set_focusable(false);
        storage_note.set_visible(false);

        // The "Hairline" goal display: 2 px along the bottom window edge,
        // filled from left to right toward the daily goal in the accent.
        let palette = theme::palette(&settings.borrow());
        let hairline_fraction = Rc::new(Cell::new(0.0));
        let hairline_color = Rc::new(RefCell::new(theme::rgb(palette.accent)));
        let hairline = gtk::DrawingArea::new();
        hairline.set_content_height(2);
        hairline.set_vexpand(false);
        hairline.set_can_target(false);
        hairline.set_focusable(false);
        hairline.add_css_class("goal-hairline");
        hairline.set_visible(settings.borrow().goal_display == GoalDisplay::Hairline);
        {
            let fraction = Rc::clone(&hairline_fraction);
            let color = Rc::clone(&hairline_color);
            hairline.set_draw_func(move |_, context, width, height| {
                let value: f64 = fraction.get();
                let fill = value.clamp(0.0, 1.0);
                if fill <= 0.0 || width <= 0 || height <= 0 {
                    return;
                }
                let (red, green, blue) = *color.borrow();
                context.set_source_rgb(red, green, blue);
                context.rectangle(0.0, 0.0, fill * f64::from(width), f64::from(height));
                let _ = context.fill();
            });
        }

        let widget = gtk::Box::new(gtk::Orientation::Vertical, 0);
        widget.add_css_class("carrel-page");
        widget.append(&name_band);
        widget.append(&view_overlay);
        widget.append(&storage_note);
        widget.append(&note);
        widget.append(&bottom);
        widget.append(&hairline);

        let tags = Tags::new(&buffer, &palette, settings.borrow().font_size);

        let today = time::date(&settings.borrow().time_zone);
        let stats = store.load_stats(&today);
        let stats_writer = StatsWriter::new(store.carrel_dir().join("stats.json"));
        let start_iter = buffer.start_iter();
        let dirty_start = buffer.create_mark(None, &start_iter, true);
        let dirty_end = buffer.create_mark(None, &start_iter, false);
        let spell_next = buffer.create_mark(None, &start_iter, true);
        let mut line_cache = LineCache::new();
        line_cache.rebuild("");
        let idle = IdleController::new(
            Rc::clone(&backlight),
            Rc::clone(&battery),
            Rc::clone(&settings),
        );
        let document_id = NEXT_DOCUMENT_ID.fetch_add(1, Ordering::Relaxed);
        let page = Rc::new(Self {
            widget,
            view,
            buffer,
            scroller,
            status,
            bottom,
            document_name,
            start_hint,
            note,
            storage_note,
            storage_probe,
            storage_in_flight: Cell::new(false),
            storage_again: Cell::new(false),
            hairline,
            hairline_fraction,
            hairline_color,
            note_generation: Cell::new(0),
            typing_generation: Cell::new(0),
            battery_hint: RefCell::new(BatteryHint::default()),
            store,
            stats_writer,
            settings,
            css,
            stack,
            doc: RefCell::new(None),
            current: RefCell::new(None),
            untitled: Cell::new(false),
            renaming: Cell::new(false),
            loading: Cell::new(false),
            start_hint_dismissed: Cell::new(false),
            last_edit_at: Cell::new(Instant::now()),
            last_words: Cell::new(0),
            today_words: Cell::new(stats.words),
            today_date: RefCell::new(today),
            stats_saved_at: Cell::new(Instant::now()),
            tags,
            focus_previous: Cell::new(None),
            restyle_generation: Cell::new(0),
            dirty_start,
            dirty_end,
            has_dirty: Cell::new(false),
            dirty_needs_strip: Cell::new(false),
            line_cache: RefCell::new(line_cache),
            cite_open: Cell::new(None),
            caret_line: Cell::new(None),
            status_generation: Cell::new(0),
            battery,
            save_error: Cell::new(false),
            speller: Speller::default(),
            spell_caret: Cell::new(0),
            spell_typing: Cell::new(false),
            spell_next,
            spell_pass: Cell::new(false),
            weak: OnceCell::new(),
            quote_typing: QuoteTyping::default(),
            idle,
            naming_timer: Cell::new(None),
            clock_timer: Cell::new(None),
            document_id,
            document_notify_scheduled: Arc::new(AtomicBool::new(false)),
        });
        let _ = page.weak.set(Rc::downgrade(&page));
        DOCUMENT_PAGES.with(|pages| {
            pages
                .borrow_mut()
                .insert(page.document_id, Rc::downgrade(&page));
        });
        {
            let weak = Rc::downgrade(&page);
            page.idle.set_flush(move || {
                if let Some(page) = weak.upgrade() {
                    page.flush();
                }
            });
        }
        page.install();
        page.sync_spelling();
        page
    }

    fn install(self: &Rc<Self>) {
        // The words on the bottom line follow a language chosen elsewhere.
        let weak = Rc::downgrade(self);
        self.widget.connect_map(move |_| {
            if let Some(page) = weak.upgrade() {
                page.refresh_status();
                page.refresh_storage();
                page.sync_clock_timer();
            }
        });
        let weak = Rc::downgrade(self);
        self.widget.connect_unmap(move |_| {
            if let Some(page) = weak.upgrade() {
                page.stop_clock_timer();
            }
        });
        let weak = Rc::downgrade(self);
        self.buffer.connect_insert_text(move |_, location, text| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if page.loading.get() {
                return;
            }
            page.note_typed_quote(location, text);
            page.mark_dirty_range(location, location);
            // Multi-character inserts (such as pastes or IME commits) may
            // carry or introduce tags, so never skip strip_range for them.
            if text.chars().count() > 1 {
                page.dirty_needs_strip.set(true);
            }
            let offset = location.offset().max(0) as usize;
            if let Some(doc) = page.doc.borrow().as_ref() {
                if let Err(error) = doc.apply(offset, 0, text) {
                    eprintln!("carrel: could not journal edit: {error}");
                    page.save_error.set(true);
                }
            }
            if !text.is_empty() {
                page.start_hint_dismissed.set(true);
                page.start_hint.set_visible(false);
            }
            page.note_edit();
        });

        let weak = Rc::downgrade(self);
        self.buffer.connect_paste_done(move |_, _| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if !page.loading.get() {
                page.dirty_needs_strip.set(true);
            }
            // A pasted quote stays as it was written.
            page.quote_typing.pending.set(None);
            page.quote_typing.scheduled.set(None);
        });

        // Smart quotes: a typed straight quote is replaced once the action
        // that typed it has ended. GTK emits these signals for the outermost
        // user action only, and closes the undo step only after the
        // end-user-action handlers, so the replacement waits for a
        // high-priority idle: it runs before the next key is dispatched and
        // becomes an undo step of its own.
        let weak = Rc::downgrade(self);
        self.buffer.connect_begin_user_action(move |_| {
            if let Some(page) = weak.upgrade() {
                page.quote_typing.in_user_action.set(true);
            }
        });
        let weak = Rc::downgrade(self);
        self.buffer.connect_end_user_action(move |_| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            page.quote_typing.in_user_action.set(false);
            if let Some(quote) = page.quote_typing.pending.take() {
                page.quote_typing.scheduled.set(Some(quote));
                let weak = Rc::downgrade(&page);
                glib::idle_add_local_full(glib::Priority::HIGH, move || {
                    if let Some(page) = weak.upgrade() {
                        if let Some((offset, typed)) = page.quote_typing.scheduled.take() {
                            page.convert_quote(offset, typed);
                        }
                    }
                    glib::ControlFlow::Break
                });
            }
        });
        for signal in ["undo", "redo"] {
            for after in [false, true] {
                let weak = Rc::downgrade(self);
                self.buffer.connect_local(signal, after, move |_| {
                    if let Some(page) = weak.upgrade() {
                        page.quote_typing.replaying.set(!after);
                        page.quote_typing.pending.set(None);
                    }
                    None
                });
            }
        }

        let weak = Rc::downgrade(self);
        self.buffer.connect_delete_range(move |_, start, end| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            if page.loading.get() {
                return;
            }
            if !page.quote_typing.converting.get() {
                page.quote_typing.pending.set(None);
            }
            page.mark_dirty_range(start, end);
            let offset = start.offset().max(0) as usize;
            let delete_len = (end.offset() - start.offset()).max(0) as usize;
            if let Some(doc) = page.doc.borrow().as_ref() {
                if let Err(error) = doc.apply(offset, delete_len, "") {
                    eprintln!("carrel: could not journal delete: {error}");
                    page.save_error.set(true);
                }
            }
            page.note_edit();
        });

        // Typewriter scrolling: keep the insertion point near the middle.
        // Focus mode follows the cursor here too, so a click or an arrow key
        // fades the paragraph that was left and restores the one entered.
        let buffer = self.buffer.clone();
        let view = self.view.clone();
        let weak = Rc::downgrade(self);
        self.buffer.connect_mark_set(move |_, _, mark| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            let is_insert = mark
                .name()
                .map(|name| name.as_str() == "insert")
                .unwrap_or(false);
            if is_insert && !page.loading.get() {
                page.sync_cites();
                page.sync_caret_line();
                page.sync_focus();
                page.spell_caret_moved();
                scroll_to_cursor(&view, &buffer);
            }
        });

        // Recompute the centered column and the line height after the widget
        // has a real font, and give the text enough room above and below to
        // centre the first and last line (typewriter scrolling).
        let weak = Rc::downgrade(self);
        self.view.connect_map(move |_| {
            for delay in [40u64, 450] {
                let weak = weak.clone();
                glib::timeout_add_local_once(Duration::from_millis(delay), move || {
                    if let Some(page) = weak.upgrade() {
                        page.update_line_height();
                        page.update_padding();
                        page.update_column_width();
                        page.scroll_to_cursor();
                    }
                });
            }
        });

        // No repeating timer lives in the editor (issue #117). Battery
        // changes refresh the bottom line; document worker callbacks drive
        // disk checks, external reloads and save errors; naming is a single
        // one-shot after an edit; the clock (when enabled) waits for the next
        // minute boundary.
    }

    /// Remember a straight quote the writer typed, so it can become a smart
    /// quote when its user action ends. Anything else inserted in the same
    /// action (a paste, a block the shell inserts) leaves the text alone.
    fn note_typed_quote(&self, location: &gtk::TextIter, text: &str) {
        let typing = &self.quote_typing;
        if typing.converting.get() {
            return;
        }
        let mut chars = text.chars();
        let typed = match (chars.next(), chars.next()) {
            (Some(character), None) if crate::smart_quotes::is_straight(character) => character,
            _ => {
                typing.pending.set(None);
                return;
            }
        };
        if typing.in_user_action.get() && !typing.replaying.get() {
            typing.pending.set(Some((location.offset(), typed)));
        } else {
            typing.pending.set(None);
        }
    }

    /// Replace the straight quote at `offset` with the smart quote of
    /// Settings > Smart quotes, as one user action of its own.
    fn convert_quote(&self, offset: i32, typed: char) {
        let style = {
            let settings = self.settings.borrow();
            settings.quotes.style(&settings.keyboard)
        };
        let Some(style) = style else {
            return;
        };
        let buffer = &self.buffer;
        let start = buffer.iter_at_offset(offset);
        // `forward_char` reports false at the end of the buffer, which is
        // where a quote is usually typed, so ask for the offset instead.
        let end = buffer.iter_at_offset(offset + 1);
        if end.offset() != offset + 1 || buffer.text(&start, &end, true) != typed.to_string() {
            return;
        }
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        if crate::smart_quotes::keep_straight(&text, offset.max(0) as usize) {
            return;
        }
        let mut line_start = start;
        line_start.set_line_offset(0);
        let before = buffer.text(&line_start, &start, true);
        let Some(smart) = crate::smart_quotes::convert(style, typed, &before) else {
            return;
        };
        if smart == typed {
            return;
        }
        self.quote_typing.converting.set(true);
        buffer.begin_user_action();
        let mut start = buffer.iter_at_offset(offset);
        let mut end = buffer.iter_at_offset(offset + 1);
        buffer.delete(&mut start, &mut end);
        buffer.insert(&mut start, &smart.to_string());
        buffer.end_user_action();
        self.quote_typing.converting.set(false);
    }

    pub(crate) fn handle_key(
        self: &Rc<Self>,
        keyval: gdk::Key,
        keycode: u32,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        let control = state.contains(gdk::ModifierType::CONTROL_MASK);
        let alt = state.contains(gdk::ModifierType::ALT_MASK);
        let key = keyval.to_lower();

        if control && !alt {
            if key == gdk::Key::o {
                self.stack.set_visible_child_name("files");
                return glib::Propagation::Stop;
            }
            if key == gdk::Key::n {
                if let Err(error) = self.create_new_file() {
                    eprintln!("carrel: could not create file: {error}");
                }
                return glib::Propagation::Stop;
            }
            if let Some(zoom @ (PunctuationShortcut::ZoomIn | PunctuationShortcut::ZoomOut)) =
                punctuation_shortcut(keyval, keycode, state)
            {
                self.change_font(zoom == PunctuationShortcut::ZoomIn);
                return glib::Propagation::Stop;
            }
        }

        if keyval == gdk::Key::F1 {
            self.toggle_bottom_line();
            return glib::Propagation::Stop;
        }

        if keyval == gdk::Key::F2 {
            self.toggle_focus_mode();
            return glib::Propagation::Stop;
        }

        if self.settings.borrow().typewriter_mode
            && matches!(keyval, gdk::Key::BackSpace | gdk::Key::Delete)
        {
            return glib::Propagation::Stop;
        }

        glib::Propagation::Proceed
    }

    fn note_edit(self: &Rc<Self>) {
        crate::stall::edited();
        self.last_edit_at.set(Instant::now());
        self.rest_chrome();
        self.schedule_restyle();
        self.schedule_status();
        self.schedule_naming_timer();
        // Typing inserts after the cursor, so the insert mark itself does not
        // move; the page still has to follow the line as it travels.
        self.scroll_to_cursor();
    }

    fn cancel_naming_timer(&self) {
        if let Some(id) = self.naming_timer.take() {
            id.remove();
        }
    }

    /// One-shot auto-naming after the writer pauses in an untitled file.
    fn schedule_naming_timer(self: &Rc<Self>) {
        self.cancel_naming_timer();
        if !self.untitled.get() || self.renaming.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(NAMING_DELAY, move || {
            let Some(page) = weak.upgrade() else {
                return;
            };
            page.naming_timer.set(None);
            if page.untitled.get() && !page.renaming.get() {
                page.maybe_name_untitled(false);
            }
        });
        self.naming_timer.set(Some(id));
    }

    fn stop_clock_timer(&self) {
        if let Some(id) = self.clock_timer.take() {
            id.remove();
        }
    }

    /// Keep a single one-shot timer aimed at the next wall-clock minute while
    /// the clock is enabled and the editor is mapped. With the default clock
    /// off, the editor has zero periodic timers (issue #117).
    fn sync_clock_timer(self: &Rc<Self>) {
        self.stop_clock_timer();
        if !self.widget.is_mapped() {
            return;
        }
        let (clock, time_zone) = {
            let settings = self.settings.borrow();
            (settings.clock, settings.time_zone.clone())
        };
        if !clock {
            return;
        }
        let delay = u64::from(time::seconds_until_next_minute(&time_zone));
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(Duration::from_secs(delay), move || {
            let Some(page) = weak.upgrade() else {
                return;
            };
            page.clock_timer.set(None);
            page.refresh_status();
            page.sync_clock_timer();
        });
        self.clock_timer.set(Some(id));
    }

    /// Wire the open document's worker notifications into one coalesced
    /// main-loop check (issue #117: replaces the 1 s timer).
    fn wire_document(self: &Rc<Self>, doc: &Document) {
        let scheduled = Arc::clone(&self.document_notify_scheduled);
        let id = self.document_id;
        doc.set_notify(Arc::new(move || {
            if scheduled.swap(true, Ordering::SeqCst) {
                return;
            }
            let scheduled = Arc::clone(&scheduled);
            glib::idle_add_once(move || {
                scheduled.store(false, Ordering::SeqCst);
                let page = DOCUMENT_PAGES
                    .with(|pages| pages.borrow().get(&id).and_then(|weak| weak.upgrade()));
                if let Some(page) = page {
                    page.check_disk();
                    page.show_external();
                }
            });
        }));
    }

    /// The bottom line and the document's name leave while the writer types,
    /// and come back once the keys pause. Their room stays, so the page never
    /// moves.
    fn rest_chrome(self: &Rc<Self>) {
        let generation = self.typing_generation.get().wrapping_add(1);
        self.typing_generation.set(generation);
        if !self.bottom.has_css_class("typing") {
            self.bottom.add_css_class("typing");
        }
        if !self.document_name.has_css_class("typing") {
            self.document_name.add_css_class("typing");
        }
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(TYPING_REST, move || {
            if let Some(page) = weak.upgrade() {
                if page.typing_generation.get() == generation {
                    page.bottom.remove_css_class("typing");
                    page.document_name.remove_css_class("typing");
                    crate::ui::fade_in(&page.bottom);
                    crate::ui::fade_in(&page.document_name);
                }
            }
        });
    }

    fn schedule_restyle(self: &Rc<Self>) {
        let generation = self.restyle_generation.get().wrapping_add(1);
        self.restyle_generation.set(generation);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(30), move || {
            if let Some(page) = weak.upgrade() {
                if page.restyle_generation.get() == generation {
                    page.restyle_now();
                }
            }
        });
    }

    fn schedule_status(self: &Rc<Self>) {
        let generation = self.status_generation.get().wrapping_add(1);
        self.status_generation.set(generation);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(140), move || {
            if let Some(page) = weak.upgrade() {
                if page.status_generation.get() == generation {
                    page.update_status(true);
                }
            }
        });
    }

    fn buffer_text(&self) -> String {
        self.buffer
            // Hidden characters (citation syntax) are part of the file text.
            .text(&self.buffer.start_iter(), &self.buffer.end_iter(), true)
            .to_string()
    }

    fn mark_dirty_range(&self, start: &gtk::TextIter, end: &gtk::TextIter) {
        if !self.has_dirty.get() {
            self.buffer.move_mark(&self.dirty_start, start);
            self.buffer.move_mark(&self.dirty_end, end);
            self.has_dirty.set(true);
        } else {
            let cur_start = self.buffer.iter_at_mark(&self.dirty_start);
            let cur_end = self.buffer.iter_at_mark(&self.dirty_end);
            if start.offset() < cur_start.offset() {
                self.buffer.move_mark(&self.dirty_start, start);
            }
            if end.offset() > cur_end.offset() {
                self.buffer.move_mark(&self.dirty_end, end);
            }
        }
    }

    fn restyle_now(&self) {
        self.restyle_dirty();
        self.sync_cites();
        self.sync_caret_line();
        // Markdown tags and focus tags are separate; after a paint the focus
        // state only needs the cheap incremental check.
        self.sync_focus();
    }

    fn restyle_full(&self) {
        self.has_dirty.set(false);
        self.dirty_needs_strip.set(false);
        let text = self.buffer_text();
        {
            let mut cache = self.line_cache.borrow_mut();
            cache.rebuild(&text);
        }

        let open = self.cite_under_cursor();
        self.cite_open.set(open);
        let caret = self.cursor_line();
        self.caret_line.set(caret);

        let start = self.buffer.start_iter();
        let end = self.buffer.end_iter();
        self.tags.strip_range(&self.buffer, &start, &end);

        let cache = self.line_cache.borrow();
        let mut line_offset = 0usize;
        for (line_idx, cached) in cache.lines.iter().enumerate() {
            if !cached.spans.is_empty() {
                let line_open = open.filter(|c| c.line == line_idx);
                self.tags.paint_line(
                    &self.buffer,
                    line_offset,
                    cached,
                    line_open,
                    caret == Some(line_idx),
                );
            }
            line_offset += cached.char_len + cached.break_len;
        }
        drop(cache);
        self.sync_focus();
        self.spell_all();
    }

    fn restyle_dirty(&self) {
        if !self.has_dirty.get() {
            return;
        }
        self.has_dirty.set(false);
        let needs_strip = self.dirty_needs_strip.replace(false);

        let start_iter = self.buffer.iter_at_mark(&self.dirty_start);
        let end_iter = self.buffer.iter_at_mark(&self.dirty_end);
        let start_line = start_iter.line().max(0) as usize;
        let new_end_line = end_iter.line().max(0) as usize;
        let new_line_count = self.buffer.line_count().max(1) as usize;

        let old_line_count = self.line_cache.borrow().lines.len();
        if old_line_count == 0
            || start_line >= old_line_count
            || start_line > new_end_line
            || new_end_line >= new_line_count
        {
            self.restyle_full();
            return;
        }

        let delta_lines = new_line_count as isize - old_line_count as isize;
        let old_end_line_signed = new_end_line as isize - delta_lines;
        if old_end_line_signed < start_line as isize
            || old_end_line_signed as usize >= old_line_count
        {
            self.restyle_full();
            return;
        }
        let old_end_line = old_end_line_signed as usize;

        let from = self
            .buffer
            .iter_at_line(start_line as i32)
            .unwrap_or_else(|| self.buffer.start_iter());
        let (text_to, trailing_break_len) = if new_end_line + 1 < new_line_count {
            let next = self
                .buffer
                .iter_at_line((new_end_line + 1) as i32)
                .unwrap_or_else(|| self.buffer.end_iter());
            let mut line_end = self
                .buffer
                .iter_at_line(new_end_line as i32)
                .unwrap_or_else(|| self.buffer.start_iter());
            if !line_end.ends_line() {
                line_end.forward_to_line_end();
            }
            let break_len = (next.offset() - line_end.offset()).max(0) as usize;
            (line_end, break_len)
        } else {
            (self.buffer.end_iter(), 0)
        };
        let dirty_text = self.buffer.text(&from, &text_to, true);

        let old_cite = self.cite_open.get();
        let mut cache_mismatch = false;
        // A fence typed or removed turns every line below into code or prose.
        let mut fences_changed = self.line_cache.borrow().lines[start_line..=old_end_line]
            .iter()
            .any(|line| line.fence.is_some());
        let can_skip_strip = {
            let mut cache = self.line_cache.borrow_mut();
            let single_line_no_newlines =
                delta_lines == 0 && start_line == new_end_line && old_end_line == start_line;
            let old_had_no_spans = !needs_strip
                && single_line_no_newlines
                && cache.lines[start_line].spans.is_empty()
                && old_cite.map(|c| c.line) != Some(start_line);
            let replaced_count =
                cache.replace_lines(start_line, old_end_line, &dirty_text, trailing_break_len);
            if replaced_count != new_end_line - start_line + 1
                || cache.lines.len() != new_line_count
            {
                cache_mismatch = true;
                false
            } else {
                let new_has_no_spans =
                    single_line_no_newlines && cache.lines[start_line].spans.is_empty();
                old_had_no_spans && new_has_no_spans
            }
        };

        if cache_mismatch {
            self.restyle_full();
            return;
        }

        if !can_skip_strip {
            let strip_to = if new_end_line + 1 < new_line_count {
                self.buffer
                    .iter_at_line((new_end_line + 1) as i32)
                    .unwrap_or_else(|| self.buffer.end_iter())
            } else {
                self.buffer.end_iter()
            };
            self.tags.strip_range(&self.buffer, &from, &strip_to);
        }

        fences_changed |= self.line_cache.borrow().lines[start_line..=new_end_line]
            .iter()
            .any(|line| line.fence.is_some());

        let new_cite = self.cite_under_cursor();
        self.cite_open.set(new_cite);
        // The line that showed its syntax moves with inserted or removed
        // lines above it, so `sync_caret_line` repaints the right one.
        let caret = self.cursor_line();
        if let Some(old) = self.caret_line.get() {
            if old > old_end_line {
                self.caret_line
                    .set(Some((old as isize + delta_lines).max(0) as usize));
            } else if old >= start_line {
                // Repainted below with the current caret.
                self.caret_line.set(caret);
            }
        }

        let shifted_old_cite = old_cite.and_then(|c| {
            if c.line < start_line {
                Some(c)
            } else if c.line > old_end_line {
                let shifted_line = (c.line as isize + delta_lines) as usize;
                Some(OpenCite {
                    line: shifted_line,
                    rel_start: c.rel_start,
                    rel_end: c.rel_end,
                })
            } else {
                None
            }
        });

        let cache = self.line_cache.borrow();
        let mut line_offset = from.offset().max(0) as usize;
        for (line_idx, cached) in (start_line..).zip(&cache.lines[start_line..=new_end_line]) {
            if !cached.spans.is_empty() {
                let line_open = new_cite.filter(|c| c.line == line_idx);
                self.tags.paint_line(
                    &self.buffer,
                    line_offset,
                    cached,
                    line_open,
                    caret == Some(line_idx),
                );
            }
            line_offset += cached.char_len + cached.break_len;
        }

        if let Some(old_c) = shifted_old_cite {
            if Some(old_c) != new_cite {
                self.repaint_single_line(
                    &cache,
                    old_c.line,
                    new_cite.filter(|c| c.line == old_c.line),
                );
            }
        }
        if let Some(new_c) = new_cite {
            let already_painted_old = shifted_old_cite
                .is_some_and(|old_c| old_c.line == new_c.line && Some(old_c) != new_cite);
            if (new_c.line < start_line || new_c.line > new_end_line)
                && Some(new_c) != shifted_old_cite
                && !already_painted_old
            {
                self.repaint_single_line(&cache, new_c.line, Some(new_c));
            }
        }
        drop(cache);

        self.spell_typing.set(true);
        self.spell_caret.set(caret.unwrap_or(0));
        self.spell_lines(start_line, new_end_line + 1);
        if fences_changed {
            self.spell_all();
        }
    }

    /// Follow Settings > Spellcheck and Language. Marks of another setting go
    /// at once; a new dictionary is loaded after a short pause, so the page is
    /// drawn first and walking the Language row loads nothing on the way.
    fn sync_spelling(self: &Rc<Self>) {
        let wanted = {
            let settings = self.settings.borrow();
            crate::spell::dictionary_code(&settings.language).filter(|_| settings.spellcheck)
        };
        if !self.speller.want(wanted) {
            return;
        }
        self.buffer.remove_tag(
            &self.tags.misspelled,
            &self.buffer.start_iter(),
            &self.buffer.end_iter(),
        );
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(250), move || {
            if let Some(page) = weak.upgrade() {
                if page.speller.load(wanted) {
                    page.spell_all();
                }
            }
        });
    }

    /// Check the whole document, a slice at a time while GTK is idle, so a
    /// long manuscript never holds up a key.
    fn spell_all(&self) {
        if !self.speller.ready() {
            return;
        }
        self.buffer
            .move_mark(&self.spell_next, &self.buffer.start_iter());
        if self.spell_pass.replace(true) {
            return;
        }
        let Some(weak) = self.weak.get().cloned() else {
            return;
        };
        glib::idle_add_local(move || {
            let Some(page) = weak.upgrade() else {
                return glib::ControlFlow::Break;
            };
            if page.spell_slice() {
                glib::ControlFlow::Continue
            } else {
                page.spell_pass.set(false);
                glib::ControlFlow::Break
            }
        });
    }

    /// One slice of the document-wide pass. False when it is done.
    fn spell_slice(&self) -> bool {
        const LINES: usize = 100;
        if !self.speller.ready() {
            return false;
        }
        // The line cache is behind the buffer until the pending restyle.
        if self.has_dirty.get() {
            return true;
        }
        let offset = self.buffer.iter_at_mark(&self.spell_next).offset();
        let (first, count) = {
            let cache = self.line_cache.borrow();
            let first = cursor_line_in(&cache, offset).unwrap_or(0);
            (first, cache.lines.len())
        };
        let next = self.spell_lines(first, first + LINES);
        self.buffer
            .move_mark(&self.spell_next, &self.buffer.iter_at_offset(next));
        first + LINES < count
    }

    /// Mark the misspelled words of the cache lines `from..to`; returns the
    /// buffer offset where line `to` starts.
    fn spell_lines(&self, from: usize, to: usize) -> i32 {
        if !self.speller.ready() {
            return 0;
        }
        let cache = self.line_cache.borrow();
        let mut open = None;
        let mut offset = 0i32;
        let caret = self
            .spell_typing
            .get()
            .then(|| self.buffer.cursor_position());
        for (index, line) in cache.lines.iter().enumerate().take(to) {
            let code = markdown::fenced(&mut open, line);
            let next = offset + (line.char_len + line.break_len) as i32;
            if index >= from {
                let start = self.buffer.iter_at_offset(offset);
                let end = self.buffer.iter_at_offset(offset + line.char_len as i32);
                self.buffer.remove_tag(&self.tags.misspelled, &start, &end);
                if !code {
                    let text = self.buffer.text(&start, &end, true);
                    for (word_start, word_end) in self.speller.misspelled(&text) {
                        let word_start = offset + word_start as i32;
                        let word_end = offset + word_end as i32;
                        if caret.is_some_and(|at| (word_start..=word_end).contains(&at)) {
                            continue;
                        }
                        self.buffer.apply_tag(
                            &self.tags.misspelled,
                            &self.buffer.iter_at_offset(word_start),
                            &self.buffer.iter_at_offset(word_end),
                        );
                    }
                }
            }
            offset = next;
        }
        offset
    }

    /// The caret was moved, not typed along: the word it left, and the word it
    /// was typing, are marked now.
    fn spell_caret_moved(&self) {
        if self.has_dirty.get() || !self.speller.ready() {
            return;
        }
        let Some(current) = self.cursor_line() else {
            return;
        };
        let previous = self.spell_caret.replace(current);
        let typing = self.spell_typing.replace(false);
        if typing || previous != current {
            self.spell_lines(previous, previous + 1);
        }
        if previous != current {
            self.spell_lines(current, current + 1);
        }
    }

    fn repaint_single_line(&self, cache: &LineCache, line_idx: usize, line_open: Option<OpenCite>) {
        let Some(cached) = cache.lines.get(line_idx) else {
            return;
        };
        // The cache's own offsets, not GTK's line numbers: a lone `\r`
        // followed later by `\n` is one break to the cache and two to GTK.
        let line_offset: usize = cache.lines[..line_idx]
            .iter()
            .map(|line| line.char_len + line.break_len)
            .sum();
        let from = self.buffer.iter_at_offset(line_offset as i32);
        let to = self
            .buffer
            .iter_at_offset((line_offset + cached.char_len + cached.break_len) as i32);
        self.tags.strip_range(&self.buffer, &from, &to);
        if !cached.spans.is_empty() {
            let caret = cursor_line_in(cache, self.buffer.cursor_position()) == Some(line_idx);
            self.tags
                .paint_line(&self.buffer, line_offset, cached, line_open, caret);
        }
    }

    /// The line-cache line the caret is on.
    fn cursor_line(&self) -> Option<usize> {
        cursor_line_in(&self.line_cache.borrow(), self.buffer.cursor_position())
    }

    /// Show the Markdown syntax on the caret's line only: when the caret
    /// changes line, the line it left hides its syntax again and the line it
    /// entered shows it. Typing on one line costs nothing here.
    fn sync_caret_line(&self) {
        if self.has_dirty.get() {
            return;
        }
        let current = self.cursor_line();
        let previous = self.caret_line.get();
        if current == previous {
            return;
        }
        self.caret_line.set(current);
        let cache = self.line_cache.borrow();
        let open = self.cite_open.get();
        for line in [previous, current].into_iter().flatten() {
            self.repaint_single_line(&cache, line, open.filter(|c| c.line == line));
        }
    }

    fn scroll_to_cursor(&self) {
        scroll_to_cursor(&self.view, &self.buffer);
    }

    /// The citation link the cursor is in or touches. Its raw Markdown is
    /// shown; every other link shows only its small marker.
    fn cite_under_cursor(&self) -> Option<OpenCite> {
        let cursor_pos = self.buffer.cursor_position();
        let iter = self.buffer.iter_at_offset(cursor_pos);
        let line = usize::try_from(iter.line()).ok()?;
        let rel_cursor = usize::try_from(iter.line_offset()).ok()?;
        let cache = self.line_cache.borrow();
        let cached = cache.lines.get(line)?;
        cached
            .cite_links
            .iter()
            .copied()
            .find(|&(rel_start, rel_end)| rel_start <= rel_cursor && rel_cursor <= rel_end)
            .map(|(rel_start, rel_end)| OpenCite {
                line,
                rel_start,
                rel_end,
            })
    }

    /// After a cursor move: redraw only when the cursor entered or left a
    /// citation link, painting at most the one or two affected lines.
    fn sync_cites(&self) {
        if self.has_dirty.get() {
            return;
        }
        let open = self.cite_under_cursor();
        let previous = self.cite_open.get();
        if open == previous {
            return;
        }
        self.cite_open.set(open);
        let cache = self.line_cache.borrow();
        if let Some(old) = previous {
            self.repaint_single_line(&cache, old.line, open.filter(|c| c.line == old.line));
        }
        if let Some(new) = open {
            if previous.is_none_or(|old| old.line != new.line) {
                self.repaint_single_line(&cache, new.line, Some(new));
            }
        }
    }

    /// The body font as Pango will draw it: the first family from the
    /// settings that this system actually has, at the current pixel size.
    fn body_font(&self) -> pango::FontDescription {
        let settings = self.settings.borrow();
        let context = self.view.pango_context();
        let available = context.list_families();
        let resolved = settings
            .font
            .families()
            .iter()
            .find(|wanted| {
                available
                    .iter()
                    .any(|family| family.name().eq_ignore_ascii_case(wanted))
            })
            .copied()
            .unwrap_or(settings.font.families()[0]);
        let mut description = pango::FontDescription::new();
        description.set_family(resolved);
        description.set_absolute_size(
            f64::from(settings.font_size)
                * f64::from(self.view.scale_factor())
                * f64::from(pango::SCALE),
        );
        description
    }

    /// Pango units to logical pixels, the unit CSS and the view margins use.
    fn device_pixels(&self, value: i32) -> f64 {
        f64::from(value) / f64::from(pango::SCALE) / f64::from(self.view.scale_factor())
    }

    fn update_line_height(&self) {
        // The spec asks for 1.6 line height. GtkTextView has no line-height
        // property, so split the difference between the font's own metrics
        // and the target across pixels-above-lines and pixels-below-lines.
        let metrics = self
            .view
            .pango_context()
            .metrics(Some(&self.body_font()), None);
        let natural = self.device_pixels(metrics.height());
        let target = f64::from(self.settings.borrow().font_size) * LINE_HEIGHT;
        let extra = (target - natural).max(0.0).round() as i32;
        let above = extra / 2;
        let below = extra - above;
        if self.view.pixels_above_lines() != above || self.view.pixels_below_lines() != below {
            self.view.set_pixels_above_lines(above);
            self.view.set_pixels_below_lines(below);
        }
        // Wrapped lines inside one paragraph get the same rhythm instead of
        // the text view's separate inside-wrap spacing.
        if self.view.pixels_inside_wrap() != extra {
            self.view.set_pixels_inside_wrap(extra);
        }
    }

    fn update_column_width(&self) {
        // ~70 average characters of body text (spec/03-ui.md), measured with
        // the actual body font and size, so the column survives Ctrl+= and
        // font changes. The view's 32 px side margins are added on top.
        let metrics = self
            .view
            .pango_context()
            .metrics(Some(&self.body_font()), None);
        let char_width = self.device_pixels(metrics.approximate_char_width());
        let width = (char_width * COLUMN_CHARACTERS + 64.0)
            .round()
            .clamp(520.0, 1100.0) as i32;
        if self.scroller.width_request() != width {
            self.scroller.set_width_request(width);
        }
        // The bottom line sits under the text column, not at the window edge,
        // so the words and the counts share one vertical line.
        if self.bottom.width_request() != width {
            self.bottom.set_width_request(width);
        }
    }

    /// The margin above the first line: 96 px at 1366×768, a little more on a
    /// taller page, so the text keeps the same proportion of the screen.
    fn editor_top_margin(&self) -> i32 {
        // The page, not the text view, so the proportion is of the window.
        let height = self.widget.height();
        if height < 200 {
            return EDITOR_TOP_MARGIN;
        }
        ((f64::from(height) / 8.0).round() as i32).clamp(EDITOR_TOP_MARGIN, EDITOR_TOP_MARGIN_MAX)
    }

    /// The first line always keeps its top margin; below the text there is
    /// half a viewport of room so the last line can still reach the middle.
    fn update_padding(&self) {
        let height = self.view.height();
        if height < 100 {
            return;
        }
        // The top margin is measured from the top of the page, the name band
        // included, so the first line sits 96 px down at the default size.
        let top = (self.editor_top_margin() - DOCUMENT_NAME_BAND).max(24);
        let bottom = (height / 2).max(80);
        if self.view.top_margin() != top {
            self.view.set_top_margin(top);
        }
        if self.view.bottom_margin() != bottom {
            self.view.set_bottom_margin(bottom);
        }
        // The empty state's one line sits exactly where the text will begin.
        if self.start_hint.margin_top() != top {
            self.start_hint.set_margin_top(top);
        }
    }

    fn focus_enabled(&self) -> bool {
        self.settings.borrow().focus_mode
    }

    /// The paragraph range (character offsets) around the cursor.
    fn paragraph_at(&self, iter: &gtk::TextIter) -> Option<(i32, i32)> {
        let lines = BufferLines {
            buffer: &self.buffer,
        };
        focus::focused_paragraph(&lines, iter.line())
    }

    fn dim(&self, start: i32, end: i32) {
        if start >= end {
            return;
        }
        let from = self.buffer.iter_at_offset(start);
        let to = self.buffer.iter_at_offset(end);
        self.buffer.apply_tag(&self.tags.focus, &from, &to);
    }

    fn undim(&self, start: i32, end: i32) {
        if start >= end {
            return;
        }
        let from = self.buffer.iter_at_offset(start);
        let to = self.buffer.iter_at_offset(end);
        self.buffer.remove_tag(&self.tags.focus, &from, &to);
    }

    /// Drop every focus tag and forget the paragraph at full strength.
    fn reset_focus(&self) {
        let start = self.buffer.start_iter();
        let end = self.buffer.end_iter();
        self.buffer.remove_tag(&self.tags.focus, &start, &end);
        self.focus_previous.set(None);
    }

    /// Dim every paragraph except the one with the cursor. One pass over the
    /// document, used when focus mode is switched on and after a load.
    fn reapply_focus(&self) {
        self.reset_focus();
        if !self.focus_enabled() {
            return;
        }
        let lines = BufferLines {
            buffer: &self.buffer,
        };
        let count = lines.count();
        let cursor = self.buffer.iter_at_mark(&self.buffer.get_insert());
        let current = self.paragraph_at(&cursor);
        let mut line = 0;
        while line < count {
            if !lines.is_blank(line) {
                if let Some((start, end)) = focus::paragraph_range(&lines, line) {
                    if Some((start, end)) != current {
                        self.dim(start, end);
                    }
                    line = self.buffer.iter_at_offset(end).line();
                }
            }
            line += 1;
        }
        self.focus_previous.set(current);
    }

    /// Keep focus mode current after a cursor move or an edit. Only the
    /// paragraph that was left and the one entered are touched, so this stays
    /// cheap on a long document.
    fn sync_focus(&self) {
        if !self.focus_enabled() {
            if self.focus_previous.get().is_some() {
                self.reset_focus();
            }
            return;
        }
        if self.focus_previous.get().is_none() {
            self.reapply_focus();
            return;
        }
        let cursor = self.buffer.iter_at_mark(&self.buffer.get_insert());
        let Some(current) = self.paragraph_at(&cursor) else {
            return;
        };
        let previous = self.focus_previous.get();
        if previous == Some(current) {
            return;
        }
        let ops = focus::retag(previous, current);
        if let Some((start, end)) = ops.dim {
            self.dim(start, end);
        }
        // The paragraph under the cursor is always at full strength, which
        // also repairs the merge after Backspace or Delete.
        if let Some((start, end)) = ops.clear {
            self.undim(start, end);
        }
        self.focus_previous.set(Some(current));
    }

    pub(crate) fn toggle_focus_mode(self: &Rc<Self>) {
        {
            let mut settings = self.settings.borrow_mut();
            settings.focus_mode = !settings.focus_mode;
        }
        self.save_settings();
        self.reapply_focus();
    }

    pub fn focus_editor(&self) {
        self.view.grab_focus();
    }

    /// A one-line note above the bottom line. Used for the low-battery
    /// warnings and for "Quotes need a Nostos account" until WP9.
    pub fn flash_note(self: &Rc<Self>, text: &str, seconds: u64) {
        let generation = self.note_generation.get().wrapping_add(1);
        self.note_generation.set(generation);
        self.note.set_text(text);
        self.note.set_visible(true);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(seconds), move || {
            if let Some(page) = weak.upgrade() {
                if page.note_generation.get() == generation {
                    page.note.set_visible(false);
                }
            }
        });
    }

    /// A new battery reading. The bottom line always updates; when the writer
    /// hid it, the 10 % and 5 % notes still appear for five seconds.
    pub fn on_battery(self: &Rc<Self>) {
        self.refresh_status();
        if self.settings.borrow().show_bottom_line {
            return;
        }
        let status = self.battery.percent();
        let charging = self.battery.charging();
        if !self.battery.present() {
            return;
        }
        let due = self.battery_hint.borrow_mut().observe(status, charging);
        if let Some(percent) = due {
            self.flash_note(
                &trf("editor.battery_note", &[("percent", &percent.to_string())]),
                BATTERY_NOTE_SECONDS,
            );
        }
    }

    /// Flush and report the error instead of only printing it, for History's
    /// replace-the-file flow and before the window closes.
    pub fn flush_now(self: &Rc<Self>) -> Result<(), String> {
        if let Some(doc) = self.doc.borrow().as_ref() {
            if let Err(error) = doc.flush() {
                let message = error.to_string();
                self.save_error.set(true);
                self.refresh_status();
                self.refresh_storage();
                return Err(message);
            }
        }
        self.save_stats();
        if let Err(error) = crate::store::settle() {
            let message = error.to_string();
            self.save_error.set(true);
            self.refresh_status();
            self.refresh_storage();
            return Err(message);
        }
        self.save_error.set(false);
        self.refresh_status();
        self.refresh_storage();
        Ok(())
    }

    /// Replace the whole document with `text` as a normal journaled edit.
    /// History uses this to apply an old version; the change is saved before
    /// returning so the next commit sees it.
    pub fn replace_text(self: &Rc<Self>, text: &str) -> Result<(), String> {
        if self.doc.borrow().is_none() {
            return Err(tr("editor.no_file").to_owned());
        }
        self.loading.set(false);
        self.buffer.set_text(text);
        self.focus_previous.set(None);
        let words = stats::count_words(text);
        self.last_words.set(words);
        self.update_status(false);
        if let Some(doc) = self.doc.borrow().as_ref() {
            doc.flush().map_err(|error| error.to_string())?;
        }
        let end = self.buffer.end_iter();
        self.buffer.place_cursor(&end);
        self.restyle_now();
        self.update_status(false);
        self.scroll_to_cursor();
        self.update_start_hint();
        Ok(())
    }

    /// The text view, for the Quotes palette to anchor at the caret.
    pub fn view(&self) -> sourceview::View {
        self.view.clone()
    }

    pub fn buffer(&self) -> sourceview::Buffer {
        self.buffer.clone()
    }

    /// Replace the characters `from..to` (buffer offsets) with a block, the
    /// way the Quotes palette replaces `@query` with a quote and its citation.
    /// It is one undo step: undo brings the replaced text back.
    ///
    /// When the block does not start its line, it starts a new paragraph and
    /// the spaces that stood before the replaced text are dropped.
    pub fn replace_with_block(
        self: &Rc<Self>,
        range: Option<(i32, i32)>,
        block: &str,
    ) -> Result<(), String> {
        if self.doc.borrow().is_none() {
            return Err(tr("editor.no_file").to_owned());
        }
        if block.is_empty() {
            return Ok(());
        }
        self.loading.set(false);
        place_block(&self.buffer, range, block);
        self.restyle_now();
        self.last_words.set(self.line_cache.borrow().total_words);
        self.update_status(false);
        if let Some(doc) = self.doc.borrow().as_ref() {
            doc.flush().map_err(|error| error.to_string())?;
        }
        self.scroll_to_cursor();
        Ok(())
    }

    pub fn current_rel(&self) -> Option<PathBuf> {
        self.current.borrow().clone()
    }

    /// The start of the open document, when that is `rel`: what "Your writing"
    /// shows on its page, with the words that are not on the disk yet.
    pub(crate) fn opening_of(&self, rel: &Path) -> Option<String> {
        if self.current.borrow().as_deref() != Some(rel) || !self.has_document() {
            return None;
        }
        let end = self.buffer.iter_at_offset(crate::paper::READ_BYTES as i32);
        Some(
            self.buffer
                .text(&self.buffer.start_iter(), &end, true)
                .to_string(),
        )
    }

    pub fn has_document(&self) -> bool {
        self.doc.borrow().is_some()
    }

    /// The open document's name alone, for the way back on every screen.
    pub(crate) fn document_title(&self) -> String {
        self.current
            .borrow()
            .as_deref()
            .map(crate::files::editable_name)
            .unwrap_or_else(|| tr("palette.back").to_owned())
    }

    /// The document's name, without its extension, plus its folder when it
    /// has one. It is the only name on the editor screen.
    fn update_document_name(&self) {
        let Some(current) = self.current.borrow().clone() else {
            self.document_name.set_text("");
            self.document_name.set_visible(false);
            return;
        };
        let file = current
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut text = display_name(&file);
        if let Some(folder) = current.parent().filter(|path| !path.as_os_str().is_empty()) {
            text = format!("{} / {text}", folder.to_string_lossy());
        }
        self.document_name.set_text(&text);
        self.document_name.set_visible(true);
    }

    /// Select a range of characters (screenshots, and tests for the selection
    /// colour). A zero `length` places the caret instead.
    pub fn select_range(&self, start: i32, length: i32) {
        let count = self.buffer.char_count();
        let start = start.clamp(0, count);
        let end = (start.saturating_add(length.max(0))).min(count);
        if length > 0 {
            self.buffer.select_range(
                &self.buffer.iter_at_offset(start),
                &self.buffer.iter_at_offset(end),
            );
        } else {
            self.buffer.place_cursor(&self.buffer.iter_at_offset(start));
        }
    }

    /// The screenshot script selects a range or places the caret, so the
    /// selection colour and the typewriter height can be photographed:
    /// `CARREL_SHOT_SELECT="start:length"`.
    fn apply_shot_selection(&self) {
        let Ok(spec) = std::env::var("CARREL_SHOT_SELECT") else {
            return;
        };
        let Some((start, length)) = spec.split_once(':') else {
            return;
        };
        let (Ok(start), Ok(length)) = (start.trim().parse::<i32>(), length.trim().parse::<i32>())
        else {
            return;
        };
        self.select_range(start, length);
    }

    /// The start hint is on screen only in an open, still empty document whose
    /// first key has not been typed.
    fn update_start_hint(&self) {
        let empty = self.doc.borrow().is_some() && self.buffer.char_count() == 0;
        self.start_hint
            .set_visible(empty && !self.start_hint_dismissed.get());
    }

    /// For the tests and the screenshot script.
    /// The dictionary Spellcheck is using.
    #[cfg(test)]
    pub(crate) fn spelling_language(&self) -> Option<&'static str> {
        self.speller.language()
    }

    /// The words under a spelling mark, in document order.
    #[cfg(test)]
    pub(crate) fn misspelled_words(&self) -> Vec<String> {
        let tag = &self.tags.misspelled;
        let mut words = Vec::new();
        let mut at = self.buffer.start_iter();
        while at.starts_tag(Some(tag)) || at.forward_to_tag_toggle(Some(tag)) {
            let mut end = at;
            end.forward_to_tag_toggle(Some(tag));
            words.push(self.buffer.text(&at, &end, true).to_string());
            at = end;
        }
        words
    }

    #[cfg(test)]
    pub(crate) fn start_hint_visible(&self) -> bool {
        self.start_hint.is_visible()
    }

    #[cfg(test)]
    pub(crate) fn document_name_text(&self) -> String {
        self.document_name.text().to_string()
    }

    #[cfg(test)]
    pub(crate) fn is_untitled(&self) -> bool {
        self.untitled.get()
    }

    #[cfg(test)]
    pub(crate) fn bottom_line_text(&self) -> String {
        self.status.text().to_string()
    }

    #[cfg(test)]
    pub(crate) fn applied_css(&self) -> String {
        self.css.to_string()
    }

    #[cfg(test)]
    pub(crate) fn clock_timer_active(&self) -> bool {
        if let Some(id) = self.clock_timer.take() {
            self.clock_timer.set(Some(id));
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub(crate) fn naming_timer_active(&self) -> bool {
        if let Some(id) = self.naming_timer.take() {
            self.naming_timer.set(Some(id));
            true
        } else {
            false
        }
    }

    #[cfg(test)]
    pub(crate) fn chrome_dimmed(&self) -> bool {
        self.bottom.has_css_class("typing")
    }

    #[cfg(test)]
    pub(crate) fn note_text(&self) -> Option<String> {
        self.note.is_visible().then(|| self.note.text().to_string())
    }

    #[cfg(test)]
    pub(crate) fn storage_note_text(&self) -> Option<String> {
        self.storage_note
            .is_visible()
            .then(|| self.storage_note.text().to_string())
    }

    pub fn open_rel(self: &Rc<Self>, rel: &Path) -> Result<(), String> {
        // Flush the open document first, without dropping it. If the disk is
        // full, the old document, its buffer and its pending edits stay open.
        self.flush_before_switch()?;
        let doc = self.store.open_document(rel).map_err(|error| {
            trf(
                "editor.cannot_open",
                &[
                    ("path", &rel.display().to_string()),
                    ("error", &error.to_string()),
                ],
            )
        })?;
        self.wire_document(&doc);
        let text = doc.text();
        let words = stats::count_words(&text);

        *self.doc.borrow_mut() = Some(doc);
        *self.current.borrow_mut() = Some(rel.to_path_buf());
        self.untitled.set(false);
        self.cancel_naming_timer();
        self.save_error.set(false);

        self.loading.set(true);
        self.buffer.set_text(&text);
        self.loading.set(false);
        self.buffer.set_modified(false);
        // `set_text` drops every tag; focus mode starts again from the new
        // document rather than trusting the old paragraph offsets.
        self.focus_previous.set(None);
        self.spell_typing.set(false);

        self.last_words.set(words);
        if let Err(error) = self.store.set_last_file(Some(rel)) {
            eprintln!("carrel: could not remember last file: {error}");
        }

        self.start_hint_dismissed.set(!text.is_empty());
        let end = self.buffer.end_iter();
        self.buffer.place_cursor(&end);
        // A document opens where the writing stopped: at its end. The tests
        // and the screenshot script may move the caret or select a phrase.
        self.apply_shot_selection();
        self.update_document_name();
        self.restyle_full();
        self.update_status(false);
        self.scroll_to_cursor();
        self.update_start_hint();
        self.refresh_storage();
        self.check_disk();
        self.show_external();
        Ok(())
    }

    /// Flush the open document before replacing, creating or closing it.
    /// Returns an error and leaves the document open when saving fails.
    fn flush_before_switch(self: &Rc<Self>) -> Result<(), String> {
        if let Some(doc) = self.doc.borrow().as_ref() {
            if let Err(error) = doc.flush() {
                self.save_error.set(true);
                self.refresh_status();
                self.refresh_storage();
                return Err(trf(
                    "editor.cannot_save_open",
                    &[("error", &error.to_string())],
                ));
            }
        }
        self.save_error.set(false);
        Ok(())
    }

    /// Open the remembered file, else the newest one, else a new untitled file.
    pub fn open_last_or_new(self: &Rc<Self>) -> Result<(), String> {
        if let Some(rel) = self.store.last_file() {
            if self.open_rel(&rel).is_ok() {
                return Ok(());
            }
        }
        if let Ok(Some(rel)) = self.store.most_recent_file() {
            if self.open_rel(&rel).is_ok() {
                return Ok(());
            }
        }
        self.create_new_file()
    }

    pub fn create_new_file(self: &Rc<Self>) -> Result<(), String> {
        self.create_new_file_in(Path::new(""))
    }

    /// Create a new file in `dir` (relative to the writing root). The Files
    /// screen uses this so Ctrl+N inside a folder stays in that folder.
    pub fn create_new_file_in(self: &Rc<Self>, dir: &Path) -> Result<(), String> {
        if self.untitled.get() {
            let same_dir = self
                .current_rel()
                .and_then(|current| current.parent().map(Path::to_path_buf))
                .is_none_or(|parent| parent == dir);
            if same_dir && self.buffer_text().trim().is_empty() {
                // Ctrl+N on a fresh, empty Untitled should not pile up blank
                // files; the writer is already holding a new file.
                return Ok(());
            }
            self.maybe_name_untitled(true);
        }
        // A name still being given up must be free before picking one.
        self.finish_rename();
        // Save the open document first: a full disk must not drop its edits or
        // leave a new empty file behind when the switch cannot happen.
        self.flush_before_switch()?;
        let rel = self
            .store
            .unique_rel_path(dir, "Untitled", "md")
            .map_err(|error| {
                trf(
                    "editor.cannot_choose_name",
                    &[("error", &error.to_string())],
                )
            })?;
        self.store.create_file(&rel).map_err(|error| {
            trf(
                "editor.cannot_create",
                &[
                    ("path", &rel.display().to_string()),
                    ("error", &error.to_string()),
                ],
            )
        })?;
        self.open_rel(&rel)?;
        self.untitled.set(true);
        self.last_edit_at.set(Instant::now());
        Ok(())
    }

    pub fn set_renaming(self: &Rc<Self>, renaming: bool) {
        self.renaming.set(renaming);
        if renaming {
            self.cancel_naming_timer();
        } else {
            self.last_edit_at.set(Instant::now());
            if self.untitled.get() {
                self.schedule_naming_timer();
            }
        }
    }

    /// Wait until a new name is on disk, before a screen lists or moves files.
    pub fn finish_rename(self: &Rc<Self>) {
        if let Some(doc) = self.doc.borrow().as_ref() {
            if let Err(error) = doc.finish_rename() {
                eprintln!("carrel: cannot name file: {error}");
            }
        }
        self.check_disk();
    }

    /// A sync may have written the open file: read it again, off the main
    /// loop. The document's notify callback runs `show_external` when the read
    /// finishes.
    pub fn look_at_disk(self: &Rc<Self>) {
        if let Some(doc) = self.doc.borrow().as_ref() {
            doc.look_at_disk();
        }
        self.check_disk();
        self.show_external();
    }

    /// Show the text a sync wrote to the open file, if it has no unsaved
    /// edits. The caret keeps its place.
    pub(crate) fn show_external(self: &Rc<Self>) {
        let Some(text) = self.doc.borrow().as_ref().and_then(Document::take_external) else {
            return;
        };
        let caret = self.buffer.cursor_position();
        self.loading.set(true);
        // Undo must not bring the replaced text back as if it were typed.
        self.buffer.begin_irreversible_action();
        self.buffer.set_text(&text);
        self.buffer.end_irreversible_action();
        self.loading.set(false);
        self.focus_previous.set(None);
        self.buffer.place_cursor(&self.buffer.iter_at_offset(caret));
        self.last_words.set(stats::count_words(&text));
        self.update_start_hint();
        self.restyle_full();
        self.reapply_focus();
        self.refresh_status();
        self.scroll_to_cursor();
        // A sync can write the first line of an open Untitled.md without a
        // key press. Name it once that text arrives (issue #117 removed the
        // one-second timer that used to do this).
        if self.untitled.get() && !self.renaming.get() && !self.save_error.get() {
            self.maybe_name_untitled(false);
            if self.untitled.get() {
                self.schedule_naming_timer();
            }
        }
    }

    /// Writes happen on other threads; show here that one of them failed.
    fn check_disk(self: &Rc<Self>) {
        let (failed, kept) = match self.doc.borrow().as_ref() {
            Some(doc) => (
                doc.failed(),
                doc.take_rename_error().then(|| doc.rel_path()),
            ),
            None => return,
        };
        if let Some(rel) = kept {
            if let Err(error) = self.store.set_last_file(Some(&rel)) {
                eprintln!("carrel: could not remember last file: {error}");
            }
            let untitled = rel
                .file_stem()
                .is_some_and(|stem| stem.to_string_lossy().starts_with("Untitled"));
            self.untitled.set(untitled);
            *self.current.borrow_mut() = Some(rel);
            self.update_document_name();
        }
        let changed = if failed {
            !self.save_error.replace(true)
        } else {
            self.save_error.replace(false)
        };
        if changed {
            self.refresh_status();
            if self.widget.is_mapped() {
                self.refresh_storage();
            }
            if !failed && self.untitled.get() && !self.renaming.get() {
                self.schedule_naming_timer();
            }
        }
    }

    fn set_storage_note(&self, text: Option<String>) {
        match text {
            Some(text) => {
                if self.storage_note.text() != text {
                    self.storage_note.set_text(&text);
                }
                self.storage_note.set_visible(true);
            }
            None => self.storage_note.set_visible(false),
        }
    }

    fn apply_storage_result(&self, result: io::Result<StorageInfo>) {
        let out_of_space = self
            .doc
            .borrow()
            .as_ref()
            .is_some_and(Document::out_of_space);
        let text = if out_of_space {
            Some(tr("storage.full_line").to_owned())
        } else {
            result.ok().and_then(storage::low_line)
        };
        self.set_storage_note(text);
    }

    /// Ask for a storage reading, coalesced so at most one background probe
    /// runs at a time. Fixed and test probes answer immediately.
    pub(crate) fn refresh_storage(self: &Rc<Self>) {
        if self
            .doc
            .borrow()
            .as_ref()
            .is_some_and(Document::out_of_space)
        {
            self.set_storage_note(Some(tr("storage.full_line").to_owned()));
            return;
        }
        if self.storage_in_flight.replace(true) {
            self.storage_again.set(true);
            return;
        }
        let weak = Rc::downgrade(self);
        self.storage_probe.fetch(self.store.root(), move |result| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            page.storage_in_flight.set(false);
            page.apply_storage_result(result);
            if page.storage_again.replace(false) {
                page.refresh_storage();
            }
        });
    }

    /// Name a new file from its first line once the writer pauses. Forced on
    /// exit so a one-line note still gets a real name.
    pub fn maybe_name_untitled(self: &Rc<Self>, force: bool) {
        if !self.untitled.get() || self.renaming.get() {
            return;
        }
        // While a save or rename is failing, auto-naming waits for space
        // instead of retrying every second and flipping the path.
        if !force && self.save_error.get() {
            return;
        }
        if !force && self.last_edit_at.get().elapsed() < Duration::from_millis(1500) {
            return;
        }
        let Some(current) = self.current_rel() else {
            return;
        };
        let stem = current
            .file_stem()
            .map(|stem| stem.to_string_lossy().to_string())
            .unwrap_or_default();
        if !stem.starts_with("Untitled") {
            self.untitled.set(false);
            self.cancel_naming_timer();
            return;
        }
        let text = self.buffer_text();
        let Some(title) = naming::title_from_first_line(&text) else {
            return;
        };
        if title == stem {
            return;
        }
        let dir = current
            .parent()
            .unwrap_or_else(|| Path::new(""))
            .to_path_buf();
        let target = match self.store.unique_rel_path(&dir, &title, "md") {
            Ok(target) => target,
            Err(error) => {
                eprintln!("carrel: cannot name file: {error}");
                return;
            }
        };

        // The writer is typing: the save and the rename happen on the
        // document's own thread, and the buffer, cursor and undo stay.
        if let Some(doc) = self.doc.borrow().as_ref() {
            doc.rename_later(
                target.clone(),
                self.store.root().join(&target),
                self.store.journal_path(&target),
            );
            if force {
                if let Err(error) = doc.flush() {
                    eprintln!("carrel: cannot name {}: {error}", current.display());
                    self.save_error.set(true);
                    self.refresh_status();
                    self.refresh_storage();
                    return;
                }
                self.save_error.set(false);
            }
        }
        *self.current.borrow_mut() = Some(target.clone());
        self.untitled.set(false);
        self.cancel_naming_timer();
        if let Err(error) = self.store.set_last_file(Some(&target)) {
            eprintln!("carrel: could not remember last file: {error}");
        }
        self.update_document_name();
    }

    /// Rename the currently open document in place, keeping the buffer,
    /// cursor position, and undo history intact.
    pub fn rename_current(self: &Rc<Self>, raw_name: &str) -> Result<PathBuf, String> {
        self.finish_rename();
        let Some(source) = self.current_rel() else {
            return Err(tr("editor.no_file").to_owned());
        };
        let name = crate::files::validate_entry_name(raw_name).map_err(|key| tr(key).to_owned())?;
        let new_name = crate::files::ensure_document_extension(name, &source, true);
        let target = source
            .parent()
            .map_or_else(|| PathBuf::from(&new_name), |parent| parent.join(&new_name));
        if target == source {
            self.untitled.set(false);
            self.cancel_naming_timer();
            return Ok(target);
        }
        if self.store.root().join(&target).exists() {
            return Err(trf("editor.exists", &[("name", &display_name(&new_name))]));
        }

        if let Some(doc) = self.doc.borrow().as_ref() {
            doc.flush().map_err(|error| {
                trf(
                    "editor.cannot_save_rename",
                    &[("error", &error.to_string())],
                )
            })?;
            self.save_error.set(false);
            self.refresh_status();
        }
        let old_doc = self.doc.borrow_mut().take();
        drop(old_doc);

        match self.store.rename(&source, &target) {
            Ok(()) => {
                *self.current.borrow_mut() = Some(target.clone());
                self.untitled.set(false);
                if let Err(error) = self.store.set_last_file(Some(&target)) {
                    eprintln!("carrel: could not remember last file: {error}");
                }
                self.update_document_name();
                match self.store.open_document(&target) {
                    Ok(doc) => {
                        self.wire_document(&doc);
                        *self.doc.borrow_mut() = Some(doc);
                        self.cancel_naming_timer();
                        Ok(target)
                    }
                    Err(error) => {
                        self.save_error.set(true);
                        self.refresh_status();
                        Err(trf(
                            "editor.cannot_reopen",
                            &[
                                ("path", &target.display().to_string()),
                                ("error", &error.to_string()),
                            ],
                        ))
                    }
                }
            }
            Err(error) => {
                let rename_error = trf("editor.cannot_rename", &[("error", &error.to_string())]);
                match self.store.open_document(&source) {
                    Ok(doc) => {
                        self.wire_document(&doc);
                        *self.doc.borrow_mut() = Some(doc);
                        Err(rename_error)
                    }
                    Err(reopen_error) => {
                        self.save_error.set(true);
                        self.refresh_status();
                        Err(format!(
                            "{rename_error}; {}",
                            trf(
                                "editor.cannot_reopen",
                                &[
                                    ("path", &source.display().to_string()),
                                    ("error", &reopen_error.to_string()),
                                ]
                            )
                        ))
                    }
                }
            }
        }
    }

    /// Detach the open document after it has been flushed successfully.
    fn close_document(&self) {
        if let Some(doc) = self.doc.borrow_mut().take() {
            debug_assert!(!doc.is_dirty(), "close_document requires a clean flush");
        }
        *self.current.borrow_mut() = None;
        self.untitled.set(false);
        self.cancel_naming_timer();
        self.document_name.set_text("");
        self.document_name.set_visible(false);
    }

    /// Close the open document if `path` is it, or is a folder containing it.
    /// Flushes first and leaves the document open when the flush fails.
    /// Returns the old path so the caller can reopen it after a move.
    pub fn close_if_affected(self: &Rc<Self>, path: &Path) -> Result<Option<PathBuf>, String> {
        let Some(current) = self.current_rel() else {
            return Ok(None);
        };
        if current == path || current.starts_with(path) {
            self.flush_before_switch()?;
            self.close_document();
            Ok(Some(current))
        } else {
            Ok(None)
        }
    }

    pub fn flush(self: &Rc<Self>) {
        if let Some(doc) = self.doc.borrow().as_ref() {
            match doc.flush() {
                Ok(()) => {
                    self.save_error.set(false);
                }
                Err(error) => {
                    eprintln!("carrel: flush failed: {error}");
                    self.save_error.set(true);
                }
            }
        }
        self.save_stats();
        if let Err(error) = crate::store::settle() {
            eprintln!("carrel: could not save: {error}");
            self.save_error.set(true);
        }
        self.refresh_status();
        if self.widget.is_mapped() {
            self.refresh_storage();
        }
    }

    fn save_settings(&self) {
        if let Err(error) = self.settings.borrow().save_later(self.store.root()) {
            eprintln!("carrel: could not save settings: {error}");
        }
    }

    fn create_stats(&self) -> DailyStats {
        DailyStats {
            date: self.today_date.borrow().clone(),
            words: self.today_words.get(),
        }
    }

    pub fn save_stats(&self) {
        let stats = self.create_stats();
        if let Err(error) = self.stats_writer.flush(&stats) {
            eprintln!("carrel: could not save word count: {error}");
        }
        self.stats_saved_at.set(Instant::now());
    }

    fn save_stats_async(&self) {
        let stats = self.create_stats();
        self.stats_writer.enqueue(stats);
        self.stats_saved_at.set(Instant::now());
    }

    fn rollover_if_needed(&self) {
        let today = time::date(&self.settings.borrow().time_zone);
        if today.is_empty() || today == *self.today_date.borrow() {
            return;
        }
        self.today_date.replace(today);
        self.today_words.set(0);
        self.save_stats_async();
    }

    fn update_status(&self, count_delta: bool) {
        self.rollover_if_needed();
        if self.has_dirty.get() {
            self.restyle_now();
        }
        let words = self.line_cache.borrow().total_words;
        if count_delta {
            let previous = self.last_words.get();
            let delta = words as i64 - previous as i64;
            self.today_words
                .set(stats::add_delta(self.today_words.get(), delta));
        }
        self.last_words.set(words);
        self.refresh_status();
        if count_delta && self.stats_saved_at.get().elapsed() >= Duration::from_secs(5) {
            self.save_stats_async();
        }
    }

    fn refresh_status(&self) {
        let settings = self.settings.borrow();
        let numbers = settings.goal_display == GoalDisplay::Numbers;
        let mut parts = Vec::new();
        if numbers {
            parts.push(trn(
                "editor.words",
                self.last_words.get(),
                &stats::format_number(self.last_words.get()),
                &[],
            ));
            parts.push(trf(
                "editor.today",
                &[
                    ("today", &stats::format_number(self.today_words.get())),
                    (
                        "goal",
                        &stats::format_number(u64::from(settings.daily_goal)),
                    ),
                ],
            ));
        }
        // A desktop or a virtual machine has no battery: say nothing rather
        // than "No battery", which is only noise on a writing screen.
        if self.battery.present() {
            parts.push(self.battery.label());
        }
        if settings.clock {
            if let Some(time) = time::clock_text(&settings.time_zone) {
                parts.push(time);
            }
        }
        let mut line = parts.join(" · ");
        if self.save_error.get() {
            line.push_str(" · ");
            line.push_str(tr("editor.not_saved"));
        }
        self.status.set_text(&line);

        // Goal progress: numbers on the bottom line, or the hairline along
        // the bottom edge. It is full, never over-full, at the goal.
        self.hairline.set_visible(!numbers);
        self.hairline_fraction.set(goal::hairline_fraction(
            self.today_words.get(),
            settings.daily_goal,
        ));
        self.hairline.queue_draw();
    }

    pub(crate) fn change_font(self: &Rc<Self>, larger: bool) {
        let (changed, size) = {
            let mut settings = self.settings.borrow_mut();
            let changed = if larger {
                settings.larger_font()
            } else {
                settings.smaller_font()
            };
            (changed, settings.font_size)
        };
        if changed {
            self.save_settings();
            self.reapply_style();
        }
        self.flash_note(&trf("flash.text_size", &[("size", &size.to_string())]), 2);
    }

    pub(crate) fn toggle_bottom_line(self: &Rc<Self>) {
        let visible = {
            let mut settings = self.settings.borrow_mut();
            settings.show_bottom_line = !settings.show_bottom_line;
            settings.show_bottom_line
        };
        self.bottom.set_visible(visible);
        if visible {
            self.note.set_visible(false);
        } else {
            // Hiding the line at 10 % or 5 % should show the note at once,
            // without waiting for the next 30-second battery poll.
            self.on_battery();
        }
        self.save_settings();
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_millis(50), move || {
            if let Some(page) = weak.upgrade() {
                page.update_padding();
                page.scroll_to_cursor();
            }
        });
    }

    /// Called by the app after a theme or font change.
    pub fn reapply_style(self: &Rc<Self>) {
        let palette = theme::palette(&self.settings.borrow());
        theme::apply(&self.css, &self.settings.borrow());
        self.tags.update_colors(&palette);
        self.tags.update_metrics(self.settings.borrow().font_size);
        *self.hairline_color.borrow_mut() = theme::rgb(palette.accent);
        self.bottom
            .set_visible(self.settings.borrow().show_bottom_line);
        self.update_line_height();
        self.update_column_width();
        self.sync_spelling();
        self.restyle_full();
        // Document-wide, but only on a theme, font or settings change; typing
        // and cursor movement use the incremental `sync_focus`.
        self.reapply_focus();
        self.refresh_status();
        self.sync_clock_timer();
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(page) = weak.upgrade() {
                page.update_padding();
                page.update_column_width();
            }
        });
    }
}

/// Put `block` at the caret, replacing the characters `range` first, as one
/// user action (one undo step). See [`EditorPage::replace_with_block`].
pub fn place_block(buffer: &sourceview::Buffer, range: Option<(i32, i32)>, block: &str) {
    buffer.begin_user_action();
    if let Some((from, to)) = range {
        let mut start = buffer.iter_at_offset(from);
        let mut end = buffer.iter_at_offset(to);
        buffer.delete(&mut start, &mut end);
        buffer.place_cursor(&buffer.iter_at_offset(from));
    }
    let mut cursor = buffer.iter_at_mark(&buffer.get_insert());
    if range.is_some() && cursor.line_offset() > 0 {
        // `word @quote` leaves `word ` behind: take the trailing spaces back,
        // so the paragraph break does not carry them.
        let mut line_start = cursor;
        line_start.set_line_offset(0);
        let before = buffer.text(&line_start, &cursor, false);
        let trimmed = before.trim_end_matches([' ', '\u{00A0}']);
        let removed = before.chars().count() - trimmed.chars().count();
        if removed > 0 {
            let mut from = buffer.iter_at_offset(cursor.offset() - removed as i32);
            buffer.delete(&mut from, &mut cursor);
            cursor = buffer.iter_at_mark(&buffer.get_insert());
        }
    }
    let at_line_start = cursor.line_offset() == 0;
    let at_end = cursor.offset() == buffer.end_iter().offset();
    let next_is_newline = cursor.char() == '\n';
    let prefix = if at_line_start { "" } else { "\n\n" };
    let suffix = if at_end || next_is_newline { "" } else { "\n" };
    buffer.insert_at_cursor(&format!("{prefix}{block}{suffix}"));
    buffer.end_user_action();
}

/// Keep the caret line at the same height once it is past the middle of the
/// page: the text travels under it, the line stays put. GTK validates the
/// layout before it applies this scroll, so a line that was just inserted
/// counts, and aligning at half the page clamps to the top for the first half
/// of a file — the first line keeps its margin without a special case.
fn scroll_to_cursor(view: &sourceview::View, buffer: &sourceview::Buffer) {
    let view = view.clone();
    let buffer = buffer.clone();
    glib::idle_add_local_once(move || {
        let mark = buffer.get_insert();
        view.scroll_to_mark(&mark, 0.0, true, 0.0, TYPEWRITER_LINE);
    });
}

/// The index of the cached line holding character `cursor`, by the cache's
/// own offsets (the caret at the very end belongs to the last line).
fn cursor_line_in(cache: &LineCache, cursor: i32) -> Option<usize> {
    let cursor = usize::try_from(cursor).ok()?;
    let mut start = 0usize;
    let last = cache.lines.len().checked_sub(1)?;
    for (index, line) in cache.lines.iter().enumerate() {
        let end = start + line.char_len + line.break_len;
        if cursor < end || index == last {
            return Some(index);
        }
        start = end;
    }
    None
}

struct Tags {
    bold: gtk::TextTag,
    italic: gtk::TextTag,
    dim: gtk::TextTag,
    quote: gtk::TextTag,
    cite: gtk::TextTag,
    /// Quoted words in a citation link: not shrunk, only underlined.
    cite_text: gtk::TextTag,
    /// Citation link syntax (brackets and target) while the cursor is away.
    hidden: gtk::TextTag,
    headings: Vec<gtk::TextTag>,
    /// Focus mode: everything but the cursor's paragraph, at 35 % opacity.
    focus: gtk::TextTag,
    /// Spellcheck. The speller applies it, so a restyle leaves it alone.
    misspelled: gtk::TextTag,
}

impl Tags {
    fn new(buffer: &sourceview::Buffer, palette: &theme::Palette, font_size: u32) -> Self {
        let table = buffer.tag_table();
        let make = |name: &str| {
            let tag = gtk::TextTag::new(Some(name));
            let _ = table.add(&tag);
            tag
        };

        let bold = make("carrel-bold");
        bold.set_weight(700);

        let italic = make("carrel-italic");
        italic.set_style(pango::Style::Italic);

        let dim = make("carrel-dim");
        dim.set_foreground(Some(&palette.dim()));

        let quote = make("carrel-quote");
        // A tag's left margin replaces the view's (32 px), so add the quote
        // indent to it; wrapped lines then line up with the first line. The
        // right margin keeps it a little narrower than the page. The indent and
        // the italic are enough to mark the quoted voice: no tint, no rule.
        quote.set_left_margin(32 + 30);
        quote.set_right_margin(20);
        quote.set_style(pango::Style::Italic);

        let cite = make("carrel-cite");
        // Small and raised, but a full digit: at 0.72 the marker reads as a
        // stray mark at 19 px.
        cite.set_scale(0.78);
        // Pango units: about 3 px, which stays inside the line's own ascent
        // at 0.78 scale, so a line with a marker keeps the same height.
        cite.set_rise(3 * pango::SCALE);
        // Citation markers use the dim text colour, not the accent.
        cite.set_foreground(Some(&palette.dim()));

        let cite_text = make("carrel-cite-text");
        cite_text.set_underline(pango::Underline::Single);
        cite_text.set_foreground(Some(&palette.dim()));

        let hidden = make("carrel-cite-hidden");
        hidden.set_invisible(true);

        let focus = make("carrel-focus-dim");
        focus.set_foreground_rgba(Some(&palette.focus_text()));
        // A faded paragraph fades its spelling marks too.
        focus.set_underline_rgba(Some(&palette.focus_text()));

        // The platform's own wavy underline, in the theme's red.
        let misspelled = make("carrel-misspelled");
        misspelled.set_underline(pango::Underline::Error);
        misspelled.set_underline_rgba(gdk::RGBA::parse(palette.danger).ok().as_ref());

        let scales = [1.65, 1.45, 1.28, 1.18, 1.10, 1.05];
        let mut headings = Vec::new();
        for (index, scale) in scales.iter().enumerate() {
            let tag = make(&format!("carrel-heading-{}", index + 1));
            tag.set_scale(*scale);
            tag.set_weight(600);
            headings.push(tag);
        }

        // Priorities must be assigned after every tag is in the table and
        // must be smaller than the number of tags. Markers (dim) win over the
        // style scheme's foreground; focus is last so a dimmed paragraph
        // fades evenly, markers and citations included.
        quote.set_priority(0);
        bold.set_priority(2);
        italic.set_priority(3);
        for tag in &headings {
            tag.set_priority(4);
        }
        cite.set_priority(7);
        cite_text.set_priority(7);
        hidden.set_priority(8);
        dim.set_priority(9);
        misspelled.set_priority(10);
        focus.set_priority(11);

        let tags = Self {
            bold,
            italic,
            dim,
            quote,
            cite,
            cite_text,
            hidden,
            headings,
            focus,
            misspelled,
        };
        tags.update_metrics(font_size);
        tags
    }

    /// Heading space is measured in body pixels, so a heading keeps the same
    /// rhythm at 16 px and at 24 px.
    fn update_metrics(&self, font_size: u32) {
        for (index, tag) in self.headings.iter().enumerate() {
            let above = f64::from(font_size) * if index < 2 { 1.0 } else { 0.7 };
            let below = f64::from(font_size) * 0.35;
            tag.set_pixels_above_lines(above.round() as i32);
            tag.set_pixels_below_lines(below.round() as i32);
        }
    }

    fn update_colors(&self, palette: &theme::Palette) {
        self.dim.set_foreground(Some(&palette.dim()));
        self.cite.set_foreground(Some(&palette.dim()));
        self.cite_text.set_foreground(Some(&palette.dim()));
        self.focus.set_foreground_rgba(Some(&palette.focus_text()));
        self.focus.set_underline_rgba(Some(&palette.focus_text()));
        self.misspelled
            .set_underline_rgba(gdk::RGBA::parse(palette.danger).ok().as_ref());
    }

    /// Every tag this module owns. Focus tags are not in this list: they
    /// survive a restyle and are updated by the editor's focus logic.
    fn own(&self) -> [&gtk::TextTag; 13] {
        [
            &self.bold,
            &self.italic,
            &self.dim,
            &self.quote,
            &self.cite,
            &self.cite_text,
            &self.hidden,
            &self.headings[0],
            &self.headings[1],
            &self.headings[2],
            &self.headings[3],
            &self.headings[4],
            &self.headings[5],
        ]
    }

    fn strip_range(&self, buffer: &sourceview::Buffer, start: &gtk::TextIter, end: &gtk::TextIter) {
        for tag in self.own() {
            buffer.remove_tag(tag, start, end);
        }
    }

    /// `open` is the citation link on this line the cursor is in: its raw
    /// Markdown is drawn dimmed, at normal size, instead of the marker.
    fn paint_line(
        &self,
        buffer: &sourceview::Buffer,
        line_offset: usize,
        cached: &CachedLine,
        open: Option<OpenCite>,
        caret: bool,
    ) {
        for span in &cached.spans {
            let in_open = open.is_some_and(|c| span.start >= c.rel_start && span.end <= c.rel_end);
            let tag = match span.kind {
                Kind::CiteLink => continue,
                Kind::CiteHidden | Kind::CiteMarker | Kind::CiteText if in_open => &self.dim,
                Kind::CiteHidden => &self.hidden,
                Kind::CiteMarker => &self.cite,
                Kind::CiteText => &self.cite_text,
                Kind::Bold => &self.bold,
                Kind::Italic => &self.italic,
                Kind::Marker if caret => &self.dim,
                Kind::Marker => &self.hidden,
                Kind::ListMarker => &self.dim,
                Kind::Quote => &self.quote,
                Kind::Heading(level) => &self.headings[usize::from(level.clamp(1, 6) - 1)],
            };
            let from = buffer.iter_at_offset((line_offset + span.start) as i32);
            let to = buffer.iter_at_offset((line_offset + span.end) as i32);
            buffer.apply_tag(tag, &from, &to);
        }
    }
}

/// The document's logical lines for [`focus::paragraph_range`], read lazily
/// from the buffer so a cursor move only touches its own paragraph.
struct BufferLines<'a> {
    buffer: &'a sourceview::Buffer,
}

impl Lines for BufferLines<'_> {
    fn count(&self) -> i32 {
        self.buffer.line_count()
    }

    fn is_blank(&self, line: i32) -> bool {
        let from = self.buffer.iter_at_offset(self.start(line));
        let to = self.buffer.iter_at_offset(self.end(line));
        self.buffer.text(&from, &to, true).trim().is_empty()
    }

    fn start(&self, line: i32) -> i32 {
        self.buffer
            .iter_at_line(line)
            .map(|iter| iter.offset())
            .unwrap_or(0)
    }

    fn end(&self, line: i32) -> i32 {
        // The line break itself belongs to the line; advance to the line's
        // terminator so `\r\n` (2 chars) is excluded just like `\n` (1 char).
        // (`forward_to_line_end` skips empty lines, so guard with `ends_line`.)
        let Some(mut iter) = self.buffer.iter_at_line(line) else {
            return self.buffer.end_iter().offset();
        };
        if !iter.ends_line() {
            iter.forward_to_line_end();
        }
        iter.offset()
    }
}
