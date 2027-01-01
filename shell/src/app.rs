//! Application wiring: one window, every screen, and the daemon boundary.
//!
//! The shell never touches the network. All daemon work goes through [`Client`]
//! on worker threads; the GTK main loop only receives callbacks and signals.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::backlight::{apply_startup_brightness, real_backlight, Backlight};
use crate::battery::{Battery, SharedBattery};
use crate::daemon::{
    Backend, Client, DaemonClient, DaemonEvent, FakeDaemon, ZbusDaemon, SHUTDOWN_SYNC_MESSAGE,
};
use crate::editor::EditorPage;
use crate::export::ExportPage;
use crate::files::FilesPage;
use crate::first_run::FirstRunPage;
use crate::handoff::WifiHandoff;
use crate::history::HistoryPage;
use crate::i18n;
use crate::keys::Keys;
use crate::locale;
use crate::nav::Navigator;
use crate::palette::{CommandPalette, KeySheet, RenameSheet};
use crate::quotes::QuotePalette;
use crate::settings::Settings;
use crate::settings_page::SettingsPage;
use crate::store::{self, Store};
use crate::sync::SyncPage;
use crate::theme;
use crate::trash::TrashPage;
use crate::wifi::WifiPage;

/// Longer than the daemon's shutdown time limit; the machine is off first.
const SHUTDOWN_NOTE_SECONDS: u64 = 30;

type RestyleCallback = Rc<dyn Fn()>;
type RestyleSlot = Rc<RefCell<Option<RestyleCallback>>>;

