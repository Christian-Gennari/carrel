//! The Settings screen: one calm list in four groups, arrows to change, Enter
//! to open a screen.
//!
//! Every value from `spec/03-ui.md` is a row. The pure [`SettingsState`] owns
//! selection and value changes, so the tests do not need a display; the GTK
//! side only draws the rows and saves the result.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib, pango};

use crate::backlight::{clamp_percent, step_percent, Backlight, MAX_BRIGHTNESS_PERCENT};
use crate::daemon::Client;
use crate::i18n::{self, tr, trf, trn};
use crate::idle::IdleController;
use crate::locale;
use crate::nav::Navigator;
use crate::settings::{
    FontChoice, Settings, Theme, ThemeChoice, DAILY_GOAL_STEP, MAX_DAILY_GOAL, MIN_DAILY_GOAL,
};
use crate::storage::{self, StorageInfo, StorageProbe};
use crate::ui;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingRow {
    Theme,
    DayTheme,
    NightTheme,
    Font,
    Size,
    DailyGoal,
    GoalProgress,
    FocusMode,
    Typewriter,
    Spellcheck,
    Quotes,
    Clock,
    Wifi,
    SyncBackends,
    SyncAtShutdown,
    Brightness,
    Keyboard,
    Language,
    TimeZone,
    Storage,
    Update,
    About,
}

/// One line of the screen: a small group label, a value row, or the sample
/// line under Look. Only the value rows take the cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsItem {
    Group(&'static str),
    Row(SettingRow),
    Sample,
}

/// The four group labels, in order.
/// Their i18n keys.
pub const GROUPS: [&str; 4] = [
    "group.look",
    "group.writing",
    "group.connections",
    "group.device",
];

/// Every line of the screen, in order. With an update ready the update row
/// sits at the very top instead of the bottom of Device (issue #28).
/// `has_backlight` adds the Brightness row first in Device; machines without
/// a backlight keep exactly the same rows as before (issue #115).
pub fn items(settings: &Settings, update_ready: bool, has_backlight: bool) -> Vec<SettingsItem> {
    use SettingRow::*;
    let mut items = Vec::new();
    if update_ready {
        items.push(SettingsItem::Row(Update));
    }
    items.push(SettingsItem::Group(GROUPS[0]));
    items.push(SettingsItem::Row(Theme));
    if settings.theme.is_automatic() {
        items.push(SettingsItem::Row(DayTheme));
        items.push(SettingsItem::Row(NightTheme));
    }
    items.push(SettingsItem::Row(Font));
    items.push(SettingsItem::Row(Size));
    items.push(SettingsItem::Sample);

    items.push(SettingsItem::Group(GROUPS[1]));
    items.extend(
        [
            DailyGoal,
            GoalProgress,
            FocusMode,
            Typewriter,
            Spellcheck,
            Quotes,
            Clock,
        ]
        .map(SettingsItem::Row),
    );

    items.push(SettingsItem::Group(GROUPS[2]));
    items.extend([Wifi, SyncBackends, SyncAtShutdown].map(SettingsItem::Row));

    items.push(SettingsItem::Group(GROUPS[3]));
    if has_backlight {
        items.push(SettingsItem::Row(Brightness));
    }
    items.extend([Keyboard, Language, TimeZone, Storage].map(SettingsItem::Row));
    if !update_ready {
        items.push(SettingsItem::Row(Update));
    }
    items.push(SettingsItem::Row(About));
    items
}

/// The value rows the cursor walks, in screen order.
pub fn rows(settings: &Settings, update_ready: bool, has_backlight: bool) -> Vec<SettingRow> {
    items(settings, update_ready, has_backlight)
        .into_iter()
        .filter_map(|item| match item {
            SettingsItem::Row(row) => Some(row),
            _ => None,
        })
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsEffect {
    None,
    OpenWifi,
    OpenSync,
    OpenTrash,
    ApplyUpdate,
    RestartSession,
}

/// The `UpdateStatus()` string, interpreted for the screen.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdateState {
    pub wire: String,
    pub applying: bool,
}

impl UpdateState {
    pub fn from_wire(wire: impl Into<String>) -> Self {
        Self {
            wire: wire.into(),
            applying: false,
        }
    }

    fn ready_version(&self) -> Option<&str> {
        self.wire
            .strip_prefix("ready:")
            .or_else(|| self.wire.strip_prefix("ready "))
    }

    pub fn ready(&self) -> bool {
        !self.applying && self.ready_version().is_some()
    }

    /// Whether the row belongs at the top of Settings: ready to install, or
    /// installing right now.
    pub fn has_top_row(&self) -> bool {
        self.applying || self.ready_version().is_some()
    }

    /// The one clear sentence at the top of Settings.
    pub fn top_label(&self) -> String {
        if self.applying {
            return tr("update.top_installing").to_owned();
        }
        match self.ready_version() {
            Some(version) if !version.is_empty() => {
                trf("update.top_ready_version", &[("version", version)])
            }
            _ => tr("update.top_ready").to_owned(),
        }
    }

    pub fn label(&self) -> String {
        if self.applying {
            return tr("update.installing").to_owned();
        }
        match self.wire.as_str() {
            "" | "none" => tr("update.up_to_date").to_owned(),
            "applying" => tr("update.installing").to_owned(),
            other if other.starts_with("downloading ") => tr("update.downloading").to_owned(),
            other if other.starts_with("available ") => tr("update.waiting").to_owned(),
            other if other.starts_with("error ") => tr("update.check_failed").to_owned(),
            _ => tr("update.ready").to_owned(),
        }
    }

    /// The daemon's reason when the update check failed (for example not
    /// enough free space), shown as the selected row's hint.
    pub fn error_detail(&self) -> Option<String> {
        if self.applying {
            return None;
        }
        let detail = self.wire.strip_prefix("error ")?.trim();
        (!detail.is_empty()).then(|| i18n::daemon_message(detail))
    }
}

#[derive(Debug)]
pub struct SettingsState {
    pub selected: usize,
    pub update: UpdateState,
    /// False until the daemon has answered once: the first answer may put the
    /// update row at the top without moving the writer's cursor.
    update_known: bool,
    /// The keyboard layout the running compositor started with, when running
    /// under `carrel-session.service`.
    pub session_keyboard: Option<String>,
    /// Free and total space of the data partition, for the Storage row.
    pub storage: Option<StorageInfo>,
    /// True when the device has a usable backlight, so Device shows Brightness.
    pub has_backlight: bool,
    /// The current hardware level when no brightness has been saved yet. This
    /// is display state only: it never writes `settings.brightness`.
    pub hardware_brightness: u8,
}

impl Default for SettingsState {
    fn default() -> Self {
        Self {
            selected: 0,
            update: UpdateState::default(),
            update_known: false,
            session_keyboard: None,
            storage: None,
            has_backlight: false,
            hardware_brightness: MAX_BRIGHTNESS_PERCENT,
        }
    }
}

impl SettingsState {
    /// True when the saved keyboard layout differs from the running compositor's
    /// layout, so leaving Settings (or pressing Enter) should reload the session.
    pub fn keyboard_restart_needed(&self, settings: &Settings) -> bool {
        self.session_keyboard
            .as_deref()
            .is_some_and(|active| !active.eq_ignore_ascii_case(settings.keyboard.trim()))
    }

    pub fn row(&self, settings: &Settings) -> SettingRow {
        let rows = rows(settings, self.update.has_top_row(), self.has_backlight);
        rows[self.selected.min(rows.len() - 1)]
    }

    pub fn move_by(&mut self, settings: &Settings, delta: i32) {
        let len = rows(settings, self.update.has_top_row(), self.has_backlight).len() as i32;
        self.selected = ((self.selected as i32 + delta).rem_euclid(len)) as usize;
    }

    pub fn select(&mut self, settings: &Settings, index: usize) {
        let len = rows(settings, self.update.has_top_row(), self.has_backlight).len();
        self.selected = index.min(len.saturating_sub(1));
    }

    pub fn set_storage(&mut self, info: Option<StorageInfo>) {
        self.storage = info;
    }

    /// The one quiet low-space line for the Settings status slot, if space is
    /// low. No pop-up, no exclamation mark.
    pub fn storage_low_line(&self) -> Option<String> {
        self.storage.and_then(storage::low_line)
    }

    /// Take the daemon's update status. When the top row appears or leaves
    /// later, the cursor stays on the same setting.
    pub fn set_update(&mut self, update: UpdateState) {
        let first_answer = !self.update_known;
        self.update_known = true;
        let was_top = self.update.has_top_row();
        let is_top = update.has_top_row();
        self.update = update;
        if !first_answer && was_top != is_top {
            if is_top {
                self.selected += 1;
            } else {
                self.selected = self.selected.saturating_sub(1);
            }
        }
    }

    /// Change the selected value. Returns true when something was saved.
    pub fn change(&mut self, settings: &mut Settings, delta: i32) -> bool {
        let row = self.row(settings);
        match row {
            SettingRow::Theme => {
                let next = settings.theme.cycled(delta);
                let changed = next != settings.theme;
                settings.theme = next;
                changed
            }
            SettingRow::DayTheme => {
                let next = cycle_theme(&Theme::DAY, settings.day_theme, delta);
                let changed = next != settings.day_theme;
                settings.day_theme = next;
                changed
            }
            SettingRow::NightTheme => {
                let next = cycle_theme(&Theme::NIGHT, settings.night_theme, delta);
                let changed = next != settings.night_theme;
                settings.night_theme = next;
                changed
            }
            SettingRow::Font => {
                let next = match (settings.font, delta) {
                    (_, 0) => settings.font,
                    (FontChoice::Serif, d) if d > 0 => FontChoice::Sans,
                    (FontChoice::Sans, d) if d > 0 => FontChoice::Mono,
                    (FontChoice::Mono, d) if d > 0 => FontChoice::Serif,
                    (FontChoice::Serif, _) => FontChoice::Mono,
                    (FontChoice::Sans, _) => FontChoice::Serif,
                    (FontChoice::Mono, _) => FontChoice::Sans,
                };
                settings.font = next;
                true
            }
            SettingRow::Size => {
                if delta > 0 {
                    settings.larger_font()
                } else if delta < 0 {
                    settings.smaller_font()
                } else {
                    false
                }
            }
            SettingRow::DailyGoal => {
                let previous = settings.daily_goal;
                if delta > 0 {
                    settings.daily_goal =
                        (settings.daily_goal + DAILY_GOAL_STEP).min(MAX_DAILY_GOAL);
                } else if delta < 0 {
                    settings.daily_goal = settings
                        .daily_goal
                        .saturating_sub(DAILY_GOAL_STEP)
                        .max(MIN_DAILY_GOAL);
                }
                settings.daily_goal != previous
            }
            SettingRow::GoalProgress => {
                let previous = settings.goal_display;
                if delta != 0 {
                    settings.goal_display = settings.goal_display.other();
                }
                settings.goal_display != previous
            }
            SettingRow::FocusMode => {
                settings.focus_mode = !settings.focus_mode;
                true
            }
            SettingRow::Typewriter => {
                settings.typewriter_mode = !settings.typewriter_mode;
                true
            }
            SettingRow::Spellcheck => {
                settings.spellcheck = !settings.spellcheck;
                true
            }
            SettingRow::Quotes => {
                let next = settings.quotes.cycled(if delta < 0 { -1 } else { 1 });
                let changed = next != settings.quotes;
                settings.quotes = next;
                changed
            }
            SettingRow::Clock => {
                settings.clock = !settings.clock;
                true
            }
            SettingRow::SyncAtShutdown => {
                settings.sync_at_shutdown = !settings.sync_at_shutdown;
                true
            }
            SettingRow::Brightness => {
                if delta == 0 {
                    return false;
                }
                let current =
                    clamp_percent(settings.brightness.unwrap_or(self.hardware_brightness));
                let next = step_percent(current, delta);
                if next == current {
                    return false;
                }
                settings.brightness = Some(next);
                true
            }
            SettingRow::Keyboard => {
                let previous = settings.keyboard.clone();
                settings.keyboard =
                    locale::keyboard_cycle(&settings.keyboard, if delta < 0 { -1 } else { 1 });
                settings.keyboard != previous
            }
            SettingRow::Language => {
                let previous = settings.language.clone();
                settings.language = locale::cycle(
                    locale::LANGUAGES,
                    &settings.language,
                    if delta < 0 { -1 } else { 1 },
                );
                settings.language != previous
            }
            SettingRow::TimeZone => {
                let previous = settings.time_zone.clone();
                settings.time_zone = locale::cycle(
                    locale::TIME_ZONES,
                    &settings.time_zone,
                    if delta < 0 { -1 } else { 1 },
                );
                settings.time_zone != previous
            }
            // Enter opens the sub-screens and applies an update. Nothing
            // else changes on Enter: Left/Right is how a value moves.
            SettingRow::Wifi
            | SettingRow::SyncBackends
            | SettingRow::Storage
            | SettingRow::Update
            | SettingRow::About => false,
        }
    }

    pub fn activate(&mut self, settings: &Settings) -> SettingsEffect {
        match self.row(settings) {
            SettingRow::Wifi => SettingsEffect::OpenWifi,
            SettingRow::SyncBackends => SettingsEffect::OpenSync,
            SettingRow::Storage => SettingsEffect::OpenTrash,
            SettingRow::Update if self.update.ready() => SettingsEffect::ApplyUpdate,
            SettingRow::Keyboard if self.keyboard_restart_needed(settings) => {
                SettingsEffect::RestartSession
            }
            _ => SettingsEffect::None,
        }
    }

    pub fn value(&self, row: SettingRow, settings: &Settings) -> String {
        match row {
            SettingRow::Theme => settings.theme.label().to_owned(),
            SettingRow::DayTheme => settings.day_theme.label().to_owned(),
            SettingRow::NightTheme => settings.night_theme.label().to_owned(),
            SettingRow::Font => settings.font.label().to_owned(),
            SettingRow::Size => settings.font_size.to_string(),
            SettingRow::DailyGoal => trn(
                "value.words",
                u64::from(settings.daily_goal),
                &settings.daily_goal.to_string(),
                &[],
            ),
            SettingRow::GoalProgress => settings.goal_display.label().to_owned(),
            SettingRow::FocusMode => on_off(settings.focus_mode),
            SettingRow::Typewriter => on_off(settings.typewriter_mode),
            SettingRow::Spellcheck => on_off(settings.spellcheck),
            SettingRow::Quotes => settings.quotes.label(&settings.keyboard),
            SettingRow::Clock => on_off(settings.clock),
            SettingRow::Wifi => tr("value.open").to_owned(),
            SettingRow::SyncBackends => tr("value.open").to_owned(),
            SettingRow::SyncAtShutdown => on_off(settings.sync_at_shutdown),
            SettingRow::Brightness => {
                let current =
                    clamp_percent(settings.brightness.unwrap_or(self.hardware_brightness));
                format!("{current}%")
            }
            SettingRow::Keyboard => locale::keyboard_label(&settings.keyboard).to_owned(),
            SettingRow::Language => settings.language.clone(),
            SettingRow::TimeZone => locale::time_zone_label(&settings.time_zone),
            SettingRow::Storage => match self.storage {
                Some(info) => info.value(),
                None => tr("value.storage_unknown").to_owned(),
            },
            SettingRow::Update => self.update.label(),
            SettingRow::About => format!("Carrel OS {}", env!("CARGO_PKG_VERSION")),
        }
    }

    /// The line under the selected row; empty for a row that needs no help.
    pub fn hint_for(&self, settings: &Settings) -> String {
        match self.row(settings) {
            SettingRow::Theme if settings.theme.is_automatic() => trf(
                "note.theme_automatic",
                &[
                    ("day", settings.day_theme.label()),
                    ("night", settings.night_theme.label()),
                ],
            ),
            SettingRow::Theme => tr("note.theme").to_owned(),
            SettingRow::DayTheme => tr("note.day_theme").to_owned(),
            SettingRow::NightTheme => tr("note.night_theme").to_owned(),
            SettingRow::Font => tr("note.font").to_owned(),
            SettingRow::Size => tr("note.size").to_owned(),
            SettingRow::DailyGoal => tr("note.daily_goal").to_owned(),
            SettingRow::GoalProgress => tr("note.goal_progress").to_owned(),
            SettingRow::FocusMode => tr("note.focus_mode").to_owned(),
            SettingRow::Typewriter => tr("note.typewriter").to_owned(),
            SettingRow::Spellcheck => tr("note.spellcheck").to_owned(),
            SettingRow::Quotes => tr("note.quotes").to_owned(),
            SettingRow::Clock => tr("note.clock").to_owned(),
            SettingRow::Wifi => tr("note.wifi").to_owned(),
            SettingRow::SyncBackends => tr("note.sync").to_owned(),
            SettingRow::SyncAtShutdown => tr("note.sync_shutdown").to_owned(),
            SettingRow::Brightness => tr("note.brightness").to_owned(),
            SettingRow::Keyboard if self.keyboard_restart_needed(settings) => {
                tr("note.keyboard_reload").to_owned()
            }
            SettingRow::Keyboard => tr("note.keyboard").to_owned(),
            SettingRow::Language => tr("note.language").to_owned(),
            SettingRow::TimeZone => tr("note.time_zone").to_owned(),
            SettingRow::Storage => tr("note.storage").to_owned(),
            SettingRow::Update if self.update.applying => tr("note.update_applying").to_owned(),
            SettingRow::Update if self.update.ready() => tr("note.update_ready").to_owned(),
            SettingRow::Update if self.update.error_detail().is_some() => {
                self.update.error_detail().unwrap_or_default()
            }
            SettingRow::Update => tr("note.update").to_owned(),
            SettingRow::About => tr("note.about").to_owned(),
        }
    }
}