pub fn run(application: &gtk::Application) {
    let root = store::root_from_env();
    let store = match Store::open(&root) {
        Ok(store) => store,
        Err(error) => {
            present_root_error(application, &root, &error);
            return;
        }
    };

    let settings = Rc::new(RefCell::new(Settings::load(&root)));
    let backlight: Rc<dyn Backlight> = real_backlight();
    apply_startup_brightness(&mut settings.borrow_mut(), backlight.as_ref());
    i18n::set_language(&settings.borrow().language);
    let provider = gtk::CssProvider::new();
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    theme::apply(&provider, &settings.borrow());
    if let Some(gtk_settings) = gtk::Settings::default() {
        gtk_settings.set_gtk_application_prefer_dark_theme(theme::prefers_dark(&settings.borrow()));
        // spec/03-ui.md: no caret animation, no keystroke sounds.
        gtk_settings.set_gtk_cursor_blink(false);
        // GTK's own animations stay off: they would also make the page glide
        // behind every key. Screens and cards fade by themselves (`ui::fade_in`).
        gtk_settings.set_gtk_enable_animations(false);
        gtk_settings.set_gtk_enable_event_sounds(false);
        gtk_settings.set_gtk_enable_input_feedback_sounds(false);
    }

    let window = gtk::ApplicationWindow::builder()
        .application(application)
        .title("Carrel")
        .default_width(1280)
        .default_height(800)
        .decorated(false)
        .build();
    // Xvfb has no window manager to size a kiosk window; the screenshot
    // script names the screen it wants. Unset on the device, where the
    // compositor gives the one client the whole screen.
    if let Ok(value) = std::env::var("CARREL_WINDOW_SIZE") {
        if let Some((width, height)) = value.split_once('x') {
            if let (Ok(width), Ok(height)) =
                (width.trim().parse::<i32>(), height.trim().parse::<i32>())
            {
                window.set_default_size(width, height);
            }
        }
    }

    // The session names the cairo renderer on a computer without a GPU.
    crate::ui::allow_motion(std::env::var("GSK_RENDERER").as_deref() != Ok("cairo"));

    let stack = gtk::Stack::new();

    let daemon: Arc<dyn DaemonClient> = if std::env::var("CARREL_FAKE_DAEMON").as_deref() == Ok("1")
    {
        Arc::new(FakeDaemon::demo())
    } else {
        Arc::new(ZbusDaemon::new())
    };
    let client = Client::new(daemon);

    let battery = Rc::new(SharedBattery::new());
    let battery_trait: Rc<dyn Battery> = Rc::clone(&battery) as Rc<dyn Battery>;

    let editor = EditorPage::new(
        store.clone(),
        Rc::clone(&settings),
        stack.clone(),
        provider.clone(),
        battery_trait,
        Rc::clone(&backlight),
    );
    let nav = Navigator::new(stack.clone());
    nav.attach(&editor);

    let files = FilesPage::new(store.clone(), Rc::clone(&editor), stack.clone());
    let trash = TrashPage::new(store.clone(), Rc::clone(&editor), Rc::clone(&nav));
    let history = HistoryPage::new(
        client.clone(),
        Rc::clone(&nav),
        Rc::clone(&editor),
        Rc::clone(&settings),
    );
    let quotes = QuotePalette::new(client.clone(), Rc::clone(&editor));
    {
        // The Quotes palette is a separate native popover above the window
        // overlay; dismiss it before the screen blanks.
        let weak = Rc::downgrade(&quotes);
        editor.idle.set_on_blank(move || {
            if let Some(quotes) = weak.upgrade() {
                quotes.close_from_outside();
            }
        });
    }
    let handoff = WifiHandoff::new();
    let sync = SyncPage::new(
        client.clone(),
        Rc::clone(&nav),
        handoff.clone(),
        root.clone(),
    );
    let wifi = WifiPage::new(client.clone(), Rc::clone(&nav), handoff);

    let theme_timer: Rc<std::cell::Cell<Option<glib::SourceId>>> =
        Rc::new(std::cell::Cell::new(None));
    let restyle_ref: RestyleSlot = Rc::new(RefCell::new(None));
    let shown_theme = Rc::new(std::cell::Cell::new(theme::active_theme(
        &settings.borrow(),
    )));
    let restyle: Rc<dyn Fn()> = {
        let settings = Rc::clone(&settings);
        let shown_theme = Rc::clone(&shown_theme);
        let provider = provider.clone();
        let editor = Rc::clone(&editor);
        let theme_timer = Rc::clone(&theme_timer);
        let restyle_ref = Rc::clone(&restyle_ref);
        Rc::new(move || {
            {
                let settings = settings.borrow();
                shown_theme.set(theme::active_theme(&settings));
                theme::apply(&provider, &settings);
                if let Some(gtk_settings) = gtk::Settings::default() {
                    gtk_settings
                        .set_gtk_application_prefer_dark_theme(theme::prefers_dark(&settings));
                }
            }
            editor.reapply_style();
            if let Some(restyle) = restyle_ref.borrow().clone() {
                arm_theme_timer(&settings, &theme_timer, &restyle);
            }
        })
    };
    *restyle_ref.borrow_mut() = Some(Rc::clone(&restyle));
    // Automatic schedules one one-shot timer for 07:00:00 or 19:00:00 in the
    // chosen time zone (plus 1 s). Fixed themes schedule none (issue #117).
    arm_theme_timer(&settings, &theme_timer, &restyle);

    let in_carrel_session = std::env::var("CARREL_SESSION").as_deref() == Ok("1");
    let session_keyboard = if in_carrel_session {
        Some(
            locale::session_keyboard_from_env()
                .unwrap_or_else(|| settings.borrow().keyboard.clone()),
        )
    } else {
        None
    };
    let restart_session: Rc<dyn Fn()> = {
        let editor = Rc::clone(&editor);
        let window = window.clone();
        let application = application.clone();
        Rc::new(move || {
            editor.maybe_name_untitled(true);
            editor.flush();
            if in_carrel_session {
                window.close();
                application.quit();
            }
        })
    };

    let settings_page = SettingsPage::new(
        client.clone(),
        Rc::clone(&nav),
        Rc::clone(&settings),
        root.clone(),
        Rc::clone(&restyle),
        session_keyboard.clone(),
        Rc::clone(&restart_session),
        Rc::clone(&backlight),
        Rc::clone(&editor.idle),
    );
    let export = ExportPage::new(
        client.clone(),
        Rc::clone(&nav),
        Rc::clone(&editor),
        store.clone(),
    );
    let first_run = FirstRunPage::new(
        Rc::clone(&settings),
        root.clone(),
        Rc::clone(&nav),
        Rc::clone(&sync),
        session_keyboard,
        restart_session,
        Rc::clone(&restyle),
    );
    // A paper layer at 60 % draws the page behind the palette and the key
    // sheet at about 40 %, the same dim as focus mode.
    let dim = gtk::Box::new(gtk::Orientation::Vertical, 0);
    dim.add_css_class("overlay-dim");
    dim.set_hexpand(true);
    dim.set_vexpand(true);
    dim.set_can_target(true);
    dim.set_visible(false);

    let key_sheet = KeySheet::new(dim.clone());
    let rename_sheet = RenameSheet::new(
        Rc::clone(&editor),
        Rc::clone(&quotes),
        Rc::clone(&nav),
        dim.clone(),
    );
    let palette = CommandPalette::new(
        client.clone(),
        store.clone(),
        Rc::clone(&settings),
        Rc::clone(&restyle),
        Rc::clone(&editor),
        Rc::clone(&nav),
        Rc::clone(&quotes),
        Rc::clone(&sync),
        Rc::clone(&settings_page),
        Rc::clone(&key_sheet),
        Rc::clone(&rename_sheet),
        dim.clone(),
    );

    stack.add_named(&editor.widget, Some("editor"));
    stack.add_named(&files.widget, Some("files"));
    stack.add_named(&trash.widget, Some("trash"));
    stack.add_named(&history.widget, Some("history"));
    stack.add_named(&sync.widget, Some("sync"));
    stack.add_named(&settings_page.widget, Some("settings"));
    stack.add_named(&wifi.widget, Some("wifi"));
    stack.add_named(&export.widget, Some("export"));
    stack.add_named(&first_run.widget, Some("first_run"));
    stack.set_visible_child_name("editor");

    // The palette and the key sheet float over every screen, so they are
    // siblings of the stack rather than part of one page.
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&stack));
    overlay.add_overlay(&dim);
    overlay.add_overlay(&palette.widget);
    overlay.add_overlay(&key_sheet.widget);
    overlay.add_overlay(&rename_sheet.widget);
    overlay.add_overlay(editor.idle.overlay());
    editor.idle.attach_pointer_activity(&window);
    window.set_child(Some(&overlay));
    crate::ui::rest_pointer(&window);

    // Battery changes go to the bottom line and to the 10 % / 5 % notes;
    // sync and pairing signals go to the screen that shows them.
    {
        let battery = Rc::clone(&battery);
        let editor = Rc::clone(&editor);
        let sync = Rc::clone(&sync);
        // The clock may have moved: change the Automatic theme if its hour has
        // come, and re-arm its timer. Styling the whole text again holds the
        // main loop, so it must not happen after every sync.
        let clock_changed = {
            let settings = Rc::clone(&settings);
            let theme_timer = Rc::clone(&theme_timer);
            let restyle = Rc::clone(&restyle);
            move || {
                if theme::active_theme(&settings.borrow()) == shown_theme.get() {
                    arm_theme_timer(&settings, &theme_timer, &restyle);
                } else {
                    restyle();
                }
            }
        };
        client.subscribe(move |event| match event {
            DaemonEvent::Battery(status) => {
                battery.set(status);
                editor.on_battery();
                editor.idle.on_battery_event();
            }
            DaemonEvent::Sync(info) => {
                crate::stall::note(&format!("sync {}", info.state));
                if info.state == "syncing" && info.message == SHUTDOWN_SYNC_MESSAGE {
                    editor.flush();
                    editor.flash_note(crate::i18n::tr("note.shutdown_sync"), SHUTDOWN_NOTE_SECONDS);
                }
                if info.state != "syncing" {
                    editor.look_at_disk();
                    // A sync may have corrected the clock.
                    clock_changed();
                }
                sync.on_sync(info);
            }
            DaemonEvent::Flush => editor.flush(),
            DaemonEvent::Wake => {
                editor.idle.on_wake();
                // Monotonic GLib timers pause during suspend and wall-clock
                // steps move the Automatic boundary; re-read and re-arm.
                clock_changed();
            }
            DaemonEvent::Pair {
                state,
                code,
                message,
            } => sync.on_pair_status(&state, &code, message),
        });
    }

    // The first reading, without waiting for the daemon's 30-second tick.
    {
        let battery = Rc::clone(&battery);
        let editor = Rc::clone(&editor);
        client.spawn(
            |daemon| daemon.battery(),
            move |result| {
                if let Ok(status) = result {
                    battery.set(status);
                    editor.on_battery();
                    editor.idle.on_battery_event();
                }
            },
        );
    }

    // Key events go to the focused widget, and the focused widget can change
    // (or disappear) when a screen does. A window-level capture controller
    // dispatches to the visible page, so keys never depend on focus luck.
    let keys = Keys::new(
        stack.clone(),
        Rc::clone(&nav),
        Rc::clone(&editor),
        Rc::clone(&files),
        Rc::clone(&trash),
        Rc::clone(&history),
        Rc::clone(&quotes),
        Rc::clone(&sync),
        Rc::clone(&settings_page),
        Rc::clone(&wifi),
        Rc::clone(&export),
        Rc::clone(&first_run),
        palette,
        key_sheet,
        rename_sheet,
    );
    keys.wire_pointer(&dim);
    let key = gtk::EventControllerKey::new();
    key.set_propagation_phase(gtk::PropagationPhase::Capture);
    {
        let keys = Rc::clone(&keys);
        key.connect_key_pressed(move |_, keyval, keycode, state| {
            keys.handle_keycode(keyval, keycode, state)
        });
    }
    window.add_controller(key);

    crate::stall::install(&root);
    crate::fonts::warm();
    if let Err(error) = editor.open_last_or_new() {
        eprintln!("carrel: cannot open a document: {error}");
    }
    editor.reapply_style();
    editor.focus_editor();

    // The screenshot script and the UI tests start on a named screen. In
    // production the variable is unset and the editor is the first screen.
    let start = std::env::var("CARREL_START_SCREEN").unwrap_or_default();
    let first_run_needed = !settings.borrow().first_run_complete;
    if start == "first-run" || (start.is_empty() && first_run_needed) {
        first_run.start();
        nav.show("first_run");
    } else {
        match start.as_str() {
            "files" => nav.show("files"),
            "trash" => nav.show("trash"),
            "history" => nav.show("history"),
            "sync" => nav.show("sync"),
            "settings" => nav.show("settings"),
            "wifi" => nav.show("wifi"),
            "export" => nav.show("export"),
            "export-drive" => export.start_at_drive(),
            "pair-nostos" => sync.open_pairing(Backend::Nostos),
            "pair-selfhosted" => sync.open_pairing(Backend::SelfHosted),
            "pair-selfhosted-code" => {
                sync.open_pairing_url(Backend::SelfHosted, "https://studio.local:8443")
            }
            "pair-gdrive" => sync.open_pairing(Backend::GoogleDrive),
            _ => {}
        }
    }

    let closing_editor = Rc::clone(&editor);
    window.connect_close_request(move |_| handle_close_request(&closing_editor));

    window.present();

    // The screenshot script types a query into the editor, as a writer would,
    // so the Quotes palette can be photographed open at the caret.
    if let Ok(text) = std::env::var("CARREL_SHOT_QUOTE_TEXT") {
        let quotes = Rc::clone(&quotes);
        glib::timeout_add_local_once(std::time::Duration::from_millis(600), move || {
            quotes.type_at_end(&text);
        });
    }

    // A state that only the keyboard reaches (a rename bar, a password field,
    // a confirmation) is named as a short key script and dispatched through
    // the same window dispatcher the writer uses.
    if let Ok(script) = std::env::var("CARREL_SHOT_KEYS") {
        let mut delay = 400u64;
        for (keyval, state) in crate::keys::parse_script(&script) {
            let keys = Rc::clone(&keys);
            glib::timeout_add_local_once(std::time::Duration::from_millis(delay), move || {
                keys.handle(keyval, state);
            });
            delay += 160;
        }
    }
}