fn on_off(value: bool) -> String {
    if value {
        tr("value.on").to_owned()
    } else {
        tr("value.off").to_owned()
    }
}

/// Move `delta` places through a day or night slot, wrapping.
fn cycle_theme(list: &[Theme], current: Theme, delta: i32) -> Theme {
    let len = list.len() as i32;
    let index = list.iter().position(|item| *item == current).unwrap_or(0) as i32;
    list[((index + delta).rem_euclid(len)) as usize]
}

/// The keys that work on the selected row: a value moves with Left/Right and a
/// screen opens with Enter. A row that only tells something has none.
fn hints_for(state: &SettingsState, settings: &Settings) -> Vec<(&'static str, &'static str)> {
    match state.row(settings) {
        SettingRow::Wifi | SettingRow::SyncBackends | SettingRow::Storage => {
            vec![("Enter", "hint.open")]
        }
        SettingRow::Update if state.update.ready() => vec![("Enter", "hint.update")],
        SettingRow::Keyboard if state.keyboard_restart_needed(settings) => {
            vec![("Enter", "hint.apply"), ("← →", "hint.change")]
        }
        SettingRow::Update | SettingRow::About => Vec::new(),
        _ => vec![("← →", "hint.change")],
    }
}

/// A row that is on or off. It shows a switch, and Enter turns it too.
fn switch_state(row: SettingRow, settings: &Settings) -> Option<bool> {
    match row {
        SettingRow::FocusMode => Some(settings.focus_mode),
        SettingRow::Typewriter => Some(settings.typewriter_mode),
        SettingRow::Spellcheck => Some(settings.spellcheck),
        SettingRow::Clock => Some(settings.clock),
        SettingRow::SyncAtShutdown => Some(settings.sync_at_shutdown),
        _ => None,
    }
}

/// The line under the Look group: this month's answer in the writer's own
/// font and size, so a change is seen without leaving Settings.
const SAMPLE: &str = "settings.sample";

pub struct SettingsPage {
    pub widget: gtk::Overlay,
    screen: Rc<ui::Screen>,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    state: RefCell<SettingsState>,
    /// List row index → the value row it selects. Group labels and the sample
    /// have no entry.
    index_map: RefCell<Vec<Option<usize>>>,
    status_generation: Cell<u64>,
    /// The screenshot hook's row, applied once the update status is known.
    initial_select: Cell<Option<usize>>,
    settings: Rc<RefCell<Settings>>,
    root: PathBuf,
    backlight: Rc<dyn Backlight>,
    idle: Rc<IdleController>,
    storage_probe: StorageProbe,
    storage_in_flight: Cell<bool>,
    storage_again: Cell<bool>,
    /// The gentle 20 s storage probe timer, alive only while Settings is
    /// mapped so a closed screen causes no wakeups.
    storage_timer: RefCell<Option<glib::SourceId>>,
    /// A short update or action error is flashing in the status slot; the
    /// low-space line waits until it clears.
    status_is_error: Cell<bool>,
    client: Client,
    nav: Rc<Navigator>,
    on_change: Rc<dyn Fn()>,
    on_restart_session: Rc<dyn Fn()>,
}

impl SettingsPage {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        client: Client,
        nav: Rc<Navigator>,
        settings: Rc<RefCell<Settings>>,
        root: PathBuf,
        on_change: Rc<dyn Fn()>,
        session_keyboard: Option<String>,
        on_restart_session: Rc<dyn Fn()>,
        backlight: Rc<dyn Backlight>,
        idle: Rc<IdleController>,
    ) -> Rc<Self> {
        Self::new_with_storage(
            client,
            nav,
            settings,
            root,
            on_change,
            session_keyboard,
            on_restart_session,
            StorageProbe::real(),
            backlight,
            idle,
        )
    }

    #[allow(clippy::too_many_arguments)]
    pub fn new_with_storage(
        client: Client,
        nav: Rc<Navigator>,
        settings: Rc<RefCell<Settings>>,
        root: PathBuf,
        on_change: Rc<dyn Fn()>,
        session_keyboard: Option<String>,
        on_restart_session: Rc<dyn Fn()>,
        storage_probe: StorageProbe,
        backlight: Rc<dyn Backlight>,
        idle: Rc<IdleController>,
    ) -> Rc<Self> {
        let screen = ui::Screen::new(tr("settings.title"));
        screen.set_hints(&[("← →", "hint.change")]);
        let list = ui::list();
        list.set_activate_on_single_click(true);
        let scroller = ui::scroller(&list);
        screen.content.append(&ui::fade_top(&scroller));

        // Screenshot hook (dev/screenshot.sh): start with a later row selected,
        // as if the writer had pressed Down that many times. It lands after
        // the update status is loaded, so the index means a row on screen.
        let initial_select = std::env::var("CARREL_SETTINGS_SELECT")
            .ok()
            .and_then(|value| value.parse::<usize>().ok());

        let state = SettingsState {
            session_keyboard,
            has_backlight: backlight.available(),
            hardware_brightness: clamp_percent(backlight.percent()),
            ..SettingsState::default()
        };

        let page = Rc::new(Self {
            widget: screen.root.clone(),
            screen,
            list,
            scroller,
            state: RefCell::new(state),
            index_map: RefCell::new(Vec::new()),
            status_generation: Cell::new(0),
            initial_select: Cell::new(initial_select),
            settings,
            root,
            backlight,
            idle,
            storage_probe,
            storage_in_flight: Cell::new(false),
            storage_again: Cell::new(false),
            storage_timer: RefCell::new(None),
            status_is_error: Cell::new(false),
            client,
            nav,
            on_change,
            on_restart_session,
        });
        page.install();
        page
    }

    fn install(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(page) = weak.upgrade() {
                let index = page
                    .index_map
                    .borrow()
                    .get(row.index().max(0) as usize)
                    .copied()
                    .flatten();
                if let Some(index) = index {
                    // The first click chooses a row; on a screen or a switch it
                    // is also the whole action.
                    let settings = page.settings.borrow();
                    page.state.borrow_mut().select(&settings, index);
                    drop(settings);
                    page.activate();
                }
            }
        });

        let weak = Rc::downgrade(self);
        self.widget.connect_map(move |_| {
            if let Some(page) = weak.upgrade() {
                page.start_storage_timer();
                page.probe_storage();
                page.load_update();
                page.refresh();
                page.screen.focus_page();
            }
        });
        let weak = Rc::downgrade(self);
        self.widget.connect_unmap(move |_| {
            if let Some(page) = weak.upgrade() {
                page.stop_storage_timer();
            }
        });
    }

    fn start_storage_timer(self: &Rc<Self>) {
        if self.storage_timer.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_seconds_local(20, move || {
            if let Some(page) = weak.upgrade() {
                if page.widget.is_mapped() {
                    page.probe_storage();
                }
                glib::ControlFlow::Continue
            } else {
                glib::ControlFlow::Break
            }
        });
        *self.storage_timer.borrow_mut() = Some(id);
    }

    fn stop_storage_timer(&self) {
        if let Some(id) = self.storage_timer.borrow_mut().take() {
            id.remove();
        }
    }

    /// Ask for a storage reading, coalesced so at most one background probe
    /// runs at a time. Fixed and test probes answer immediately.
    pub(crate) fn probe_storage(self: &Rc<Self>) {
        if self.storage_in_flight.replace(true) {
            self.storage_again.set(true);
            return;
        }
        let weak = Rc::downgrade(self);
        self.storage_probe.fetch(&self.root, move |result| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            page.storage_in_flight.set(false);
            let info = result.ok();
            let changed = page.state.borrow().storage != info;
            if changed {
                page.state.borrow_mut().set_storage(info);
                page.update_status_line();
                if page.widget.is_mapped() {
                    page.refresh();
                }
            }
            if page.storage_again.replace(false) {
                page.probe_storage();
            }
        });
    }

    #[cfg(test)]
    pub(crate) fn storage_timer_active(&self) -> bool {
        self.storage_timer.borrow().is_some()
    }

    fn load_update(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.client.spawn(
            |daemon| daemon.update_status(),
            move |result| {
                if let Some(page) = weak.upgrade() {
                    page.state
                        .borrow_mut()
                        .set_update(UpdateState::from_wire(result.unwrap_or_default()));
                    if let Some(index) = page.initial_select.take() {
                        let settings = page.settings.borrow();
                        page.state.borrow_mut().select(&settings, index);
                    }
                    page.refresh();
                }
            },
        );
    }

    pub(crate) fn handle_key(
        self: &Rc<Self>,
        keyval: gdk::Key,
        state: gdk::ModifierType,
    ) -> glib::Propagation {
        if state.contains(gdk::ModifierType::CONTROL_MASK) {
            return glib::Propagation::Proceed;
        }
        match keyval {
            gdk::Key::Escape => {
                let restart = {
                    let settings = self.settings.borrow();
                    self.state.borrow().keyboard_restart_needed(&settings)
                };
                if restart {
                    (self.on_restart_session)();
                } else {
                    self.nav.show_editor();
                }
                glib::Propagation::Stop
            }
            gdk::Key::Up => {
                {
                    let settings = self.settings.borrow();
                    self.state.borrow_mut().move_by(&settings, -1);
                }
                self.refresh();
                glib::Propagation::Stop
            }
            gdk::Key::Down => {
                {
                    let settings = self.settings.borrow();
                    self.state.borrow_mut().move_by(&settings, 1);
                }
                self.refresh();
                glib::Propagation::Stop
            }
            gdk::Key::Home => {
                {
                    let settings = self.settings.borrow();
                    self.state.borrow_mut().select(&settings, 0);
                }
                self.refresh();
                glib::Propagation::Stop
            }
            gdk::Key::End => {
                {
                    let settings = self.settings.borrow();
                    self.state.borrow_mut().select(&settings, usize::MAX);
                }
                self.refresh();
                glib::Propagation::Stop
            }
            gdk::Key::Left | gdk::Key::Right => {
                let delta = if keyval == gdk::Key::Left { -1 } else { 1 };
                self.change(delta);
                glib::Propagation::Stop
            }
            gdk::Key::Return | gdk::Key::KP_Enter => {
                self.activate();
                glib::Propagation::Stop
            }
            _ => glib::Propagation::Proceed,
        }
    }

    /// Show the Settings screen with `row` selected. The command palette uses
    /// it for "Theme…" and "Install update".
    pub fn open_row(self: &Rc<Self>, row: SettingRow) {
        let index = {
            let settings = self.settings.borrow();
            let state = self.state.borrow();
            let update_ready = state.update.has_top_row();
            rows(&settings, update_ready, state.has_backlight)
                .iter()
                .position(|item| *item == row)
        };
        if let Some(index) = index {
            let settings = self.settings.borrow();
            self.state.borrow_mut().select(&settings, index);
        }
        self.nav.show("settings");
        self.refresh();
        self.screen.focus_page();
    }

    /// True when the device has a backlight, so the hardware keys act.
    pub(crate) fn brightness_available(&self) -> bool {
        self.backlight.available()
    }

    /// Step brightness from a hardware key (issue #115, D7): works on every
    /// screen, persists with the coalesced settings writer, and refreshes the
    /// open Settings screen so its Brightness row follows live.
    pub(crate) fn step_brightness(self: &Rc<Self>, delta: i32) {
        if !self.backlight.available() {
            return;
        }
        let current = clamp_percent(
            self.settings
                .borrow()
                .brightness
                .unwrap_or_else(|| self.backlight.percent()),
        );
        let next = step_percent(current, delta);
        if next == current {
            return;
        }
        {
            let mut settings = self.settings.borrow_mut();
            settings.brightness = Some(next);
            if let Err(error) = settings.save_later(&self.root) {
                eprintln!("carrel: could not save settings: {error}");
            }
        }
        self.backlight.set_percent(next);
        self.idle.on_brightness_changed(next);
        if self.widget.is_mapped() {
            self.refresh();
        }
    }

    fn change(self: &Rc<Self>, delta: i32) {
        let row = {
            let settings = self.settings.borrow();
            self.state.borrow().row(&settings)
        };
        // While the idle screen is dimmed or off, `backlight.percent()` is the
        // dimmed level. Step from the writer's restored level, not 15 %.
        {
            let restored = self
                .idle
                .restore_percent()
                .unwrap_or_else(|| clamp_percent(self.backlight.percent()));
            self.state.borrow_mut().hardware_brightness = restored;
        }
        let changed = {
            let mut settings = self.settings.borrow_mut();
            self.state.borrow_mut().change(&mut settings, delta)
        };
        if changed {
            if row == SettingRow::Brightness {
                if let Some(percent) = self.settings.borrow().brightness {
                    self.backlight.set_percent(percent);
                    self.idle.on_brightness_changed(percent);
                }
            } else {
                i18n::set_language(&self.settings.borrow().language);
                (self.on_change)();
            }
            if let Err(error) = self.settings.borrow().save_later(&self.root) {
                eprintln!("carrel: could not save settings: {error}");
            }
        }
        self.refresh();
    }

    fn activate(self: &Rc<Self>) {
        let effect = {
            let settings = self.settings.borrow();
            self.state.borrow_mut().activate(&settings)
        };
        match effect {
            SettingsEffect::None => {
                let on_off = {
                    let settings = self.settings.borrow();
                    let row = self.state.borrow().row(&settings);
                    switch_state(row, &settings).is_some()
                };
                if on_off {
                    self.change(1);
                } else {
                    self.refresh();
                }
            }
            SettingsEffect::OpenWifi => self.nav.show("wifi"),
            SettingsEffect::OpenSync => self.nav.show("sync"),
            SettingsEffect::OpenTrash => self.nav.show("trash"),
            SettingsEffect::ApplyUpdate => self.apply_update(),
            SettingsEffect::RestartSession => (self.on_restart_session)(),
        }
    }

    pub(crate) fn apply_update(self: &Rc<Self>) {
        self.state.borrow_mut().update.applying = true;
        self.refresh();
        let weak = Rc::downgrade(self);
        self.client.spawn(
            |daemon| daemon.apply_update(),
            move |result| {
                if let Some(page) = weak.upgrade() {
                    let failure = {
                        let mut state = page.state.borrow_mut();
                        match result {
                            Ok(()) => {
                                state.update.wire = "applying".to_owned();
                                state.update.applying = true;
                                None
                            }
                            Err(error) => {
                                state.update.applying = false;
                                Some(i18n::daemon_message(&error.message))
                            }
                        }
                    };
                    if let Some(message) = failure {
                        page.flash_error(&message);
                    }
                    page.refresh();
                }
            },
        );
    }

    fn flash_error(self: &Rc<Self>, message: &str) {
        let generation = self.status_generation.get().wrapping_add(1);
        self.status_generation.set(generation);
        self.status_is_error.set(true);
        self.screen.set_status_error(message);
        let weak = Rc::downgrade(self);
        glib::timeout_add_local_once(Duration::from_secs(5), move || {
            if let Some(page) = weak.upgrade() {
                if page.status_generation.get() == generation {
                    page.status_is_error.set(false);
                    page.update_status_line();
                }
            }
        });
    }

    /// Show the one quiet low-space line in the screen's status slot, unless
    /// a short error is flashing there.
    fn update_status_line(&self) {
        if self.status_is_error.get() {
            return;
        }
        let line = self.state.borrow().storage_low_line().unwrap_or_default();
        if line.is_empty() {
            self.screen.set_status("");
        } else {
            self.screen.set_status(&line);
        }
    }

    pub(crate) fn refresh(self: &Rc<Self>) {
        self.screen.set_title(tr("settings.title"));
        // Render from the cached reading. A real statvfs reads on its worker
        // thread via probe_storage, never on every Up/Down/Left/Right key.
        self.update_status_line();
        // With no saved value yet, cache the writer's level for display only;
        // `settings.brightness` stays None so unrelated changes never persist
        // a brightness the writer did not set. While idle-dimmed or blanked,
        // keep the pre-dim level instead of the temporary dimmed value.
        let visible_brightness = self
            .idle
            .restore_percent()
            .unwrap_or_else(|| clamp_percent(self.backlight.percent()));
        self.state.borrow_mut().hardware_brightness = visible_brightness;
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let mut index_map = Vec::new();
        let mut select_index = 0;
        {
            let settings = self.settings.borrow();
            let mut state = self.state.borrow_mut();
            // A row that disappeared (the day and night slots after leaving
            // Automatic) must not leave the cursor past the last one.
            let count = rows(&settings, state.update.has_top_row(), state.has_backlight).len();
            state.selected = state.selected.min(count.saturating_sub(1));
            let top_update = state.update.has_top_row();
            let has_backlight = state.has_backlight;
            let mut row_index = 0;
            for (list_index, item) in items(&settings, top_update, has_backlight)
                .iter()
                .enumerate()
            {
                match item {
                    SettingsItem::Group(name) => {
                        self.list.append(&ui::group_row(tr(name)));
                        index_map.push(None);
                    }
                    SettingsItem::Sample => {
                        self.list.append(&sample_row());
                        index_map.push(None);
                    }
                    SettingsItem::Row(row) => {
                        let selected = row_index == state.selected;
                        if selected {
                            select_index = list_index;
                        }
                        // The hint belongs to the selected row only, and sits
                        // under it aligned with the row text.
                        let note = if selected {
                            state.hint_for(&settings)
                        } else {
                            String::new()
                        };
                        let widget = if *row == SettingRow::Update && top_update {
                            // An update ready is one clear sentence at the top,
                            // not a value on the right.
                            action_row(&state.update.top_label(), &note)
                        } else {
                            self.value_widget(*row, row_index, selected, &settings, &state, &note)
                        };
                        // The day and night pickers belong to Automatic:
                        // indent them so they read as part of the Theme row.
                        if matches!(row, SettingRow::DayTheme | SettingRow::NightTheme) {
                            if let Some(child) = widget.child() {
                                child.set_margin_start(16);
                            }
                        }
                        self.list.append(&widget);
                        index_map.push(Some(row_index));
                        row_index += 1;
                    }
                }
            }
        }
        {
            let settings = self.settings.borrow();
            let state = self.state.borrow();
            self.screen.set_hints(&hints_for(&state, &settings));
        }
        *self.index_map.borrow_mut() = index_map;
        ui::select(&self.list, select_index);
        if let Some(row) = self.list.row_at_index(select_index as i32) {
            ui::scroll_to_row(&self.scroller, &self.list, &row);
        }
    }
}