/// Schedule the single Automatic theme change timer. Fixed themes have no
/// timer at all; Automatic wakes twice a day at 07:00:00 and 19:00:00.
fn arm_theme_timer(
    settings: &Rc<RefCell<Settings>>,
    timer: &Rc<std::cell::Cell<Option<glib::SourceId>>>,
    restyle: &Rc<dyn Fn()>,
) {
    if let Some(id) = timer.take() {
        id.remove();
    }
    let (automatic, time_zone) = {
        let settings = settings.borrow();
        (settings.theme.is_automatic(), settings.time_zone.clone())
    };
    if !automatic {
        return;
    }
    let delay = theme::duration_until_next_theme_change(&time_zone);
    let timer_slot = Rc::clone(timer);
    let restyle = Rc::clone(restyle);
    let id = glib::timeout_add_local_once(delay, move || {
        timer_slot.set(None);
        restyle();
    });
    timer.set(Some(id));
}

/// Close the window unless the open document cannot be saved. On a full disk
/// the text stays open and the window refuses to close.
pub(crate) fn handle_close_request(editor: &Rc<EditorPage>) -> glib::Propagation {
    editor.maybe_name_untitled(true);
    if let Err(error) = editor.flush_now() {
        editor.flash_note(&error, 8);
        editor.refresh_storage();
        return glib::Propagation::Stop;
    }
    glib::Propagation::Proceed
}

fn present_root_error(application: &gtk::Application, root: &Path, error: &std::io::Error) {
    let window = gtk::ApplicationWindow::builder()
        .application(application)
        .title("Carrel")
        .default_width(900)
        .default_height(600)
        .decorated(false)
        .build();
    let label = gtk::Label::new(Some(&i18n::trf(
        "app.root_error",
        &[
            ("path", &root.display().to_string()),
            ("error", &error.to_string()),
        ],
    )));
    label.set_wrap(true);
    label.set_justify(gtk::Justification::Center);
    label.set_max_width_chars(48);
    label.add_css_class("carrel-page");
    window.set_child(Some(&label));
    window.present();
}