impl SettingsPage {
    /// One setting with the control that fits its value: pages for the themes,
    /// letters for the fonts, a switch for on and off, an arrow to a screen of
    /// its own, and ‹ › around everything else.
    fn value_widget(
        self: &Rc<Self>,
        row: SettingRow,
        index: usize,
        selected: bool,
        settings: &Settings,
        state: &SettingsState,
        note: &str,
    ) -> gtk::ListBoxRow {
        let name = setting_name(row);
        if let Some(on) = switch_state(row, settings) {
            return ui::control_row(name, &[ui::switch(on).upcast()], note);
        }
        let value = ui::value_label(&state.value(row, settings));
        let stepper = |value: &gtk::Widget| {
            let weak = Rc::downgrade(self);
            ui::stepper(value, selected, move |delta| {
                if let Some(page) = weak.upgrade() {
                    page.change_soon(index, delta);
                }
            })
        };
        match row {
            SettingRow::Theme => self.theme_row(name, index, settings, note),
            SettingRow::Font => ui::control_row(
                name,
                &[self.font_tiles(index, settings.font).upcast()],
                note,
            ),
            SettingRow::DayTheme | SettingRow::NightTheme => {
                let theme = if row == SettingRow::DayTheme {
                    settings.day_theme
                } else {
                    settings.night_theme
                };
                let pair = gtk::Box::new(gtk::Orientation::Horizontal, 10);
                pair.append(&ui::theme_swatch(theme));
                pair.append(&value);
                ui::control_row(name, &[stepper(pair.upcast_ref()).upcast()], note)
            }
            SettingRow::Wifi | SettingRow::SyncBackends => {
                ui::control_row(name, &[ui::row_arrow().upcast()], note)
            }
            SettingRow::Storage => {
                ui::control_row(name, &[value.upcast(), ui::row_arrow().upcast()], note)
            }
            SettingRow::About => {
                ui::control_row(name, &[ui::mark(16).upcast(), value.upcast()], note)
            }
            SettingRow::Update => ui::control_row(name, &[value.upcast()], note),
            _ => ui::control_row(name, &[stepper(value.upcast_ref()).upcast()], note),
        }
    }

    /// Every theme as a small page with its name, in the order Left and Right
    /// walk them.
    fn theme_row(
        self: &Rc<Self>,
        name: &str,
        index: usize,
        settings: &Settings,
        note: &str,
    ) -> gtk::ListBoxRow {
        let tiles = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        tiles.set_homogeneous(true);
        let current = ThemeChoice::ALL
            .iter()
            .position(|choice| *choice == settings.theme)
            .unwrap_or(0) as i32;
        for (place, choice) in ThemeChoice::ALL.into_iter().enumerate() {
            let chosen = place as i32 == current;
            let page = match choice.theme() {
                Some(theme) => ui::theme_tile(theme, None),
                None => ui::theme_tile(settings.day_theme, Some(settings.night_theme)),
            };
            let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
            frame.add_css_class("tile");
            frame.set_halign(gtk::Align::Center);
            frame.append(&page);
            let label = gtk::Label::new(Some(choice.label()));
            label.set_ellipsize(pango::EllipsizeMode::End);
            label.add_css_class("tile-name");
            if chosen {
                frame.add_css_class("chosen");
                label.add_css_class("chosen");
            }
            let tile = gtk::Box::new(gtk::Orientation::Vertical, 4);
            tile.append(&frame);
            tile.append(&label);
            self.choose_on_click(&tile, index, place as i32 - current);
            tiles.append(&tile);
        }
        let row = gtk::ListBoxRow::new();
        row.add_css_class("ui-row");
        row.add_css_class("setting-row");
        row.add_css_class("theme-row");
        let column = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let label = gtk::Label::new(Some(name));
        label.set_xalign(0.0);
        label.add_css_class("setting-label");
        label.add_css_class("theme-head");
        column.append(&label);
        // The tiles' own rings stand a little outside the text's edge.
        tiles.add_css_class("theme-tiles");
        tiles.set_margin_bottom(4);
        let body = ui::with_note(&tiles, note);
        body.add_css_class("theme-body");
        column.append(&body);
        row.set_child(Some(&column));
        row
    }

    /// The three fonts, each in its own letters.
    fn font_tiles(self: &Rc<Self>, index: usize, font: FontChoice) -> gtk::Box {
        const FONTS: [(FontChoice, &str); 3] = [
            (FontChoice::Serif, "font-serif"),
            (FontChoice::Sans, "font-sans"),
            (FontChoice::Mono, "font-mono"),
        ];
        let current = FONTS.iter().position(|(choice, _)| *choice == font);
        let current = current.unwrap_or(0) as i32;
        let tiles = gtk::Box::new(gtk::Orientation::Horizontal, 24);
        for (place, (choice, class)) in FONTS.into_iter().enumerate() {
            let tile = gtk::Box::new(gtk::Orientation::Horizontal, 8);
            tile.add_css_class("tile");
            tile.add_css_class("font-tile");
            let letters = gtk::Label::new(Some("Aa"));
            letters.add_css_class("font-letters");
            letters.add_css_class(class);
            let label = gtk::Label::new(Some(choice.label()));
            label.add_css_class("tile-name");
            if place as i32 == current {
                tile.add_css_class("chosen");
                label.add_css_class("chosen");
            }
            tile.append(&letters);
            tile.append(&label);
            self.choose_on_click(&tile, index, place as i32 - current);
            tiles.append(&tile);
        }
        tiles
    }

    /// A click on a tile walks to it, `steps` places from the chosen one.
    fn choose_on_click(self: &Rc<Self>, tile: &gtk::Box, index: usize, steps: i32) {
        let weak = Rc::downgrade(self);
        ui::on_click(tile, move || {
            if let Some(page) = weak.upgrade() {
                page.change_soon(index, steps);
            }
        });
    }

    /// Change a row from the pointer. The list is drawn again by the change,
    /// so it waits until the click is over.
    fn change_soon(self: &Rc<Self>, index: usize, steps: i32) {
        let weak = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            let Some(page) = weak.upgrade() else {
                return;
            };
            {
                let settings = page.settings.borrow();
                page.state.borrow_mut().select(&settings, index);
            }
            for _ in 0..steps.abs() {
                page.change(steps.signum());
            }
            if steps == 0 {
                page.refresh();
            }
        });
    }
}

/// The ready-update row: one sentence, in the same row shape as a setting,
/// with the selected row's hint under it.
fn action_row(text: &str, note: &str) -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.add_css_class("ui-row");
    row.add_css_class("setting-row");
    let label = gtk::Label::new(Some(text));
    label.set_xalign(0.0);
    label.set_wrap(true);
    label.add_css_class("setting-label");
    if note.is_empty() {
        row.set_child(Some(&label));
        return row;
    }
    let column = gtk::Box::new(gtk::Orientation::Vertical, 4);
    column.append(&label);
    let note = gtk::Label::new(Some(note));
    note.set_xalign(0.0);
    note.set_wrap(true);
    note.add_css_class("row-note");
    column.append(&note);
    row.set_child(Some(&column));
    row
}

/// The sample line under Look: body text at the current font and size, in the
/// page's own colour.
fn sample_row() -> gtk::ListBoxRow {
    let row = gtk::ListBoxRow::new();
    row.set_selectable(false);
    row.set_activatable(false);
    row.add_css_class("quiet-row");
    let label = gtk::Label::new(Some(tr(SAMPLE)));
    label.set_xalign(0.0);
    label.add_css_class("page-sample");
    label.set_margin_start(14);
    label.set_margin_top(12);
    label.set_margin_bottom(8);
    row.set_child(Some(&label));
    row
}

fn setting_name(row: SettingRow) -> &'static str {
    match row {
        SettingRow::Theme => tr("setting.theme"),
        SettingRow::DayTheme => tr("setting.day_theme"),
        SettingRow::NightTheme => tr("setting.night_theme"),
        SettingRow::Font => tr("setting.font"),
        SettingRow::Size => tr("setting.size"),
        SettingRow::DailyGoal => tr("setting.daily_goal"),
        SettingRow::GoalProgress => tr("setting.goal_progress"),
        SettingRow::FocusMode => tr("setting.focus_mode"),
        SettingRow::Typewriter => tr("setting.typewriter"),
        SettingRow::Spellcheck => tr("setting.spellcheck"),
        SettingRow::Quotes => tr("setting.quotes"),
        SettingRow::Clock => tr("setting.clock"),
        SettingRow::Wifi => tr("setting.wifi"),
        SettingRow::SyncBackends => tr("setting.sync"),
        SettingRow::SyncAtShutdown => tr("setting.sync_shutdown"),
        SettingRow::Keyboard => tr("setting.keyboard"),
        SettingRow::Language => tr("setting.language"),
        SettingRow::TimeZone => tr("setting.time_zone"),
        SettingRow::Storage => tr("setting.storage"),
        SettingRow::Brightness => tr("setting.brightness"),
        SettingRow::Update => tr("setting.update"),
        SettingRow::About => tr("setting.about"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{GoalDisplay, Theme, ThemeChoice};

    fn select(state: &mut SettingsState, settings: &Settings, row: SettingRow) {
        let index = rows(settings, state.update.has_top_row(), state.has_backlight)
            .iter()
            .position(|item| *item == row)
            .expect("row is on screen");
        state.select(settings, index);
    }

    #[test]
    fn every_setting_from_the_spec_has_one_row_in_its_group() {
        let settings = Settings::default();
        let names: Vec<&str> = rows(&settings, false, false)
            .iter()
            .map(|row| setting_name(*row))
            .collect();
        assert_eq!(
            names,
            vec![
                "Theme",
                "Day theme",
                "Night theme",
                "Font",
                "Size",
                "Daily goal",
                "Goal progress",
                "Focus mode",
                "Typewriter mode",
                "Spellcheck",
                "Smart quotes",
                "Clock",
                "Wi-Fi networks",
                "Sync",
                "Sync at shutdown",
                "Keyboard layout",
                "Language",
                "Time zone",
                "Storage",
                "Update",
                "About",
            ]
        );

        // A fixed theme has no day or night slot to show.
        let fixed = Settings {
            theme: ThemeChoice::Sepia,
            ..Settings::default()
        };
        let names: Vec<&str> = rows(&fixed, false, false)
            .iter()
            .map(|row| setting_name(*row))
            .collect();
        assert_eq!(names.len(), 19);
        assert!(!names.contains(&"Day theme"));
        assert!(!names.contains(&"Night theme"));
    }

    #[test]
    fn the_groups_come_in_the_order_the_screen_shows_them() {
        let settings = Settings::default();
        let labels: Vec<&str> = items(&settings, false, false)
            .into_iter()
            .filter_map(|item| match item {
                SettingsItem::Group(name) => Some(name),
                _ => None,
            })
            .collect();
        assert_eq!(labels, GROUPS);

        // Look ends with the sample, so a font or size change is seen at once.
        let items = items(&settings, false, false);
        let sample = items
            .iter()
            .position(|item| *item == SettingsItem::Sample)
            .expect("the sample line is on the screen");
        assert_eq!(items[sample - 1], SettingsItem::Row(SettingRow::Size));
        assert_eq!(items[sample + 1], SettingsItem::Group("group.writing"));
    }

    #[test]
    fn moving_skips_group_labels_and_the_sample() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        let count = rows(&settings, false, false).len();
        let mut seen = Vec::new();
        for _ in 0..count {
            seen.push(state.row(&settings));
            state.move_by(&settings, 1);
        }
        assert_eq!(seen.len(), count);
        assert_eq!(seen[0], SettingRow::Theme);
        assert_eq!(seen[count - 1], SettingRow::About);
        assert_eq!(state.row(&settings), SettingRow::Theme);
        // The cursor only ever lands on value rows, never a label or sample.
        for index in 0..count {
            state.select(&settings, index);
            let selected = state.row(&settings);
            assert!(rows(&settings, false, false).contains(&selected));
        }
    }

    #[test]
    fn values_read_like_the_spec() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        state.set_storage(Some(StorageInfo {
            free: 13_314_398_208,
            total: 68_719_476_736,
        }));
        assert_eq!(state.value(SettingRow::Theme, &settings), "Automatic");
        assert_eq!(state.value(SettingRow::DayTheme, &settings), "Light");
        assert_eq!(state.value(SettingRow::NightTheme, &settings), "Dark");
        assert_eq!(state.value(SettingRow::Font, &settings), "Serif");
        assert_eq!(state.value(SettingRow::Size, &settings), "21");
        assert_eq!(state.value(SettingRow::DailyGoal, &settings), "500 words");
        assert_eq!(state.value(SettingRow::GoalProgress, &settings), "Numbers");
        assert_eq!(state.value(SettingRow::FocusMode, &settings), "Off");
        assert_eq!(state.value(SettingRow::Typewriter, &settings), "Off");
        assert_eq!(state.value(SettingRow::Keyboard, &settings), "US");
        assert_eq!(state.value(SettingRow::Wifi, &settings), "Open");
        assert_eq!(state.value(SettingRow::SyncBackends, &settings), "Open");
        assert_eq!(state.value(SettingRow::Update, &settings), "Up to date");
        assert_eq!(
            state.value(SettingRow::Storage, &settings),
            "12.4 GB free of 64 GB"
        );
    }

    #[test]
    fn every_row_has_one_plain_hint_and_the_typewriter_one_is_the_issues() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        for index in 0..rows(&settings, false, false).len() {
            state.select(&settings, index);
            let hint = state.hint_for(&settings);
            assert!(!hint.is_empty(), "{:?} has no hint", state.row(&settings));
            assert!(
                !hint.contains("GPL") && !hint.contains("px"),
                "the hint should use plain words: {hint:?}"
            );
        }
        select(&mut state, &settings, SettingRow::Typewriter);
        assert_eq!(
            state.hint_for(&settings),
            "Backspace and Delete do nothing. Keep moving forward."
        );
    }

    #[test]
    fn the_theme_hint_names_the_chosen_day_and_night_themes() {
        let mut settings = Settings::default();
        let state = SettingsState::default();
        assert_eq!(
            state.hint_for(&settings),
            "Light in the day (07:00–19:00), Dark at night."
        );
        settings.day_theme = Theme::Sepia;
        settings.night_theme = Theme::Study;
        assert_eq!(
            state.hint_for(&settings),
            "Sepia in the day (07:00–19:00), Writer's Study at night."
        );

        // A fixed theme is its own explanation.
        settings.theme = ThemeChoice::Mist;
        assert_eq!(
            state.hint_for(&settings),
            "This paper and ink stay until you change them."
        );
    }

    #[test]
    fn the_quotes_row_walks_every_choice_and_names_the_quotes() {
        use crate::smart_quotes::QuoteChoice;
        let mut settings = Settings {
            keyboard: "se".to_owned(),
            ..Settings::default()
        };
        let mut state = SettingsState::default();
        select(&mut state, &settings, SettingRow::Quotes);
        assert_eq!(state.value(SettingRow::Quotes, &settings), "Automatic, ”…”");
        settings.keyboard = "de".to_owned();
        assert_eq!(state.value(SettingRow::Quotes, &settings), "Automatic, „…“");
        let mut seen = vec![state.value(SettingRow::Quotes, &settings)];
        for _ in 1..QuoteChoice::ALL.len() {
            assert!(state.change(&mut settings, 1));
            seen.push(state.value(SettingRow::Quotes, &settings));
        }
        assert_eq!(
            seen,
            ["Automatic, „…“", "“…”", "”…”", "„…“", "«…»", "„…”", "Off"]
        );
        assert_eq!(settings.quotes, QuoteChoice::Off);
        assert!(state.change(&mut settings, -1));
        assert_eq!(settings.quotes, QuoteChoice::Polish);
        assert!(!state.hint_for(&settings).is_empty());
    }

    #[test]
    fn the_day_and_night_rows_appear_only_while_automatic_is_chosen() {
        let mut settings = Settings::default();
        let mut state = SettingsState::default();
        assert_eq!(rows(&settings, false, false).len(), 21);
        state.move_by(&settings, 1);
        assert_eq!(state.row(&settings), SettingRow::DayTheme);
        state.move_by(&settings, 1);
        assert_eq!(state.row(&settings), SettingRow::NightTheme);

        // Two down from Automatic is Font: choosing a fixed theme takes the
        // slot rows away, and the selection lands on the row now there.
        select(&mut state, &settings, SettingRow::Theme);
        state.change(&mut settings, 1);
        assert_eq!(settings.theme, ThemeChoice::Light);
        assert_eq!(rows(&settings, false, false).len(), 19);
        state.move_by(&settings, 1);
        assert_eq!(state.row(&settings), SettingRow::Font);
    }

    #[test]
    fn theme_row_walks_automatic_then_the_six_themes() {
        let mut settings = Settings::default();
        let mut state = SettingsState::default();
        let mut labels = Vec::new();
        for _ in 0..7 {
            labels.push(state.value(SettingRow::Theme, &settings));
            state.change(&mut settings, 1);
        }
        assert_eq!(
            labels,
            vec![
                "Automatic",
                "Light",
                "Sepia",
                "Mist",
                "Writer's Study",
                "Dark",
                "High contrast",
            ]
        );
        assert_eq!(settings.theme, ThemeChoice::Automatic);
    }

    #[test]
    fn day_and_night_rows_only_cycle_themes_of_their_mode() {
        let mut settings = Settings::default();
        let mut state = SettingsState::default();
        select(&mut state, &settings, SettingRow::DayTheme);
        state.change(&mut settings, 1);
        assert_eq!(settings.day_theme, Theme::Sepia);
        state.change(&mut settings, 1);
        assert_eq!(settings.day_theme, Theme::HighContrast);
        state.change(&mut settings, 1);
        assert_eq!(settings.day_theme, Theme::Light);

        select(&mut state, &settings, SettingRow::NightTheme);
        state.change(&mut settings, 1);
        assert_eq!(settings.night_theme, Theme::Mist);
        state.change(&mut settings, 1);
        assert_eq!(settings.night_theme, Theme::Study);
        state.change(&mut settings, 1);
        assert_eq!(settings.night_theme, Theme::Dark);
        assert!(settings.night_theme.is_dark());
    }

    #[test]
    fn goal_progress_and_focus_mode_change_and_persist_through_the_page() {
        let mut settings = Settings::default();
        let mut state = SettingsState::default();
        select(&mut state, &settings, SettingRow::GoalProgress);
        assert!(state.change(&mut settings, 1));
        assert_eq!(settings.goal_display, GoalDisplay::Hairline);
        state.change(&mut settings, 1);
        assert_eq!(settings.goal_display, GoalDisplay::Numbers);

        select(&mut state, &settings, SettingRow::FocusMode);
        assert!(state.change(&mut settings, 0));
        assert!(settings.focus_mode);
        state.change(&mut settings, 0);
        assert!(!settings.focus_mode);
    }

    #[test]
    fn changing_values_is_immediate_and_clamped() {
        let mut settings = Settings::default();
        let mut state = SettingsState::default();
        select(&mut state, &settings, SettingRow::DailyGoal);
        for _ in 0..30 {
            state.change(&mut settings, 1);
        }
        assert_eq!(settings.daily_goal, MAX_DAILY_GOAL);
        for _ in 0..30 {
            state.change(&mut settings, -1);
        }
        assert_eq!(settings.daily_goal, MIN_DAILY_GOAL);

        state.select(&settings, 0);
        state.change(&mut settings, 1);
        assert_eq!(settings.theme, ThemeChoice::Light);
        state.change(&mut settings, 1);
        assert_eq!(settings.theme, ThemeChoice::Sepia);
    }

    #[test]
    fn keyboard_language_and_time_zone_cycle() {
        let mut settings = Settings::default();
        let mut state = SettingsState::default();
        select(&mut state, &settings, SettingRow::Keyboard);
        state.change(&mut settings, 1);
        assert_eq!(settings.keyboard, "gb");
        state.change(&mut settings, 1);
        assert_eq!(settings.keyboard, "de");

        select(&mut state, &settings, SettingRow::Language);
        state.change(&mut settings, 1);
        assert_eq!(settings.language, "Deutsch");

        select(&mut state, &settings, SettingRow::TimeZone);
        state.change(&mut settings, 1);
        assert_eq!(settings.time_zone, "UTC");
    }

    #[test]
    fn the_update_row_moves_to_the_top_only_when_one_is_ready() {
        let settings = Settings::default();
        let mut state = SettingsState::default();

        // Up to date: the row is the last of Device.
        state.set_update(UpdateState::from_wire("none"));
        let list = rows(&settings, state.update.has_top_row(), false);
        assert_eq!(list.first(), Some(&SettingRow::Theme));
        assert_eq!(list.last(), Some(&SettingRow::About));
        assert_eq!(state.row(&settings), SettingRow::Theme);
        assert_eq!(state.value(SettingRow::Update, &settings), "Up to date");

        // Ready: one clear row at the top, and no second Update at the bottom.
        state.set_update(UpdateState::from_wire("ready:0.2.0"));
        let list = rows(&settings, state.update.has_top_row(), false);
        assert_eq!(list.first(), Some(&SettingRow::Update));
        assert_eq!(
            list.iter()
                .filter(|row| **row == SettingRow::Update)
                .count(),
            1
        );
        assert!(state.update.has_top_row());
        // A ready update that arrives later leaves the cursor where it was;
        // on a fresh screen the first answer lands on the update row instead.
        assert_eq!(state.row(&settings), SettingRow::Theme);
        state.select(&settings, 0);
        assert_eq!(state.row(&settings), SettingRow::Update);
        assert_eq!(
            state.update.top_label(),
            "Update ready (0.2.0) — Enter to restart and update"
        );
        assert_eq!(state.activate(&settings), SettingsEffect::ApplyUpdate);
    }

    #[test]
    fn the_update_row_stays_at_the_bottom_while_nothing_is_ready() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        state.set_update(UpdateState::from_wire("none"));
        select(&mut state, &settings, SettingRow::Update);
        assert_eq!(state.activate(&settings), SettingsEffect::None);
        assert_eq!(state.value(SettingRow::Update, &settings), "Up to date");
        state.set_update(UpdateState::from_wire("error network"));
        assert_eq!(
            state.value(SettingRow::Update, &settings),
            "Could not check for updates"
        );
    }

    #[test]
    fn navigation_rows_open_screens_and_values_do_not_change_on_enter() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        select(&mut state, &settings, SettingRow::Wifi);
        assert_eq!(state.activate(&settings), SettingsEffect::OpenWifi);
        select(&mut state, &settings, SettingRow::SyncBackends);
        assert_eq!(state.activate(&settings), SettingsEffect::OpenSync);
        select(&mut state, &settings, SettingRow::Storage);
        assert_eq!(state.activate(&settings), SettingsEffect::OpenTrash);

        // Enter on a value row is not a change; Left/Right is.
        select(&mut state, &settings, SettingRow::Font);
        assert_eq!(state.activate(&settings), SettingsEffect::None);
        assert_eq!(settings.font, FontChoice::Serif);
        select(&mut state, &settings, SettingRow::Theme);
        assert_eq!(state.activate(&settings), SettingsEffect::None);
        assert_eq!(settings.theme, ThemeChoice::Automatic);
    }

    #[test]
    fn the_hint_bar_names_enter_only_where_it_opens_something() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        state.set_update(UpdateState::from_wire("none"));
        for index in 0..rows(&settings, false, false).len() {
            state.select(&settings, index);
            let row = state.row(&settings);
            let opens = matches!(
                row,
                SettingRow::Wifi | SettingRow::SyncBackends | SettingRow::Storage
            );
            let hints = hints_for(&state, &settings);
            assert_eq!(
                hints.iter().any(|(key, _)| *key == "Enter"),
                opens,
                "{row:?}: the hint bar should name Enter only where it opens a screen"
            );
        }

        state.set_update(UpdateState::from_wire("ready:0.2.0"));
        state.select(&settings, 0);
        assert!(hints_for(&state, &settings)
            .iter()
            .any(|(key, word)| *key == "Enter" && *word == "hint.update"));
    }

    #[test]
    fn the_hint_bar_omits_change_on_read_only_rows() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        state.set_update(UpdateState::from_wire("none"));
        for index in 0..rows(&settings, false, false).len() {
            state.select(&settings, index);
            let row = state.row(&settings);
            let editable = !matches!(
                row,
                SettingRow::Wifi
                    | SettingRow::SyncBackends
                    | SettingRow::Storage
                    | SettingRow::Update
                    | SettingRow::About
            );
            let hints = hints_for(&state, &settings);
            assert_eq!(
                hints.iter().any(|(key, _)| *key == "← →"),
                editable,
                "{row:?}: the hint bar should name ← → only where Left/Right changes a value"
            );
        }
    }

    #[test]
    fn a_late_update_keeps_the_cursor_on_the_same_setting() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        state.set_update(UpdateState::from_wire("none"));
        select(&mut state, &settings, SettingRow::Font);
        assert_eq!(state.row(&settings), SettingRow::Font);

        state.set_update(UpdateState::from_wire("ready:0.2.0"));
        assert_eq!(state.row(&settings), SettingRow::Font);
        state.set_update(UpdateState::from_wire("none"));
        assert_eq!(state.row(&settings), SettingRow::Font);
    }

    #[test]
    fn the_storage_row_is_quiet_and_shows_the_low_space_line() {
        let mut settings = Settings::default();
        let mut state = SettingsState::default();
        state.set_storage(Some(StorageInfo {
            free: 450 * 1024 * 1024,
            total: 32 * 1024 * 1024 * 1024,
        }));
        select(&mut state, &settings, SettingRow::Storage);
        assert_eq!(
            state.value(SettingRow::Storage, &settings),
            "450 MB free of 32 GB"
        );
        assert_eq!(
            state.storage_low_line().as_deref(),
            Some("450 MB free. Free space in Trash.")
        );
        assert_eq!(state.activate(&settings), SettingsEffect::OpenTrash);
        assert!(!state.change(&mut settings, 1));
        let hints = hints_for(&state, &settings);
        assert!(hints
            .iter()
            .any(|(key, word)| *key == "Enter" && *word == "hint.open"));
        assert!(!hints.iter().any(|(key, _)| *key == "← →"));

        state.set_storage(Some(StorageInfo {
            free: 2 * 1024 * 1024 * 1024,
            total: 32 * 1024 * 1024 * 1024,
        }));
        assert_eq!(state.storage_low_line(), None);
        state.set_storage(None);
        assert_eq!(state.value(SettingRow::Storage, &settings), "Unknown");
    }

    #[test]
    fn an_update_error_explains_itself_as_the_selected_hint() {
        let settings = Settings::default();
        let mut state = SettingsState::default();
        state.set_update(UpdateState::from_wire(
            "error not enough free space for the update: need 2 GB, only 400 MB available",
        ));
        select(&mut state, &settings, SettingRow::Update);
        assert_eq!(
            state.value(SettingRow::Update, &settings),
            "Could not check for updates"
        );
        assert!(state.hint_for(&settings).contains("not enough free space"));
        assert!(!state.hint_for(&settings).contains('!'));
    }

    #[test]
    fn brightness_row_appears_only_with_a_backlight_at_the_top_of_device() {
        let settings = Settings::default();
        let without = rows(&settings, false, false);
        assert_eq!(without.len(), 21);
        assert!(!without.contains(&SettingRow::Brightness));
        assert_eq!(
            without
                .iter()
                .filter(|row| **row == SettingRow::Keyboard)
                .count(),
            1
        );
        assert_eq!(without[15], SettingRow::Keyboard);

        let with = rows(&settings, false, true);
        assert_eq!(with.len(), 22);
        assert!(with.contains(&SettingRow::Brightness));
        let screen = items(&settings, false, true);
        let device = screen
            .iter()
            .position(|item| *item == SettingsItem::Group("group.device"))
            .expect("Device group");
        assert_eq!(
            screen[device + 1],
            SettingsItem::Row(SettingRow::Brightness)
        );
        assert_eq!(screen[device + 2], SettingsItem::Row(SettingRow::Keyboard));
        assert_eq!(
            &with[with
                .iter()
                .position(|row| *row == SettingRow::Brightness)
                .unwrap()
                + 1],
            &SettingRow::Keyboard
        );

        // A fixed theme has no day or night slot in either case.
        let fixed = Settings {
            theme: ThemeChoice::Sepia,
            ..Settings::default()
        };
        assert_eq!(rows(&fixed, false, false).len(), 19);
        assert_eq!(rows(&fixed, false, true).len(), 20);
        assert!(!rows(&fixed, false, false).contains(&SettingRow::Brightness));

        // With an update ready the top row is Update, and Device still begins
        // with Brightness when a backlight exists.
        let ready = items(&settings, true, true);
        assert_eq!(ready.first(), Some(&SettingsItem::Row(SettingRow::Update)));
        assert_eq!(ready[1], SettingsItem::Group("group.look"));
        assert_eq!(rows(&settings, true, true).len(), 22);
    }

    #[test]
    fn brightness_value_steps_in_five_percent_clamps_and_has_its_own_hint() {
        let mut settings = Settings {
            brightness: Some(60),
            ..Settings::default()
        };
        let mut state = SettingsState {
            has_backlight: true,
            ..SettingsState::default()
        };
        select(&mut state, &settings, SettingRow::Brightness);
        assert_eq!(state.value(SettingRow::Brightness, &settings), "60%");
        assert_eq!(
            state.hint_for(&settings),
            "Screen light. Your brightness keys change this from any screen."
        );
        assert_eq!(state.activate(&settings), SettingsEffect::None);
        assert!(!state.change(&mut settings, 0));

        assert!(state.change(&mut settings, 1));
        assert_eq!(settings.brightness, Some(65));
        assert_eq!(state.value(SettingRow::Brightness, &settings), "65%");
        assert!(state.change(&mut settings, -1));
        assert_eq!(settings.brightness, Some(60));

        // Down to the 5 % floor and up to 100 %, never 0 and never wrapped.
        for _ in 0..30 {
            state.change(&mut settings, -1);
        }
        assert_eq!(settings.brightness, Some(5));
        assert!(!state.change(&mut settings, -1));
        assert_eq!(settings.brightness, Some(5));
        for _ in 0..30 {
            state.change(&mut settings, 1);
        }
        assert_eq!(settings.brightness, Some(100));
        assert!(!state.change(&mut settings, 1));
        assert_eq!(settings.brightness, Some(100));

        assert_eq!(hints_for(&state, &settings), vec![("← →", "hint.change"),]);
        assert!(!hints_for(&state, &settings)
            .iter()
            .any(|(key, _)| *key == "Enter"));
    }

    #[test]
    fn brightness_none_uses_cached_hardware_level_without_persisting_unchanged() {
        let mut settings = Settings::default();
        let mut state = SettingsState {
            has_backlight: true,
            hardware_brightness: 40,
            ..SettingsState::default()
        };
        select(&mut state, &settings, SettingRow::Brightness);
        assert_eq!(state.value(SettingRow::Brightness, &settings), "40%");
        assert!(state.change(&mut settings, -1));
        assert_eq!(settings.brightness, Some(35));
        assert_eq!(state.value(SettingRow::Brightness, &settings), "35%");

        // At the top with nothing saved, Right changes nothing and does not
        // persist Some(100).
        let mut settings = Settings::default();
        let mut state = SettingsState {
            has_backlight: true,
            hardware_brightness: 100,
            ..SettingsState::default()
        };
        select(&mut state, &settings, SettingRow::Brightness);
        assert_eq!(state.value(SettingRow::Brightness, &settings), "100%");
        assert!(!state.change(&mut settings, 1));
        assert_eq!(settings.brightness, None);
    }

    #[test]
    fn brightness_clamps_out_of_range_in_memory_values() {
        let mut low = Settings {
            brightness: Some(0),
            ..Settings::default()
        };
        let mut state = SettingsState {
            has_backlight: true,
            ..SettingsState::default()
        };
        select(&mut state, &low, SettingRow::Brightness);
        assert_eq!(state.value(SettingRow::Brightness, &low), "5%");
        assert!(!state.change(&mut low, -1));
        assert!(state.change(&mut low, 1));
        assert_eq!(low.brightness, Some(10));

        let mut high = Settings {
            brightness: Some(105),
            ..Settings::default()
        };
        select(&mut state, &high, SettingRow::Brightness);
        assert_eq!(state.value(SettingRow::Brightness, &high), "100%");
        assert!(!state.change(&mut high, 1));
        assert!(state.change(&mut high, -1));
        assert_eq!(high.brightness, Some(95));
    }

    #[test]
    fn changing_keyboard_from_session_layout_requests_reload_until_reverted() {
        let mut settings = Settings::default();
        let mut state = SettingsState {
            session_keyboard: Some("us".to_owned()),
            ..SettingsState::default()
        };
        select(&mut state, &settings, SettingRow::Keyboard);
        assert!(!state.keyboard_restart_needed(&settings));
        assert_eq!(state.activate(&settings), SettingsEffect::None);
        assert!(!hints_for(&state, &settings)
            .iter()
            .any(|(key, _)| *key == "Enter"));

        // Switching to another layout marks a reload needed and exposes Enter Apply.
        state.change(&mut settings, 1);
        assert_eq!(settings.keyboard, "gb");
        assert!(state.keyboard_restart_needed(&settings));
        assert_eq!(state.activate(&settings), SettingsEffect::RestartSession);
        assert!(state.hint_for(&settings).contains("reloads briefly"));
        assert!(hints_for(&state, &settings)
            .iter()
            .any(|(key, word)| *key == "Enter" && *word == "hint.apply"));

        // Cycling back to the active layout clears the pending reload.
        state.change(&mut settings, -1);
        assert_eq!(settings.keyboard, "us");
        assert!(!state.keyboard_restart_needed(&settings));
        assert_eq!(state.activate(&settings), SettingsEffect::None);
    }
}
