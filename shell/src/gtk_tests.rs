//! Tests that need GTK itself: a real text buffer with undo, and the Quotes
//! palette driven by key presses against the fake daemon.
//!
//! GTK belongs to one thread and the test harness gives every test its own,
//! so every scenario runs from the one test below. Without a display it does
//! nothing; `dev/run.sh` runs it under Xvfb for real:
//!
//! ```text
//! Xvfb :98 & DISPLAY=:98 GDK_BACKEND=x11 cargo test -p carrel-shell --lib gtk_scenarios
//! ```

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::backlight::{apply_startup_brightness, Backlight, FakeBacklight};
use crate::battery::SharedBattery;
use crate::daemon::{BatteryStatus, Client, DaemonEvent, Drive, FakeDaemon};
use crate::editor::{place_block, EditorPage};
use crate::export::{ExportFormat, ExportPage, ExportPrefs};
use crate::files::FilesPage;
use crate::first_run::FirstRunPage;
use crate::handoff::WifiHandoff;
use crate::history::HistoryPage;
use crate::idle::{IdleConfig, IdlePhase};
use crate::keys::Keys;
use crate::locale;
use crate::nav::Navigator;
use crate::palette::{CommandPalette, KeySheet, RenameSheet};
use crate::quotes::QuotePalette;
use crate::settings::{Settings, Theme, ThemeChoice, DAY_END_HOUR, DAY_START_HOUR};
use crate::settings_page::{SettingRow, SettingsPage};
use crate::storage::{StorageInfo, StorageProbe};
use crate::store::Store;
use crate::sync::{Row, SyncPage};
use crate::theme;
use crate::time;
use crate::trash::TrashPage;
use crate::wifi::WifiPage;

#[test]
fn gtk_scenarios() {
    if gtk::init().is_err() {
        eprintln!("no display: GTK scenarios skipped");
        return;
    }
    sourceview::init();
    replacing_a_query_is_one_undoable_step();
    the_palette_follows_the_text_and_the_keys();
    the_command_palette_finds_every_action();
    the_key_sheet_is_behind_ctrl_slash_only();
    the_start_hint_waits_for_the_first_character();
    the_confirmation_keeps_the_safe_button_first();
    a_drive_arriving_enables_export();
    the_import_result_is_said_once();
    export_remembers_after_leaving_the_screen();
    rename_happens_in_the_place_of_the_row();
    new_folder_focuses_the_entry_and_creates_folder();
    rename_current_file_via_palette_and_shortcut();
    rename_sheet_traps_tab_pauses_auto_naming_and_preserves_undo();
    files_search_finds_a_document_in_any_folder();
    files_shift_m_types_in_search_and_moves_when_empty();
    recent_files_open_from_the_files_screen();
    new_document_has_one_file_one_page_and_one_row();
    the_recent_pages_follow_left_and_right();
    the_open_page_shows_words_that_are_not_saved_yet();
    the_pointer_finds_the_same_ways_as_the_keys();
    opening_a_folder_starts_at_its_first_entry();
    new_file_from_files_lands_in_the_selected_folder();
    a_conflict_copy_offers_three_ways();
    trash_restores_and_empties_from_files_and_palette();
    trash_restore_finishes_a_pending_editor_rename();
    // --- UI round 5 (Editor, issue #32) ---
    the_document_is_named_quietly_on_the_page();
    the_bottom_line_dims_while_typing_and_comes_back();
    the_editor_can_select_a_phrase();
    markdown_markers_lists_quotes_and_citations_are_styled();
    the_caret_line_holds_its_height();
    // --- end UI round 5 (Editor, issue #32) ---
    spellcheck_marks_misspelled_words_while_it_is_on();
    incremental_restyle_matches_full_restyle_across_edits_and_cites();
    pasting_cr_crlf_and_paragraph_separator_never_panics_and_styles_accurately();
    intra_buffer_rich_paste_strips_stale_tags();
    keystroke_baseline();
    the_wifi_fix_returns_to_sync_and_syncs();
    offline_pairing_from_sync_prompts_wifi_and_resumes_pairing();
    offline_self_hosted_pairing_preserves_url_across_wifi_handoff();
    offline_pairing_from_first_run_prompts_wifi_and_resumes_pairing();
    zoom_shortcuts_handle_keypad_shift_and_non_us_layouts();
    changing_keyboard_in_settings_flushes_document_and_restarts_session();
    changing_keyboard_in_first_run_saves_and_restarts_session();
    modal_dialogs_block_global_shortcuts_and_ctrl_o_works_from_other_screens();
    time_zone_setting_updates_clock_and_automatic_theme();
    punctuation_shortcuts_handle_non_us_layouts_without_stealing_zoom();
    changing_the_language_changes_the_screens_at_once();
    the_palette_saves_then_shuts_down_restarts_and_suspends();
    the_power_actions_follow_the_language();
    typing_does_not_wait_for_a_slow_stick();
    a_pulled_open_file_is_shown_and_never_overwritten();
    a_synced_first_line_names_an_open_untitled_file();
    smart_quotes_follow_the_setting_and_undo_keeps_a_straight_one();
    settings_storage_row_shows_space_and_opens_trash();
    the_low_space_line_is_quiet_and_leaves_when_space_returns();
    full_disk_keeps_unsaved_text_and_refuses_to_drop_it();
    a_full_disk_auto_rename_restores_the_untitled_path();
    renaming_to_a_broken_path_reports_both_errors_and_sets_not_saved();
    keep_theirs_failure_reopens_the_closed_document();
    brightness_row_is_absent_without_a_backlight();
    brightness_row_and_hardware_keys_work_with_a_backlight();
    brightness_keys_work_over_overlays_dialogs_and_first_run();
    brightness_startup_restores_saved_clamps_zero_and_keeps_hardware_level();
    brightness_auto_detected_level_is_not_persisted_by_unrelated_changes();
    brightness_keys_at_limits_are_noops_and_modifiers_still_step();
    idle_dims_and_wakes_with_key_passthrough_on_battery();
    idle_off_flushes_blanks_veils_and_consumes_the_wake_key();
    idle_never_acts_plugged_in_or_without_a_battery_and_charger_wakes();
    idle_brightness_keys_restore_then_step_or_are_consumed_off();
    idle_dimmed_settings_brightness_step_starts_from_restored_level();
    idle_suspend_resume_wakes_from_off();
    idle_removed_timers_only_run_when_needed();
}

/// What GtkTextView does with each key its input method commits
/// (`gtk_text_view_commit_text`): one user action that replaces the
/// selection and inserts at the caret. Typing, dead keys and Compose all
/// arrive this way, whatever the keyboard layout.
fn commit(buffer: &sourceview::Buffer, text: &str) {
    buffer.begin_user_action();
    buffer.delete_selection(true, true);
    buffer.insert_interactive_at_cursor(text, true);
    buffer.end_user_action();
    // The replacement runs from a high-priority idle, before the next key.
    let context = glib::MainContext::default();
    while context.pending() {
        context.iteration(false);
    }
}

fn commit_text(buffer: &sourceview::Buffer, text: &str) {
    for character in text.chars() {
        commit(buffer, &character.to_string());
    }
}

/// Smart quotes (issue #106): typed quotes become the quotes of the
/// writer's language; undo, paste, code and Off keep them straight.
fn smart_quotes_follow_the_setting_and_undo_keeps_a_straight_one() {
    use crate::smart_quotes::QuoteChoice;
    let shell = TestShell::new(&[("Quotes.md", "")], "Quotes.md");
    let buffer = shell.editor.buffer();
    let set = |keyboard: &str, quotes: QuoteChoice| {
        let mut settings = shell.settings.borrow_mut();
        settings.keyboard = keyboard.to_owned();
        settings.quotes = quotes;
    };
    let fresh = || {
        buffer.set_text("");
        buffer.place_cursor(&buffer.end_iter());
    };

    // Automatic is the default and follows every supported layout.
    assert_eq!(Settings::default().quotes, QuoteChoice::Automatic);
    let sentence = r#""Hi," she said, 'fine.' It's ok."#;
    let expected = [
        ("us", "“Hi,” she said, ‘fine.’ It’s ok."),
        ("gb", "“Hi,” she said, ‘fine.’ It’s ok."),
        ("de", "„Hi,“ she said, ‚fine.‘ It’s ok."),
        ("fr", "«Hi,» she said, ’fine.’ It’s ok."),
        ("es", "«Hi,» she said, ’fine.’ It’s ok."),
        ("it", "«Hi,» she said, ’fine.’ It’s ok."),
        ("pt", "«Hi,» she said, ’fine.’ It’s ok."),
        ("br", "“Hi,” she said, ‘fine.’ It’s ok."),
        ("se", "”Hi,” she said, ’fine.’ It’s ok."),
        ("se(mac)", "”Hi,” she said, ’fine.’ It’s ok."),
        ("no", "«Hi,» she said, ’fine.’ It’s ok."),
        ("dk", "“Hi,” she said, ‘fine.’ It’s ok."),
        ("pl", "„Hi,” she said, ’fine.’ It’s ok."),
        ("tr", "“Hi,” she said, ‘fine.’ It’s ok."),
    ];
    for (code, _) in locale::KEYBOARDS {
        assert!(
            expected.iter().any(|(layout, _)| layout == code),
            "no case for layout {code}"
        );
    }
    for (layout, text) in expected {
        set(layout, QuoteChoice::Automatic);
        fresh();
        commit_text(&buffer, sentence);
        assert_eq!(contents(&buffer), text, "layout {layout}");
    }

    // A fixed style wins over the layout; Off types straight quotes.
    set("se", QuoteChoice::English);
    fresh();
    commit_text(&buffer, r#""a""#);
    assert_eq!(contents(&buffer), "“a”");
    set("se", QuoteChoice::Off);
    fresh();
    commit_text(&buffer, r#""a" 'b'"#);
    assert_eq!(contents(&buffer), r#""a" 'b'"#);

    // Ctrl+Z right after a conversion brings the straight quote back, the
    // next one removes it; redo converts again. The caret stays after it.
    set("us", QuoteChoice::Automatic);
    fresh();
    commit_text(&buffer, "say ");
    commit(&buffer, "\"");
    assert_eq!(contents(&buffer), "say “");
    let caret = || buffer.iter_at_mark(&buffer.get_insert()).offset();
    assert_eq!(caret(), 5);
    buffer.undo();
    assert_eq!(contents(&buffer), "say \"", "undo keeps the straight quote");
    assert_eq!(caret(), 5);
    buffer.redo();
    assert_eq!(contents(&buffer), "say “", "redo converts again");
    buffer.undo();
    buffer.undo();
    assert!(
        !contents(&buffer).contains(['"', '“']),
        "a second undo removes the quote: {:?}",
        contents(&buffer)
    );
    // Typing over a selection converts too.
    fresh();
    commit_text(&buffer, "pick word");
    let start = buffer.iter_at_offset(5);
    let end = buffer.end_iter();
    buffer.select_range(&start, &end);
    commit(&buffer, "\"");
    assert_eq!(contents(&buffer), "pick “");

    // A paste stays as written, also a lone quote.
    let clipboard = shell.editor.view().clipboard();
    for pasted in ["\"", r#"He said "no"."#] {
        fresh();
        commit_text(&buffer, "a ");
        clipboard.set_text(pasted);
        buffer.paste_clipboard(&clipboard, None, true);
        let want = format!("a {pasted}");
        pump(|| contents(&buffer) == want);
        settle();
        assert_eq!(contents(&buffer), want);
    }

    // Code spans, fenced code and link destinations keep straight quotes.
    fresh();
    commit_text(
        &buffer,
        "`say \"hi\"` \"ok\"\n```\nlet a = \"b\";\n```\n[a](x?\"q\") \"z\"",
    );
    assert_eq!(
        contents(&buffer),
        "`say \"hi\"` “ok”\n```\nlet a = \"b\";\n```\n[a](x?\"q\") “z”"
    );

    // The shell's own inserts (the `@` of Ctrl+', a quote block) and a file
    // opened from disk are never changed.
    fresh();
    buffer.insert_at_cursor("\"");
    assert_eq!(contents(&buffer), "\"");
    buffer.begin_user_action();
    buffer.insert_at_cursor("> \"x\"");
    buffer.end_user_action();
    assert_eq!(contents(&buffer), "\"> \"x\"");

    // A Swedish opening quote still opens the Quotes palette after it.
    set("se", QuoteChoice::Automatic);
    fresh();
    for character in "\"@".chars() {
        shell
            .quotes
            .handle_key(gdk::Key::a, 0, gdk::ModifierType::empty());
        commit(&buffer, &character.to_string());
    }
    settle();
    assert_eq!(contents(&buffer), "”@");
    assert!(shell.quotes.is_open(), "the palette opens after ”");
    shell
        .quotes
        .handle_key(gdk::Key::Escape, 0, gdk::ModifierType::empty());
    settle();

    // What reaches the disk is the smart quote.
    fresh();
    commit_text(&buffer, r#"Hon sa "hej"."#);
    shell.editor.flush();
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Quotes.md")).expect("saved"),
        "Hon sa ”hej”."
    );

    // Spellcheck reads ’ as part of the word in the languages that use it.
    for (language, words) in [
        ("English", "don't won't it's"),
        ("Italiano", "l'amico dell'anno"),
        ("Français", "l'école aujourd'hui"),
        ("Deutsch", "geht's"),
    ] {
        {
            let mut settings = shell.settings.borrow_mut();
            settings.spellcheck = true;
            settings.language = language.to_owned();
            settings.quotes = QuoteChoice::English;
        }
        shell.editor.reapply_style();
        let code = crate::spell::dictionary_code(language);
        pump(|| shell.editor.spelling_language() == code);
        fresh();
        commit_text(&buffer, words);
        commit(&buffer, " ");
        assert!(contents(&buffer).contains('’'), "{language}");
        buffer.place_cursor(&buffer.start_iter());
        wait_for(Duration::from_millis(400));
        assert!(
            shell.editor.misspelled_words().is_empty(),
            "{language}: {:?} in {:?}",
            shell.editor.misspelled_words(),
            contents(&buffer)
        );
    }
    shell.settings.borrow_mut().spellcheck = false;
    shell.editor.reapply_style();
}

/// carreld writes pulled text into the file that is open (issue #96).
fn a_pulled_open_file_is_shown_and_never_overwritten() {
    let shell = TestShell::new(&[("Notes.md", "old text")], "Notes.md");
    let path = shell.root.join("Notes.md");
    let buffer = shell.editor.buffer();
    std::fs::write(&path, "the pulled text").expect("pull");
    shell.editor.look_at_disk();
    pump(|| contents(&buffer) == "the pulled text");

    buffer.insert(&mut buffer.end_iter(), " and mine");
    shell.editor.flush();
    assert_eq!(
        std::fs::read_to_string(&path).expect("saved"),
        "the pulled text and mine"
    );
}

/// Issue #117: the one-second timer that used to retry Untitled naming is
/// gone. A first line written by a sync into an open Untitled.md still names
/// the file once the new text is shown.
fn a_synced_first_line_names_an_open_untitled_file() {
    let shell = TestShell::new(&[("Notes.md", "")], "Notes.md");
    shell.daemon.set_update("none");
    shell.editor.create_new_file().expect("new file");
    settle();
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Untitled.md"))
    );
    std::fs::write(shell.root.join("Untitled.md"), "Early morning notes\n").expect("write");
    shell.editor.look_at_disk();
    pump(|| shell.editor.current_rel().as_deref() == Some(Path::new("Early morning notes.md")));
}

/// A USB stick can take hundreds of milliseconds for one write (issue #94).
/// The journal writes, the idle save, the naming of a new file and a settings
/// key all happen while the writer types, and none holds up the main loop.
fn typing_does_not_wait_for_a_slow_stick() {
    let shell = TestShell::new(&[("Notes.md", "")], "Notes.md");
    shell.editor.create_new_file().expect("new file");
    settle();

    let slow = crate::store::fsutil::slow_down(&shell.root, Duration::from_millis(400));
    let worst = Rc::new(std::cell::Cell::new(Duration::ZERO));
    let seen = Rc::clone(&worst);
    let stop = crate::stall::watch(move |late| seen.set(seen.get().max(late)));
    let mut typed = String::new();
    let mut write = |text: &str, pause: u64| {
        for ch in text.chars() {
            shell.editor.buffer().insert_at_cursor(&ch.to_string());
            typed.push(ch);
            wait_for(Duration::from_millis(30));
        }
        wait_for(Duration::from_millis(pause));
    };
    // Long enough for the new file to be named from its first line.
    write("A slow stick\n", 3_000);
    // Long enough for the idle save, then straight on while it is written.
    write("the quiet morning", 5_300);
    write(" came slowly", 500);
    shell.press("F1", gdk::Key::F1, gdk::ModifierType::empty());
    write(" over the hill", 1_000);
    stop.set(true);
    drop(slow);

    assert!(
        worst.get() < Duration::from_millis(200),
        "the main loop waited {:?} for the disk",
        worst.get()
    );
    shell.editor.flush();
    assert_eq!(
        std::fs::read_to_string(shell.root.join("A slow stick.md")).expect("named file"),
        typed
    );
}

/// Ctrl+K, a few letters, Enter: the text is on disk before logind is asked,
/// and a text that cannot be saved keeps the computer on.
fn the_palette_saves_then_shuts_down_restarts_and_suspends() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(&[("Notes.md", "")], "Notes.md");
    let path = shell.root.join("Notes.md");
    let run = |query: &str, label: &str| {
        shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
        shell.type_text(query);
        assert_eq!(shell.palette.selected_label().as_deref(), Some(label));
        shell.press("Enter", gdk::Key::Return, none);
        assert!(!shell.palette.is_open());
    };

    let mut text = String::new();
    for (index, (query, label, call)) in [
        ("shut", "Shut down", "ShutDown"),
        ("restart", "Restart", "Restart"),
        ("suspend", "Suspend", "Suspend"),
    ]
    .into_iter()
    .enumerate()
    {
        shell.type_text("word ");
        text.push_str("word ");
        run(query, label);
        // Saved synchronously, before the daemon call can even start.
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "{label}");
        pump(|| shell.daemon.power_calls().len() == index + 1);
        assert_eq!(shell.daemon.power_calls()[index], call);
    }

    // A folder where the file should be: the save fails, nothing is asked.
    shell.type_text("unsaved");
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir_all(path.join("in the way")).unwrap();
    run("shut", "Shut down");
    settle();
    assert_eq!(shell.daemon.power_calls().len(), 3);
    std::fs::remove_dir_all(&path).unwrap();
}

fn the_power_actions_follow_the_language() {
    let shell = TestShell::new(&[("Notes.md", "one")], "Notes.md");
    crate::i18n::set_language("Deutsch");
    for (query, label) in [
        ("herunter", "Herunterfahren"),
        ("neu starten", "Neu starten"),
        ("standby", "Standby"),
    ] {
        shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
        shell.type_text(query);
        assert_eq!(shell.palette.selected_label().as_deref(), Some(label));
        assert!(widget_has_label(shell.palette.widget.upcast_ref(), label));
        shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    }
    crate::i18n::set_language("English");
}

/// A buffer with `text`, the caret at its end and an empty undo history.
fn buffer_with(text: &str) -> sourceview::Buffer {
    let buffer = sourceview::Buffer::new(None);
    buffer.set_enable_undo(false);
    buffer.set_text(text);
    buffer.set_enable_undo(true);
    buffer.place_cursor(&buffer.end_iter());
    buffer
}

fn type_text(buffer: &sourceview::Buffer, text: &str) {
    for character in text.chars() {
        buffer.insert_at_cursor(&character.to_string());
    }
}

fn contents(buffer: &sourceview::Buffer) -> String {
    buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), true)
        .to_string()
}

const BLOCK: &str = "> A small room.\n\n[Hours](nostos:cite/q1)\n";

fn replacing_a_query_is_one_undoable_step() {
    // `@query` on its own line.
    let buffer = buffer_with("Intro\n\n");
    type_text(&buffer, "@small ro");
    let typed = contents(&buffer);
    assert_eq!(typed, "Intro\n\n@small ro");
    let to = buffer.end_iter().offset();
    place_block(&buffer, Some((7, to)), BLOCK);
    assert_eq!(contents(&buffer), format!("Intro\n\n{BLOCK}"));
    buffer.undo();
    assert_eq!(contents(&buffer), typed, "one undo restores @query");
    buffer.redo();
    assert_eq!(contents(&buffer), format!("Intro\n\n{BLOCK}"));

    // Mid-line: a new paragraph, without the trailing space.
    let buffer = buffer_with("As Mara wrote ");
    type_text(&buffer, "@quiet");
    let typed = contents(&buffer);
    let to = buffer.end_iter().offset();
    place_block(&buffer, Some((14, to)), BLOCK);
    assert_eq!(contents(&buffer), format!("As Mara wrote\n\n{BLOCK}"));
    buffer.undo();
    assert_eq!(contents(&buffer), typed);

    // Text after the query stays in its own paragraph.
    let buffer = buffer_with("see @qui and on");
    place_block(&buffer, Some((4, 8)), "[Hours](nostos:cite/q1)\n");
    assert_eq!(
        contents(&buffer),
        "see\n\n[Hours](nostos:cite/q1)\n\n and on"
    );

    // A plain insert keeps the old rules.
    let buffer = buffer_with("one line");
    place_block(&buffer, None, BLOCK);
    assert_eq!(contents(&buffer), format!("one line\n\n{BLOCK}"));
}

/// Run the main loop until `done` is true, so the daemon's answer arrives.
fn pump(done: impl Fn() -> bool) {
    let context = glib::MainContext::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    while !done() {
        assert!(Instant::now() < deadline, "the main loop timed out");
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn wait_for(duration: Duration) {
    let context = glib::MainContext::default();
    let until = Instant::now() + duration;
    while Instant::now() < until {
        context.iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn settle() {
    wait_for(Duration::from_millis(400));
}

fn press(palette: &Rc<QuotePalette>, key: gdk::Key, state: gdk::ModifierType) -> bool {
    let stopped = palette.handle_key(key, 0, state) == glib::Propagation::Stop;
    // A key press ends with the idle that withdraws the palette's permission.
    settle();
    stopped
}

/// Type `text` as a writer does: every key goes to the palette first, then
/// into the buffer.
fn type_keys(palette: &Rc<QuotePalette>, buffer: &sourceview::Buffer, text: &str) {
    for character in text.chars() {
        // Any plain key: the palette only needs to know a key was pressed.
        palette.handle_key(gdk::Key::a, 0, gdk::ModifierType::empty());
        buffer.insert_at_cursor(&character.to_string());
    }
    settle();
}

fn the_palette_follows_the_text_and_the_keys() {
    let root = tempfile::tempdir().expect("temp dir");
    let store = Store::open(root.path()).expect("store");
    let settings = Rc::new(RefCell::new(Settings::default()));
    let editor = EditorPage::new(
        store,
        settings,
        gtk::Stack::new(),
        gtk::CssProvider::new(),
        Rc::new(SharedBattery::new()),
        Rc::new(FakeBacklight::absent()),
    );
    editor.create_new_file().expect("new file");
    // The popover needs a window to stand on.
    let window = gtk::Window::new();
    window.set_default_size(1280, 800);
    window.set_child(Some(&editor.widget));
    window.present();
    settle();
    let client = Client::new(Arc::new(FakeDaemon::demo()));
    let palette = QuotePalette::new(client, Rc::clone(&editor));
    let buffer = editor.buffer();
    let none = gdk::ModifierType::empty();

    // An email address never opens it.
    type_keys(&palette, &buffer, "write to me@example.com");
    assert!(!palette.is_open(), "mid-word @ does nothing");

    // `@` at the start of a word does, and the typed words are the query.
    type_keys(&palette, &buffer, " and @attention");
    assert!(palette.is_open());
    let typed = contents(&buffer);
    assert!(typed.ends_with(" and @attention"), "{typed:?}");

    // Esc closes it and the text stays; typing on does not reopen it.
    assert!(press(&palette, gdk::Key::Escape, none));
    assert!(!palette.is_open());
    assert_eq!(contents(&buffer), typed, "Esc leaves the text as typed");
    type_keys(&palette, &buffer, "s");
    assert!(!palette.is_open(), "Esc keeps this @ closed");

    // Ctrl+' opens it at the caret with a fresh `@`; Esc takes it back.
    type_keys(&palette, &buffer, " ");
    let before = contents(&buffer);
    assert!(press(
        &palette,
        gdk::Key::apostrophe,
        gdk::ModifierType::CONTROL_MASK
    ));
    assert!(palette.is_open());
    assert_eq!(contents(&buffer), format!("{before}@"));
    assert!(press(&palette, gdk::Key::Escape, none));
    assert!(!palette.is_open());
    assert_eq!(contents(&buffer), before, "the stray @ is gone");

    // Choose with the keyboard: Down to the second result, Enter inserts the
    // quote and its citation in place of `@room`.
    type_keys(&palette, &buffer, "\n\n@room");
    assert!(palette.is_open());
    pump(|| palette.result_count() >= 2);
    let typed = contents(&buffer);
    assert!(press(&palette, gdk::Key::Down, none));
    assert!(press(&palette, gdk::Key::Return, none));
    assert!(!palette.is_open());
    let after = contents(&buffer);
    assert!(!after.contains("@room"), "{after:?}");
    assert!(
        after.contains("> Silence is not the absence of work"),
        "{after:?}"
    );
    assert!(after.contains("(nostos:cite/"), "{after:?}");
    buffer.undo();
    assert_eq!(contents(&buffer), typed, "one undo restores @room");

    // Shift+Enter inserts the citation alone.
    buffer.place_cursor(&buffer.end_iter());
    pump_open(&palette, &buffer);
    assert!(press(
        &palette,
        gdk::Key::Return,
        gdk::ModifierType::SHIFT_MASK
    ));
    let after = contents(&buffer);
    assert!(!after.contains("@room"), "{after:?}");
    assert!(!after.ends_with("\n> "), "{after:?}");
    assert!(after.trim_end().ends_with(")"), "{after:?}");
}

/// Bring the palette back on the `@room` at the end of the buffer by moving
/// the caret there with a key, and wait for its answer.
fn pump_open(palette: &Rc<QuotePalette>, buffer: &sourceview::Buffer) {
    palette.handle_key(gdk::Key::End, 0, gdk::ModifierType::empty());
    buffer.place_cursor(&buffer.end_iter());
    settle();
    assert!(palette.is_open(), "the caret came back to @room");
    pump(|| palette.result_count() >= 1);
}

/// Ctrl+K opens one palette from the editor and from every screen, filters by
/// fuzzy words, runs an action and opens any file by name.
fn the_command_palette_finds_every_action() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(
        &[
            ("Alpha.md", "# Alpha\n"),
            ("Novel/Chapter one.md", "# Chapter one\n"),
            ("Zebra.md", "# Zebra\n"),
        ],
        "Alpha.md",
    );

    // The editor: the curated first rows, then "exp" lands on Export.
    shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(shell.palette.is_open());
    assert_eq!(shell.palette.labels()[0], "New file");
    shell.type_text("exp");
    assert_eq!(shell.palette.selected_label().as_deref(), Some("Export…"));
    shell.press("Esc", gdk::Key::Escape, none);
    assert!(!shell.palette.is_open());
    assert!(contents(&shell.editor.buffer()).contains("# Alpha"));

    // Every screen: the palette floats over Files and still opens a document.
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(shell.palette.is_open());
    assert_eq!(shell.visible(), "files");
    shell.type_text("zebra");
    let label = shell.palette.selected_label().expect("a row");
    assert_eq!(label, "Open: Zebra");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(!shell.palette.is_open(), "running closes the palette");
    assert_eq!(shell.visible(), "editor");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Zebra.md"))
    );

    // A theme by name, and the palette closes at once.
    shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
    shell.type_text("sepia");
    assert_eq!(
        shell.palette.selected_label().as_deref(),
        Some("Theme: Sepia")
    );
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(!shell.palette.is_open());
    assert_eq!(shell.settings.borrow().theme.label(), "Sepia");

    // Focus mode is a toggle: the row says what Enter will do.
    shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
    shell.type_text("focus");
    assert_eq!(
        shell.palette.selected_label().as_deref(),
        Some("Turn focus mode on")
    );
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.settings.borrow().focus_mode);

    // First run is a closed flow: Ctrl+K does nothing there.
    shell.stack.set_visible_child_name("first_run");
    shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
    assert!(!shell.palette.is_open());
    shell.stack.set_visible_child_name("editor");

    // "Keyboard shortcuts" in the palette opens the same card as Ctrl+/.
    shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
    shell.type_text("keyboard");
    assert_eq!(
        shell.palette.selected_label().as_deref(),
        Some("Keyboard shortcuts")
    );
    shell.press("Enter", gdk::Key::Return, none);
    assert!(!shell.palette.is_open());
    assert!(shell.key_sheet.is_open());
    shell.press("Esc", gdk::Key::Escape, none);
    assert!(!shell.key_sheet.is_open());
}

/// Ctrl+/ opens the key sheet; `?` stays an ordinary character.
fn the_key_sheet_is_behind_ctrl_slash_only() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");

    shell.type_text("?");
    assert!(contents(&shell.editor.buffer()).ends_with('?'));
    assert!(!shell.key_sheet.is_open(), "? types a character");

    shell.press("Ctrl+/", gdk::Key::slash, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(shell.key_sheet.is_open());
    assert!(!shell.palette.is_open());
    // The card owns the keyboard: a letter does not reach the text.
    let before = contents(&shell.editor.buffer());
    shell.press("x", gdk::Key::x, none);
    assert_eq!(contents(&shell.editor.buffer()), before);
    shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
    assert!(!shell.palette.is_open(), "the sheet stays on top of Ctrl+K");
    shell.press("Esc", gdk::Key::Escape, none);
    assert!(!shell.key_sheet.is_open());
}

/// The start hint appears in an empty document and leaves with the first
/// character; it never comes back in that document.
fn the_start_hint_waits_for_the_first_character() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    assert!(
        !shell.editor.start_hint_visible(),
        "a document with text shows no hint"
    );

    shell.press("Ctrl+N", gdk::Key::n, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(shell.editor.start_hint_visible(), "the new file is empty");

    shell.type_text("H");
    assert!(
        !shell.editor.start_hint_visible(),
        "the first character clears it"
    );
    shell.editor.buffer().set_text("");
    settle();
    assert!(
        !shell.editor.start_hint_visible(),
        "it never returns in the same document"
    );
}

/// The one confirmation card starts on Cancel: Esc and Enter alone cancel,
/// and only Right then Enter reaches the destructive button.
fn the_confirmation_keeps_the_safe_button_first() {
    let shell = TestShell::new(
        &[("Alpha.md", "# Alpha\n"), ("Zebra.md", "# Zebra\n")],
        "Alpha.md",
    );
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    let alpha = shell.root.join("Alpha.md");
    assert!(alpha.is_file());

    shell.press("Delete", gdk::Key::Delete, gdk::ModifierType::empty());
    wait_for_dialog_button("Delete");
    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    assert!(!has_dialog_button("Delete"), "Esc closed the card");
    assert!(alpha.is_file(), "Esc changed nothing");

    shell.press("Delete", gdk::Key::Delete, gdk::ModifierType::empty());
    wait_for_dialog_button("Delete");
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    assert!(
        !has_dialog_button("Delete"),
        "Enter on the safe button closed the card"
    );
    assert!(alpha.is_file(), "the safe default changed nothing");

    shell.press("Delete", gdk::Key::Delete, gdk::ModifierType::empty());
    wait_for_dialog_button("Delete");
    shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    assert!(!alpha.exists(), "Right then Enter deleted the file");
}

/// A drive plugged in while the Export screen is open turns the To row into
/// the drive and enables the action, without reopening the screen.
fn a_drive_arriving_enables_export() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.daemon.set_drives(Vec::new());
    shell.press("Ctrl+E", gdk::Key::e, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(
        !shell.export.can_export(),
        "without a drive there is no export"
    );
    shell.daemon.set_drives(vec![Drive {
        id: "usb-1".into(),
        label: "CARREL USB".into(),
        size_bytes: 12_400_000_000,
    }]);
    pump(|| shell.export.can_export());
}

/// The import result is on the screen once: no second copy in the status line
/// or anywhere else ("2 files imported into Imported.").
fn the_import_result_is_said_once() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.press("Ctrl+E", gdk::Key::e, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.press("i", gdk::Key::i, gdk::ModifierType::empty());
    settle();
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    pump(|| !shell.daemon.imported().is_empty());
    settle();
    let headline = "Imported 2 files from CARREL USB";
    let detail = "Saved in the Imported folder. Safe to remove.";
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), headline),
        1,
        "the import headline is said once"
    );
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), detail),
        1,
        "the import detail is said once"
    );
    shell.press("i", gdk::Key::i, gdk::ModifierType::empty());
    settle();
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), headline),
        0,
        "I starts the import again"
    );
}

/// The choices survive leaving the screen: .docx and the current file are
/// remembered after Esc, so Ctrl+E Enter exports again in Word.
fn export_remembers_after_leaving_the_screen() {
    let shell = TestShell::new(
        &[("The quiet morning.md", "# The quiet morning\n")],
        "The quiet morning.md",
    );
    shell.press("Ctrl+E", gdk::Key::e, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
    shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    pump(|| !shell.daemon.exported().is_empty());
    settle();
    assert_eq!(
        ExportPrefs::load(&shell.root).format,
        ExportFormat::Docx,
        "the last format is on disk"
    );

    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    settle();
    shell.press("Ctrl+E", gdk::Key::e, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    pump(|| shell.daemon.exported().len() == 2);
    let exported = shell.daemon.exported();
    assert_eq!(
        exported[1].1, "docx",
        "the format survived leaving the screen"
    );
    assert_eq!(exported[1].0, vec!["The quiet morning.md".to_owned()]);

    // E on the finished result is "Export something else".
    settle();
    shell.press("e", gdk::Key::e, gdk::ModifierType::empty());
    settle();
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    pump(|| shell.daemon.exported().len() == 3);
    assert_eq!(shell.daemon.exported()[2].1, "docx");
}

/// How many visible places on the screen contain `needle`. A duplicated
/// result would be two labels or a label plus a text view.
fn text_on_screen(widget: &gtk::Widget, needle: &str) -> usize {
    if !widget.is_mapped() {
        return 0;
    }
    let mut count = 0;
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        if label.text().contains(needle) {
            count += 1;
        }
    }
    if let Some(view) = widget.downcast_ref::<gtk::TextView>() {
        let buffer = view.buffer();
        let text = buffer.text(&buffer.start_iter(), &buffer.end_iter(), true);
        count += text.matches(needle).count();
    }
    let mut child = widget.first_child();
    while let Some(child_widget) = child {
        count += text_on_screen(&child_widget, needle);
        child = child_widget.next_sibling();
    }
    count
}

/// F2 turns the selected row itself into the entry, with the name shown
/// without its extension, holds real GTK focus so typing edits it, and
/// Enter saves it back with the extension.
fn rename_happens_in_the_place_of_the_row() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.press("F2", gdk::Key::F2, gdk::ModifierType::empty());
    settle();
    let entry = gtk::Window::list_toplevels()
        .iter()
        .find_map(|window| visible_entry(window.upcast_ref()))
        .expect("the selected row is an entry");
    assert_eq!(entry.text(), "Alpha", "the .md extension is hidden");
    assert!(
        crate::ui::entry_has_focus(&entry),
        "F2 rename entry must hold GTK focus so typing edits the name"
    );
    assert_eq!(entry.selection_bounds(), Some((0, 5)));
    assert_eq!(
        shell.keys.handle(gdk::Key::b, gdk::ModifierType::empty()),
        glib::Propagation::Proceed,
        "typed characters must reach the focused rename entry"
    );
    assert_eq!(
        shell.keys.handle(gdk::Key::Tab, gdk::ModifierType::empty()),
        glib::Propagation::Stop,
        "Tab must not move focus out of the inline rename entry"
    );
    assert_eq!(
        shell
            .keys
            .handle(gdk::Key::ISO_Left_Tab, gdk::ModifierType::SHIFT_MASK),
        glib::Propagation::Stop,
        "Shift+Tab must not move focus out of the inline rename entry"
    );
    assert!(crate::ui::entry_has_focus(&entry));
    entry.delete_selection();
    let mut pos = 0;
    entry.insert_text("Beta", &mut pos);
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    assert!(shell.root.join("Beta.md").is_file(), "renamed in place");
    assert!(!shell.root.join("Alpha.md").exists());
}

/// Ctrl+Shift+N on Files inserts a focused folder entry, accepts edits, and
/// creates the folder on Enter.
fn new_folder_focuses_the_entry_and_creates_folder() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.press(
        "Ctrl+Shift+N",
        gdk::Key::n,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
    );
    settle();
    let entry = gtk::Window::list_toplevels()
        .iter()
        .find_map(|window| visible_entry(window.upcast_ref()))
        .expect("the new folder row is an entry");
    assert!(
        crate::ui::entry_has_focus(&entry),
        "New Folder entry must hold GTK focus so typing works"
    );
    assert_eq!(
        shell.keys.handle(gdk::Key::d, gdk::ModifierType::empty()),
        glib::Propagation::Proceed,
        "typed characters must reach the focused new-folder entry"
    );
    assert_eq!(
        shell.keys.handle(gdk::Key::Tab, gdk::ModifierType::empty()),
        glib::Propagation::Stop,
        "Tab must not move focus out of the inline new-folder entry"
    );
    assert_eq!(
        shell
            .keys
            .handle(gdk::Key::ISO_Left_Tab, gdk::ModifierType::SHIFT_MASK),
        glib::Propagation::Stop,
        "Shift+Tab must not move focus out of the inline new-folder entry"
    );
    assert!(crate::ui::entry_has_focus(&entry));
    let mut pos = 0;
    entry.insert_text("Drafts", &mut pos);
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    assert!(
        shell.root.join("Drafts").is_dir(),
        "folder created on Enter"
    );
}

/// Renaming the open file via Ctrl+K ("rename") and Ctrl+Shift+R keeps the
/// document open with the cursor intact, updates the editor header, validates
/// errors, and leaves F2 toggling focus mode.
fn rename_current_file_via_palette_and_shortcut() {
    let none = gdk::ModifierType::empty();
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let ctrl_shift = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;
    let shell = TestShell::new(
        &[
            (
                "Novel/Chapter one.md",
                "# Chapter one\n\nFirst paragraph.\n",
            ),
            ("Novel/Chapter two.md", "# Chapter two\n"),
        ],
        "Novel/Chapter one.md",
    );
    // Place the caret inside the body text, not at the end.
    shell.editor.select_range(16, 0);
    settle();
    assert_eq!(shell.editor.buffer().cursor_position(), 16);

    // 1. Trigger via Ctrl+K -> "rename" -> Enter.
    shell.press("Ctrl+K", gdk::Key::k, ctrl);
    settle();
    shell.type_text("rename");
    assert_eq!(
        shell.palette.selected_label().as_deref(),
        Some("Rename current file…")
    );
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.rename_sheet.is_open());
    assert_eq!(shell.visible(), "editor");
    let entry = shell.rename_sheet.entry().clone();
    assert!(
        crate::ui::entry_has_focus(&entry),
        "rename sheet entry holds GTK focus"
    );
    assert_eq!(entry.text(), "Chapter one");
    assert_eq!(entry.selection_bounds(), Some((0, 11)));

    // Invalid name shows an error and keeps the sheet open and focused.
    entry.set_text("bad/name");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.rename_sheet.is_open());
    assert!(shell.rename_sheet.error_text().is_some());
    assert!(crate::ui::entry_has_focus(&entry));

    // Duplicate name shows an error and keeps the sheet open.
    entry.set_text("Chapter two");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.rename_sheet.is_open());
    assert_eq!(
        shell.rename_sheet.error_text().as_deref(),
        Some("“Chapter two” already exists.")
    );

    // Esc cancels cleanly and keeps the cursor intact.
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert!(!shell.rename_sheet.is_open());
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Novel/Chapter one.md"))
    );
    assert_eq!(shell.editor.buffer().cursor_position(), 16);

    // 2. Trigger via Ctrl+Shift+R and save a valid new name.
    shell.press("Ctrl+Shift+R", gdk::Key::r, ctrl_shift);
    settle();
    assert!(shell.rename_sheet.is_open());
    assert!(crate::ui::entry_has_focus(&entry));
    assert_eq!(
        shell.keys.handle(gdk::Key::c, none),
        glib::Propagation::Proceed,
        "typing reaches the focused rename entry"
    );
    entry.delete_selection();
    let mut pos = 0;
    entry.insert_text("Chapter three", &mut pos);
    shell.press("Enter", gdk::Key::Return, none);
    settle();

    assert!(!shell.rename_sheet.is_open());
    assert_eq!(shell.visible(), "editor");
    assert!(shell.root.join("Novel/Chapter three.md").is_file());
    assert!(!shell.root.join("Novel/Chapter one.md").exists());
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Novel/Chapter three.md"))
    );
    assert_eq!(shell.editor.document_name_text(), "Novel / Chapter three");
    assert_eq!(
        shell.editor.buffer().cursor_position(),
        16,
        "cursor position survives rename"
    );

    // F2 in the editor still toggles focus mode.
    let before_focus = shell.settings.borrow().focus_mode;
    shell.press("F2", gdk::Key::F2, none);
    assert_ne!(shell.settings.borrow().focus_mode, before_focus);
}

/// Regression tests for RenameSheet: Tab/Shift+Tab cannot leak focus to the
/// dimmed editor behind it, Ctrl+Z undo survives rename_current, and
/// maybe_name_untitled pauses while RenameSheet is open.
fn rename_sheet_traps_tab_pauses_auto_naming_and_preserves_undo() {
    let none = gdk::ModifierType::empty();
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let ctrl_shift = gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK;

    // 1. Tab / Shift+Tab keep focus inside RenameSheet and Ctrl+Z undo survives rename.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        let buffer = shell.editor.buffer();
        let before_edit = contents(&buffer);
        buffer.begin_user_action();
        shell.type_text("Extra words");
        buffer.end_user_action();
        assert!(buffer.can_undo());

        shell.press("Ctrl+Shift+R", gdk::Key::r, ctrl_shift);
        settle();
        assert!(shell.rename_sheet.is_open());
        let entry = shell.rename_sheet.entry().clone();
        assert!(crate::ui::entry_has_focus(&entry));
        assert!(!shell.editor.view().has_focus());

        assert_eq!(
            shell.keys.handle(gdk::Key::Tab, none),
            glib::Propagation::Stop,
            "Tab must not escape RenameSheet"
        );
        assert_eq!(
            shell
                .keys
                .handle(gdk::Key::ISO_Left_Tab, gdk::ModifierType::SHIFT_MASK),
            glib::Propagation::Stop,
            "Shift+Tab must not escape RenameSheet"
        );
        assert_eq!(
            shell.keys.handle(gdk::Key::KP_Tab, none),
            glib::Propagation::Stop,
            "KP_Tab must not escape RenameSheet"
        );
        settle();
        assert!(
            crate::ui::entry_has_focus(&entry),
            "focus stays in RenameSheet entry after Tab / Shift+Tab"
        );
        assert!(!shell.editor.view().has_focus());

        entry.set_text("Beta");
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        assert!(!shell.rename_sheet.is_open());
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Beta.md"))
        );

        assert!(buffer.can_undo(), "undo history survives rename_current");
        assert_eq!(
            shell.keys.handle(gdk::Key::z, ctrl),
            glib::Propagation::Proceed,
            "Ctrl+Z reaches the editor after RenameSheet closes"
        );
        buffer.undo();
        assert_eq!(
            contents(&buffer),
            before_edit,
            "undo restores the pre-edit text after rename"
        );
    }

    // 2. maybe_name_untitled pauses while RenameSheet is open, resets the timer on
    //    cancel, and manual rename on an Untitled file keeps undo history.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.press("Ctrl+N", gdk::Key::n, ctrl);
        settle();
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Untitled.md"))
        );

        let buffer = shell.editor.buffer();
        buffer.begin_user_action();
        shell.type_text("First line title");
        buffer.end_user_action();
        shell.editor.select_range(5, 0);

        shell.press("Ctrl+Shift+R", gdk::Key::r, ctrl_shift);
        settle();
        assert!(shell.rename_sheet.is_open());

        // Wait past the 1.5 s auto-name delay so the 1 s timer runs while open.
        wait_for(Duration::from_millis(2100));
        shell.editor.maybe_name_untitled(false);
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Untitled.md")),
            "maybe_name_untitled must do nothing while RenameSheet is open"
        );
        assert_eq!(shell.editor.buffer().cursor_position(), 5);
        assert!(buffer.can_undo());

        // Cancelling resets last_edit_at, then auto-naming resumes after the pause.
        shell.press("Esc", gdk::Key::Escape, none);
        settle();
        assert!(!shell.rename_sheet.is_open());
        shell.editor.maybe_name_untitled(false);
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Untitled.md")),
            "cancelling RenameSheet gives a fresh grace window before auto-naming"
        );
        pump(|| shell.editor.current_rel().as_deref() == Some(Path::new("First line title.md")));

        // Renaming an Untitled file manually keeps undo history and prevents auto-naming.
        shell.press("Ctrl+N", gdk::Key::n, ctrl);
        settle();
        let buffer = shell.editor.buffer();
        buffer.begin_user_action();
        shell.type_text("Ignored heading");
        buffer.end_user_action();
        shell.press("Ctrl+Shift+R", gdk::Key::r, ctrl_shift);
        settle();
        wait_for(Duration::from_millis(2100));
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Untitled.md"))
        );
        shell.rename_sheet.entry().set_text("Chosen name");
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Chosen name.md"))
        );
        assert!(shell.root.join("Chosen name.md").is_file());
        assert!(buffer.can_undo());
        buffer.undo();
        assert_eq!(contents(&buffer), "");
    }
}

/// Typing on the Files screen searches every folder at once: no field to
/// focus, Backspace edits the query, Esc clears it before it leaves, and a
/// query that matches nothing says so.
fn files_search_finds_a_document_in_any_folder() {
    let shell = TestShell::new(
        &[
            ("The quiet morning.md", "# The quiet morning\n"),
            ("Novel/Chapter one.md", "# Chapter one\n"),
            ("Notes.md", "# Notes\n"),
        ],
        "The quiet morning.md",
    );
    let ctrl_o = gdk::ModifierType::CONTROL_MASK;
    let none = gdk::ModifierType::empty();

    shell.press("Ctrl+O", gdk::Key::o, ctrl_o);
    settle();
    shell.type_search("quiet");
    shell.press("Enter", gdk::Key::Return, none);
    assert_eq!(shell.visible(), "editor");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("The quiet morning.md"))
    );

    // A hit in another folder shows its folder path after the name.
    shell.press("Ctrl+O", gdk::Key::o, ctrl_o);
    settle();
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    shell.type_search("chapter");
    assert!(
        shell.has_label("Novel"),
        "the folder path sits dim after the name"
    );
    shell.press("Enter", gdk::Key::Return, none);
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Novel/Chapter one.md"))
    );

    // No match: the exact sentence, and Enter does nothing.
    shell.press("Ctrl+O", gdk::Key::o, ctrl_o);
    settle();
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    shell.type_search("zzzqx");
    assert!(shell.has_label("No documents match “zzzqx”"));
    shell.press("Enter", gdk::Key::Return, none);
    assert_eq!(shell.visible(), "files");

    // Backspace edits the query; Esc clears it and the next Esc leaves.
    shell.press("BackSpace", gdk::Key::BackSpace, none);
    assert!(shell.has_label("No documents match “zzzq”"));
    shell.press("Esc", gdk::Key::Escape, none);
    assert!(shell.has_label("All files"));
    assert_eq!(shell.visible(), "files");
    shell.press("Esc", gdk::Key::Escape, none);
    assert_eq!(shell.visible(), "editor");
}

/// Shift+M appends "M" while a search query is active, and only enters Move
/// mode when the query is empty. The Files hint bar names Shift+M.
fn files_shift_m_types_in_search_and_moves_when_empty() {
    let shell = TestShell::new(
        &[
            ("Novel/Chapter M.md", "# Chapter M\n"),
            ("Alpha.md", "# Alpha\n"),
        ],
        "Alpha.md",
    );
    let none = gdk::ModifierType::empty();
    let shift = gdk::ModifierType::SHIFT_MASK;

    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(
        shell.has_label("Shift+M"),
        "the Files hint bar should show Shift+M for Move"
    );

    // While typing a search query, Shift+M appends "M" instead of hijacking to Move mode.
    shell.type_search("chapter ");
    shell.press("Shift+M", gdk::Key::m, shift);
    settle();
    assert_eq!(shell.files.query(), "chapter M");
    assert!(
        !shell.files.is_move_mode(),
        "Shift+M during search must not enter Move mode"
    );
    assert!(shell.has_label("Search “chapter M”"));

    // Real X11/Wayland events deliver the uppercase keysym with SHIFT_MASK.
    shell.press("BackSpace", gdk::Key::BackSpace, none);
    shell.press("Shift+M", gdk::Key::M, shift);
    settle();
    assert_eq!(shell.files.query(), "chapter M");
    assert!(!shell.files.is_move_mode());

    // Clearing the query back to empty lets Shift+M enter Move mode.
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert_eq!(shell.files.query(), "");
    assert!(!shell.files.is_move_mode());

    shell.press("Shift+M", gdk::Key::m, shift);
    settle();
    assert!(
        shell.files.is_move_mode(),
        "Shift+M with an empty query must enter Move mode"
    );
    assert!(shell.has_label("Move “Alpha” to…"));

    // Cancel Move mode, reselect the document, and verify uppercase keysym enters Move mode too.
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert!(!shell.files.is_move_mode());
    shell.press("Home", gdk::Key::Home, none);
    shell.press("Shift+M", gdk::Key::M, shift);
    settle();
    assert!(shell.files.is_move_mode());
}

/// The last opened document is the first row of the Files screen, so Enter
/// reopens it without hunting through the folder tree.
fn recent_files_open_from_the_files_screen() {
    let shell = TestShell::new(
        &[
            ("Novel/Chapter one.md", "# Chapter one\n"),
            ("Alpha.md", "# Alpha\n"),
        ],
        "Novel/Chapter one.md",
    );
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(shell.has_label("Your writing"));
    // The first page is selected, not the Novel folder.
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    assert_eq!(shell.visible(), "editor");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Novel/Chapter one.md"))
    );
}

/// A newly created document writes only one file on disk (across first save,
/// title-based rename, and later saves), appears once in recent_files(), and
/// Your writing shows it as a page and, under "All files", as a row. Inside a
/// folder the title is the folder's name and the list needs no header.
fn new_document_has_one_file_one_page_and_one_row() {
    let visible_entries = |dir: &Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .expect("read writing dir")
            .filter_map(|entry| {
                let name = entry.ok()?.file_name().to_string_lossy().into_owned();
                (!name.starts_with('.')).then_some(name)
            })
            .collect();
        names.sort();
        names
    };

    // Part 1: empty writing root -> start a new document, save, auto-name, save again.
    {
        let shell = TestShell::new(&[], "");
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Untitled.md"))
        );

        // First save.
        shell.type_text("# Morning notes\n\nFirst draft.");
        shell.editor.flush();
        assert_eq!(visible_entries(&shell.root), vec!["Untitled.md"]);

        // Title-based rename replaces Untitled.md rather than writing a second file.
        shell.editor.maybe_name_untitled(true);
        settle();
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Morning notes.md"))
        );
        assert_eq!(visible_entries(&shell.root), vec!["Morning notes.md"]);
        let store = Store::open(&shell.root).expect("store");
        assert_eq!(
            store.recent_files(),
            vec![PathBuf::from("Morning notes.md")]
        );

        // Later save still leaves exactly one file on disk and one recent entry.
        shell.type_text("\n\nSecond paragraph.");
        shell.editor.flush();
        assert_eq!(visible_entries(&shell.root), vec!["Morning notes.md"]);
        assert_eq!(
            store.recent_files(),
            vec![PathBuf::from("Morning notes.md")]
        );

        // The page comes first, then "All files".
        shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
        settle();
        let page = shell.stack.visible_child().expect("files page");
        assert_eq!(
            files_list_rows(&page),
            vec![
                (false, "Morning notes".to_owned()),
                (true, "All files".to_owned()),
                (false, "Morning notes".to_owned()),
            ]
        );
    }

    // Part 2: a folder shows its own name as the title and only what is in it.
    {
        let shell = TestShell::new(
            &[
                ("Novel/Chapter one.md", "# Chapter one\n"),
                ("Alpha.md", "# Alpha\n"),
            ],
            "Alpha.md",
        );
        shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
        settle();
        let page = shell.stack.visible_child().expect("files page");
        assert_eq!(
            files_list_rows(&page),
            vec![
                (false, "Alpha".to_owned()),
                (true, "All files".to_owned()),
                (false, "Novel".to_owned()),
                (false, "Alpha".to_owned()),
            ]
        );

        // Down steps over the "All files" header to Novel/, Enter opens it.
        shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        settle();
        assert_eq!(
            files_list_rows(&page),
            vec![(false, "Chapter one".to_owned())]
        );
        assert!(shell.has_label("Novel"), "the title is the folder");

        // Esc is one step back: to the top, on the folder, then to the text.
        shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
        assert_eq!(shell.visible(), "files");
        assert!(shell.has_label("Your writing"));
        assert_eq!(files_list_rows(&page).len(), 4);
        shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
        assert_eq!(shell.visible(), "editor");
    }
}

/// The last documents lie side by side: Left and Right choose one, every action
/// follows the choice, and the arrows stop at both ends.
/// Ctrl+O right after the last word: the autosave has not run, but the page
/// has its words, and a new file its name.
fn the_open_page_shows_words_that_are_not_saved_yet() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.press("Ctrl+N", gdk::Key::n, gdk::ModifierType::CONTROL_MASK);
    settle();
    let buffer = shell.editor.buffer();
    type_text(&buffer, "Morning at the lake\n\nThe water was still.");
    let open = || {
        shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
        settle();
        let page = shell.stack.visible_child().expect("files page");
        let card = find_class(&page, "chosen").expect("a chosen page");
        let label = |class: &str| {
            find_class(&card, class)
                .and_then(|widget| widget.downcast::<gtk::Label>().ok())
                .map(|label| label.text().to_string())
                .unwrap_or_default()
        };
        (label("card-name"), label("paper-body"))
    };
    let (name, body) = open();
    assert_eq!(name, "Morning at the lake");
    assert_eq!(body, "Morning at the lake\nThe water was still.");

    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    settle();
    buffer.insert(&mut buffer.end_iter(), " So was I.");
    let (_, body) = open();
    assert!(body.ends_with("So was I."), "{body}");
}

fn the_recent_pages_follow_left_and_right() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(
        &[("Alpha.md", "# Alpha\n"), ("Zebra.md", "# Zebra\n")],
        "Alpha.md",
    );
    shell
        .editor
        .open_rel(Path::new("Zebra.md"))
        .expect("open Zebra");
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    let chosen = || {
        let page = shell.stack.visible_child().expect("files page");
        let card = find_class(&page, "chosen").expect("a chosen page");
        let name = find_class(&card, "card-name").expect("its name");
        name.downcast::<gtk::Label>().expect("a label").text()
    };
    assert_eq!(chosen(), "Zebra", "the newest page comes first");
    shell.press("Left", gdk::Key::Left, none);
    assert_eq!(chosen(), "Zebra");
    shell.press("Right", gdk::Key::Right, none);
    shell.press("Right", gdk::Key::Right, none);
    assert_eq!(chosen(), "Alpha");

    // Rename happens under the page that is chosen.
    shell.press("F2", gdk::Key::F2, none);
    settle();
    let field = gtk::prelude::GtkWindowExt::focus(&shell.window)
        .and_then(|widget| widget.ancestor(gtk::Entry::static_type()))
        .and_then(|widget| widget.downcast::<gtk::Entry>().ok())
        .expect("the name is a field");
    assert_eq!(field.text(), "Alpha");
    assert!(field.ancestor(gtk::ListBoxRow::static_type()).is_some());
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert_eq!(chosen(), "Alpha", "Esc leaves the name as it was");

    shell.press("Enter", gdk::Key::Return, none);
    assert_eq!(shell.visible(), "editor");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Alpha.md"))
    );
}

/// A mouse can do what the keys do: the way back at the top of a screen, the
/// Menu on the bottom line, a row of the menu, and the page behind a card.
fn the_pointer_finds_the_same_ways_as_the_keys() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    let page = || shell.stack.visible_child().expect("a page");

    click(&find_class(&page(), "menu-link").expect("Menu on the bottom line"));
    assert!(shell.palette.is_open());
    click(&shell.dim);
    assert!(
        !shell.palette.is_open(),
        "a click beside the menu closes it"
    );

    shell.press("Ctrl+,", gdk::Key::comma, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(shell.visible(), "settings");
    assert!(shell.has_label("Alpha"), "the way back names the document");
    click(&find_class(&page(), "back-link").expect("the way back"));
    assert_eq!(shell.visible(), "editor");

    // An on/off row is a switch: Enter turns it.
    shell.settings_page.open_row(SettingRow::Spellcheck);
    settle();
    let before = shell.settings.borrow().spellcheck;
    shell.press("Enter", gdk::Key::Return, none);
    assert_eq!(shell.settings.borrow().spellcheck, !before);
}

/// Opening a folder lands on its first entry.
fn opening_a_folder_starts_at_its_first_entry() {
    let shell = TestShell::new(
        &[
            ("Novel/Chapter one.md", "# Chapter one\n"),
            ("Novel/Chapter two.md", "# Chapter two\n"),
            ("Alpha.md", "# Alpha\n"),
        ],
        "Alpha.md",
    );
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    // The page of Alpha is selected; Down reaches the Novel folder.
    shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    assert_eq!(shell.visible(), "files", "Enter opened the folder");
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    assert_eq!(shell.visible(), "editor");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Novel/Chapter one.md")),
        "the first row of the folder is selected"
    );
}

/// Ctrl+N from Files creates the document in the selected folder and opens
/// the editor at once; the first line names it.
fn new_file_from_files_lands_in_the_selected_folder() {
    let shell = TestShell::new(
        &[
            ("Novel/Chapter one.md", "# Chapter one\n"),
            ("Alpha.md", "# Alpha\n"),
        ],
        "Alpha.md",
    );
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    // The page of Alpha is selected; Down reaches the Novel folder.
    shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    shell.press("Ctrl+N", gdk::Key::n, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(shell.visible(), "editor");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Novel/Untitled.md"))
    );
    shell.type_text("Chapter two");
    pump(|| shell.editor.current_rel().as_deref() == Some(Path::new("Novel/Chapter two.md")));
    // The name goes to disk on the document's own thread.
    shell.editor.finish_rename();
    assert!(shell.root.join("Novel/Chapter two.md").is_file());
}

/// A sync conflict copy is marked; Enter offers Keep mine, Keep theirs and
/// Keep both, and each answer leaves the writer with the documents they chose.
fn a_conflict_copy_offers_three_ways() {
    const COPY: &str = "Notes (conflict 2026-11-13 0912 from Studio).md";
    const COPY_TEXT: &str = "# Notes, from the studio\n";
    let none = gdk::ModifierType::empty();
    let ctrl_o = gdk::ModifierType::CONTROL_MASK;

    // Keep both: the copy gets an ordinary name and the original stays.
    {
        let shell = TestShell::new(&[("Notes.md", "# Notes\n"), (COPY, COPY_TEXT)], "Notes.md");
        shell.press("Ctrl+O", gdk::Key::o, ctrl_o);
        settle();
        shell.type_search("conflict");
        assert!(shell.has_label("Conflict"));
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        wait_for_dialog_button("Keep mine");
        wait_for_dialog_button("Keep theirs");
        wait_for_dialog_button("Keep both");
        // Esc leaves both files exactly as they were.
        shell.press("Esc", gdk::Key::Escape, none);
        assert!(shell.root.join(COPY).is_file());
        // Enter opens the card again; the focused answer is the safe one.
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        wait_for_dialog_button("Keep both");
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        assert!(shell.root.join("Notes.md").is_file());
        assert!(!shell.root.join(COPY).exists());
        assert!(shell.root.join("Notes 2.md").is_file());
    }

    // Keep mine: the local document stays and the copy goes to the trash.
    {
        let shell = TestShell::new(&[("Notes.md", "# Notes\n"), (COPY, COPY_TEXT)], "Notes.md");
        shell.press("Ctrl+O", gdk::Key::o, ctrl_o);
        settle();
        shell.type_search("conflict");
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        wait_for_dialog_button("Keep mine");
        // Keep both has focus; two Lefts reach Keep mine.
        shell.press("Left", gdk::Key::Left, none);
        shell.press("Left", gdk::Key::Left, none);
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        assert!(!shell.root.join(COPY).exists());
        assert_eq!(
            std::fs::read_to_string(shell.root.join("Notes.md")).unwrap(),
            "# Notes\n"
        );
    }

    // Keep theirs: the other side's version becomes the document.
    {
        let shell = TestShell::new(&[("Notes.md", "# Notes\n"), (COPY, COPY_TEXT)], "Notes.md");
        shell.press("Ctrl+O", gdk::Key::o, ctrl_o);
        settle();
        shell.type_search("conflict");
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        wait_for_dialog_button("Keep theirs");
        // Keep both has focus; one Left reaches Keep theirs.
        shell.press("Left", gdk::Key::Left, none);
        shell.press("Enter", gdk::Key::Return, none);
        settle();
        assert!(!shell.root.join(COPY).exists());
        assert_eq!(
            std::fs::read_to_string(shell.root.join("Notes.md")).unwrap(),
            COPY_TEXT
        );
    }
}

/// The entry the writer can actually type into: hidden stack children keep
/// their own `visible` flag, so mapped is the question that matters.
/// Trash is one screen under Files (Ctrl+T) and the command palette. It lists
/// deleted items with their original folder and date, restores without
/// overwriting a clash, recreates folders, and empties only after the shared
/// confirmation card (Cancel focused first).
fn trash_restores_and_empties_from_files_and_palette() {
    let shell = TestShell::new(
        &[
            ("Alpha.md", "# Alpha\n"),
            ("Novel/Chapter one.md", "# Chapter one\n"),
        ],
        "Alpha.md",
    );
    let none = gdk::ModifierType::empty();
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let store = Store::open(&shell.root).expect("store");

    // From Files, Ctrl+T opens the Trash; an empty trash is a state.
    shell.press("Ctrl+O", gdk::Key::o, ctrl);
    settle();
    assert!(shell.has_label("Ctrl+T"), "Files hints Trash");
    assert!(shell.has_label("Trash"), "Files hints Trash");
    shell.press("Ctrl+T", gdk::Key::t, ctrl);
    settle();
    assert_eq!(shell.visible(), "trash");
    assert!(shell.has_label("Trash is empty"));
    assert!(shell.has_label("Deleted files stay here until you empty the trash."));

    // From the command palette too.
    shell.press("Esc", gdk::Key::Escape, none);
    assert_eq!(shell.visible(), "editor");
    shell.press("Ctrl+K", gdk::Key::k, ctrl);
    shell.type_text("trash");
    assert_eq!(shell.palette.selected_label().as_deref(), Some("Trash"));
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert_eq!(shell.visible(), "trash");

    // Delete a nested document, then put a new one at the same path.
    store
        .delete(Path::new("Novel/Chapter one.md"))
        .expect("delete");
    std::fs::write(shell.root.join("Novel/Chapter one.md"), "new current").unwrap();

    // Reopen Trash so the list refreshes.
    shell.press("Esc", gdk::Key::Escape, none);
    shell.press("Ctrl+K", gdk::Key::k, ctrl);
    shell.type_text("trash");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.has_label("Chapter one"), "name without .md");
    assert!(shell.has_label("Novel"), "original folder");
    assert!(
        text_on_screen(shell.window.upcast_ref(), "Today") >= 1,
        "deletion date"
    );
    assert!(shell.has_label("Restore"));

    // Enter restores it under a free name; the existing file is untouched.
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Novel/Chapter one.md")).unwrap(),
        "new current"
    );
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Novel/Chapter one 2.md")).unwrap(),
        "# Chapter one\n"
    );
    assert!(shell.has_label("Trash is empty"));
    assert_eq!(shell.trash.len(), 0);

    // A deleted folder is restored as a folder; missing parents are recreated.
    std::fs::create_dir_all(shell.root.join("Letters/Part")).unwrap();
    std::fs::write(shell.root.join("Letters/Part/one.md"), "one").unwrap();
    store.delete(Path::new("Letters")).expect("delete folder");
    shell.press("Esc", gdk::Key::Escape, none);
    shell.press("Ctrl+K", gdk::Key::k, ctrl);
    shell.type_text("trash");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.has_label("Letters"));
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Letters/Part/one.md")).unwrap(),
        "one"
    );

    // Empty trash asks first, Cancel is focused, and only Right+Enter erases.
    std::fs::write(shell.root.join("Gone.md"), "gone").unwrap();
    store.delete(Path::new("Gone.md")).expect("delete");
    shell.press("Esc", gdk::Key::Escape, none);
    shell.press("Ctrl+K", gdk::Key::k, ctrl);
    shell.type_text("trash");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.has_label("Gone"));
    shell.press("E", gdk::Key::e, none);
    wait_for_dialog_button("Empty trash");
    assert!(has_dialog_label("Empty the trash?"));
    assert!(has_dialog_label(
        "Everything in the trash is erased and cannot be undone."
    ));
    shell.press("Enter", gdk::Key::Return, none);
    assert!(!has_dialog_button("Empty trash"), "Enter cancelled");
    assert!(shell.has_label("Gone"), "nothing was erased");

    shell.press("E", gdk::Key::e, none);
    wait_for_dialog_button("Empty trash");
    shell.press("Right", gdk::Key::Right, none);
    shell.press("Enter", gdk::Key::Return, none);
    pump(|| !shell.trash.is_busy());
    settle();
    assert!(shell.has_label("Trash is empty"));
    let left: Vec<_> = std::fs::read_dir(shell.root.join(".carrel/trash"))
        .unwrap()
        .flatten()
        .collect();
    assert!(left.is_empty(), "empty trash erased the entries");
    assert!(shell.root.join("Alpha.md").is_file(), "writing stays");

    // A stray leftover under the trash root is not listed, but E can clear it.
    std::fs::write(shell.root.join(".carrel/trash/leftover.tmp"), "x").unwrap();
    shell.press("Esc", gdk::Key::Escape, none);
    shell.press("Ctrl+K", gdk::Key::k, ctrl);
    shell.type_text("trash");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.has_label("Trash contains unlisted items"));
    assert!(shell.trash.can_empty_for_test());
    shell.press("E", gdk::Key::e, none);
    wait_for_dialog_button("Empty trash");
    shell.press("Right", gdk::Key::Right, none);
    shell.press("Enter", gdk::Key::Return, none);
    pump(|| !shell.trash.is_busy());
    settle();
    assert!(shell.has_label("Trash is empty"));
    assert!(!shell.root.join(".carrel/trash/leftover.tmp").exists());

    shell.press("Esc", gdk::Key::Escape, none);
    assert_eq!(shell.visible(), "editor");
}

/// Restoring waits for a pending auto-rename of the open document, so the
/// rename cannot overwrite the restored file.
fn trash_restore_finishes_a_pending_editor_rename() {
    let shell = TestShell::new(
        &[
            ("Alpha.md", "# Alpha\n"),
            ("Restored.md", "old restored text\n"),
        ],
        "Alpha.md",
    );
    let none = gdk::ModifierType::empty();
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let store = Store::open(&shell.root).expect("store");
    store.delete(Path::new("Restored.md")).expect("delete");

    // A new untitled document whose first line would name it Restored.md.
    shell.press("Ctrl+N", gdk::Key::n, ctrl);
    settle();
    shell.type_text("Restored");
    std::thread::sleep(Duration::from_millis(1600));
    shell.editor.maybe_name_untitled(false);

    // Open Trash straight away and restore the deleted document.
    shell.press("Ctrl+K", gdk::Key::k, ctrl);
    shell.type_text("trash");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(shell.has_label("Restored"));
    shell.press("Enter", gdk::Key::Return, none);
    settle();

    let current = shell
        .editor
        .current_rel()
        .expect("the new document still has a name");
    let current_text = std::fs::read_to_string(shell.root.join(&current)).unwrap();
    assert!(
        current_text.contains("Restored"),
        "the open document survived: {current:?} {current_text:?}"
    );
    let restored_text = std::fs::read_to_string(shell.root.join("Restored 2.md"))
        .expect("the restored copy is under a unique name");
    assert_eq!(restored_text, "old restored text\n");
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Restored.md")).unwrap(),
        current_text
    );
}

fn has_dialog_label(text: &str) -> bool {
    gtk::Window::list_toplevels()
        .into_iter()
        .any(|window| widget_has_label(window.upcast_ref(), text))
}

fn mapped_entry(widget: &gtk::Widget) -> Option<gtk::Entry> {
    if !widget.is_mapped() {
        return None;
    }
    if let Some(entry) = widget.downcast_ref::<gtk::Entry>() {
        return Some(entry.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = mapped_entry(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

// --- UI round 5 (Editor, issue #32) ---

/// The open document's name is one quiet line on the page: no extension, the
/// folder before it, and "Untitled" for a new document until its first line
/// names it.
fn the_document_is_named_quietly_on_the_page() {
    let shell = TestShell::new(
        &[
            ("Alpha.md", "# Alpha\n"),
            ("Novel/Chapter one.md", "# Chapter one\n"),
        ],
        "Alpha.md",
    );
    assert_eq!(shell.editor.document_name_text(), "Alpha");

    shell
        .editor
        .open_rel(Path::new("Novel/Chapter one.md"))
        .expect("open the nested document");
    settle();
    assert_eq!(
        shell.editor.document_name_text(),
        "Novel / Chapter one",
        "the folder is quiet, the name is the name"
    );

    shell.press("Ctrl+N", gdk::Key::n, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(shell.editor.document_name_text(), "Untitled");
    assert!(shell.editor.start_hint_visible());
}

/// The bottom line is one line, and it steps back while the writer types:
/// the class is on it during the keys and gone once they pause.
fn the_bottom_line_dims_while_typing_and_comes_back() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    assert!(!shell.editor.chrome_dimmed(), "calm before the first key");
    shell.type_text("more words");
    assert!(
        shell.editor.chrome_dimmed(),
        "the bottom line dims while typing"
    );
    let line = shell.editor.bottom_line_text();
    assert!(line.contains("words"), "{line:?}");
    assert!(!line.contains('\n'), "the bottom line stays one line");
    // The test shell has no battery (like a desktop or a VM): say nothing.
    assert!(
        !line.to_lowercase().contains("battery"),
        "no battery word without a battery: {line:?}"
    );
    pump(|| !shell.editor.chrome_dimmed());
    assert!(!shell.editor.chrome_dimmed(), "it comes back after a pause");
}

/// The editor can select a phrase (the screenshot state and the selection
/// colour rely on it).
fn the_editor_can_select_a_phrase() {
    let shell = TestShell::new(
        &[("Alpha.md", "# Alpha\n\nThe kettle clicks off at six.\n")],
        "Alpha.md",
    );
    let buffer = shell.editor.buffer();
    shell.editor.select_range(9, 29);
    let (start, end) = buffer
        .selection_bounds()
        .expect("a selected range is on the buffer");
    assert_eq!((start.offset(), end.offset()), (9, 38));
    assert_eq!(
        buffer.text(&start, &end, false).as_str(),
        "The kettle clicks off at six.",
        "the selection covers the phrase, not the Markdown around it"
    );
}

/// Every Markdown marker is dimmed, list markers included; a quote is one
/// indented, italic block; citations show the quiet marker, never the URL.
fn markdown_markers_lists_quotes_and_citations_are_styled() {
    let text = "# Title\n\nThe **bold** and _soft_ words.\n\n- an item\n\n> A small room.\n\nSee [^1](nostos:cite/notes-1) and nostos:cite/bare-2, too.\n";
    let shell = TestShell::new(&[("Style.md", text)], "Style.md");
    let buffer = shell.editor.buffer();
    let has = |offset: usize, name: &str| {
        buffer
            .iter_at_offset(offset as i32)
            .tags()
            .iter()
            .any(|tag| tag.name().as_deref() == Some(name))
    };
    let at = |needle: &str| text.find(needle).expect("fixture text");

    // The caret is on the last line: every other line hides its syntax and
    // keeps its style; list markers stay visible.
    assert!(has(at("#"), "carrel-cite-hidden"), "the heading marker");
    assert!(has(at("# ") + 1, "carrel-cite-hidden"), "and its space");
    assert!(has(at("Title"), "carrel-heading-1"), "the heading");
    assert!(has(at("**"), "carrel-cite-hidden"), "the bold markers");
    assert!(has(at("bold"), "carrel-bold"));
    assert!(has(at("_soft_"), "carrel-cite-hidden"), "the italic marker");
    assert!(has(at("soft"), "carrel-italic"));
    assert!(has(at("- an"), "carrel-dim"), "the list marker");
    assert!(
        !has(at("- an"), "carrel-cite-hidden"),
        "a list marker never hides"
    );
    assert!(has(at("> A"), "carrel-cite-hidden"), "the quote marker");
    assert!(has(at("A small"), "carrel-quote"), "the quote block");

    // On the caret's line the syntax shows, dimmed; the line it left hides
    // its syntax again.
    buffer.place_cursor(&buffer.iter_at_offset(at("bold") as i32));
    settle();
    assert!(
        has(at("**"), "carrel-dim"),
        "the caret line shows its markers"
    );
    assert!(!has(at("**"), "carrel-cite-hidden"));
    assert!(has(at("#"), "carrel-cite-hidden"));
    buffer.place_cursor(&buffer.iter_at_offset(at("Title") as i32));
    settle();
    assert!(
        has(at("#"), "carrel-dim"),
        "the heading marker on its own line"
    );
    assert!(
        has(at("**"), "carrel-cite-hidden"),
        "the line left hides again"
    );
    buffer.place_cursor(&buffer.end_iter());
    settle();

    // A footnote link: the label is the marker, the syntax is hidden.
    assert!(has(at("[^1]") + 2, "carrel-cite"));
    assert!(has(at("[^1]"), "carrel-cite-hidden"));
    assert!(
        has(at("](nostos:cite/notes-1)"), "carrel-cite-hidden"),
        "the target never shows as a URL"
    );

    // A bare target: the scheme is hidden and the id is the marker, while
    // the buffer and the file still hold every character.
    let bare = at("nostos:cite/bare-2");
    assert!(has(bare, "carrel-cite-hidden"));
    assert!(has(bare + "nostos:cite/".len(), "carrel-cite"));
    assert_eq!(contents(&buffer), text, "the stored Markdown is untouched");
}

fn spellcheck_marks_misspelled_words_while_it_is_on() {
    let text = "# Brwon\n\nteh quick `qwzx` fox isn’t here: https://qwzx.example\n\n```\nqwzx\n```\n\nThe end.\n";
    let shell = TestShell::new(&[("Spell.md", text)], "Spell.md");
    let editor = &shell.editor;
    let buffer = editor.buffer();
    let set = |on: bool, language: &str| {
        {
            let mut settings = shell.settings.borrow_mut();
            settings.spellcheck = on;
            settings.language = language.to_owned();
        }
        editor.reapply_style();
    };
    let marked = |expected: &[&str]| {
        pump(|| editor.misspelled_words() == expected);
        assert_eq!(editor.misspelled_words(), expected);
    };

    wait_for(Duration::from_millis(400));
    assert!(editor.misspelled_words().is_empty(), "off by default");

    set(true, "English");
    marked(&["Brwon", "teh"]);
    assert_eq!(editor.spelling_language(), Some("en_US"));

    // The word being typed waits; a space or leaving it marks it.
    buffer.place_cursor(&buffer.end_iter());
    type_text(&buffer, "qwick");
    wait_for(Duration::from_millis(100));
    marked(&["Brwon", "teh"]);
    type_text(&buffer, " brwon");
    marked(&["Brwon", "teh", "qwick"]);
    buffer.place_cursor(&buffer.start_iter());
    marked(&["Brwon", "teh", "qwick", "brwon"]);

    // Opening a fence turns what follows into code; removing it, into prose.
    let after_title = buffer.iter_at_line(1).expect("line").offset();
    buffer.insert(&mut buffer.iter_at_offset(after_title), "~~~\n");
    marked(&["Brwon"]);
    buffer.delete(
        &mut buffer.iter_at_offset(after_title),
        &mut buffer.iter_at_offset(after_title + 4),
    );
    marked(&["Brwon", "teh", "qwick", "brwon"]);

    set(false, "English");
    assert!(
        editor.misspelled_words().is_empty(),
        "Off removes the marks"
    );
    type_text(&buffer, "qwzx ");
    wait_for(Duration::from_millis(400));
    assert!(editor.misspelled_words().is_empty());

    // Every offered language has a dictionary here, as in the image.
    for language in crate::locale::LANGUAGES {
        set(true, language);
        let code = crate::spell::dictionary_code(language);
        pump(|| editor.spelling_language() == code);
        assert_eq!(editor.spelling_language(), code, "{language}");
    }
    set(true, "Deutsch");
    buffer.set_text("Die Straße ist schön, qwzx.\n");
    marked(&["qwzx"]);

    // A language without a dictionary is quietly no spellcheck.
    set(true, "Klingon");
    wait_for(Duration::from_millis(400));
    assert_eq!(editor.spelling_language(), None);
    assert!(editor.misspelled_words().is_empty());
}

fn incremental_restyle_matches_full_restyle_across_edits_and_cites() {
    let initial = "# Title\n\nPlain paragraph here.\n> Quote line\nFirst [^1](nostos:cite/c1) ref.\nSecond nostos:cite/c2 ref.\n";
    let shell = TestShell::new(&[("Inc.md", initial)], "Inc.md");
    let buffer = shell.editor.buffer();

    let snapshot_tags = || -> Vec<Vec<String>> {
        let len = buffer.char_count();
        (0..len)
            .map(|offset| {
                let mut names: Vec<String> = buffer
                    .iter_at_offset(offset)
                    .tags()
                    .into_iter()
                    .filter_map(|tag| tag.name().map(|s| s.to_string()))
                    .collect();
                names.sort();
                names
            })
            .collect()
    };

    let has = |offset: usize, name: &str| {
        buffer
            .iter_at_offset(offset as i32)
            .tags()
            .iter()
            .any(|tag| tag.name().as_deref() == Some(name))
    };

    // Split line 2 and type **loud** across multiple edits before settling.
    let split_at = contents(&buffer).find("here.").unwrap() as i32;
    buffer.place_cursor(&buffer.iter_at_offset(split_at));
    buffer.insert_at_cursor("\n**loud** ");
    settle();

    let text = contents(&buffer);
    let loud_at = text.find("loud").unwrap();
    assert!(has(loud_at, "carrel-bold"));
    assert!(has(loud_at - 2, "carrel-dim"));
    // Bottom line word count matches full-text count_words.
    let expected_words = crate::store::stats::count_words(&text);
    assert!(
        shell
            .editor
            .bottom_line_text()
            .contains(&format!("{expected_words} words")),
        "status line should reflect {expected_words} words, got {:?}",
        shell.editor.bottom_line_text()
    );

    // Move cursor inside first citation (shifted down by 1 line!) -> opens it.
    let cite1_pos = text.find("nostos:cite/c1").unwrap();
    shell.editor.select_range(cite1_pos as i32, 0);
    settle();
    assert!(has(cite1_pos, "carrel-dim"));
    assert!(!has(cite1_pos, "carrel-cite-hidden"));

    // Move cursor to second citation -> closes first, opens second.
    let cite2_pos = text.find("nostos:cite/c2").unwrap();
    shell.editor.select_range(cite2_pos as i32, 0);
    settle();
    assert!(has(cite1_pos, "carrel-cite-hidden"));
    assert!(has(cite2_pos, "carrel-dim"));
    assert!(!has(cite2_pos, "carrel-cite-hidden"));

    // Delete across the split newline to merge lines back together.
    let del_start = text.find("\n**loud** ").unwrap() as i32;
    let mut from = buffer.iter_at_offset(del_start);
    let mut to = buffer.iter_at_offset(del_start + 1);
    buffer.delete(&mut from, &mut to);
    settle();

    // Incremental restyle tags must match a forced full restyle tag-for-tag.
    let incremental_tags = snapshot_tags();
    shell.editor.reapply_style();
    settle();
    let full_tags = snapshot_tags();
    assert_eq!(incremental_tags, full_tags);
}

fn pasting_cr_crlf_and_paragraph_separator_never_panics_and_styles_accurately() {
    let initial = "# Head\n\nPlain line.\nAfter **still bold**.\n";
    let shell = TestShell::new(&[("LineBreaks.md", initial)], "LineBreaks.md");
    let buffer = shell.editor.buffer();

    let snapshot_tags = || -> Vec<Vec<String>> {
        let len = buffer.char_count();
        (0..len)
            .map(|offset| {
                let mut names: Vec<String> = buffer
                    .iter_at_offset(offset)
                    .tags()
                    .into_iter()
                    .filter_map(|tag| tag.name().map(|s| s.to_string()))
                    .collect();
                names.sort();
                names
            })
            .collect()
    };

    let char_at = |text: &str, needle: &str| -> usize {
        let byte_idx = text.find(needle).expect("needle in buffer text");
        text[..byte_idx].chars().count()
    };
    let has = |offset: usize, name: &str| {
        buffer
            .iter_at_offset(offset as i32)
            .tags()
            .iter()
            .any(|tag| tag.name().as_deref() == Some(name))
    };

    // Paste text containing lone \r, \r\n, and \u{2029} onto the plain line.
    let insert_at = char_at(initial, "line.") as i32;
    buffer.place_cursor(&buffer.iter_at_offset(insert_at));
    buffer.insert_at_cursor("one\r**two**\r\n_three_\u{2029}four ");
    settle();

    let text = contents(&buffer);
    assert!(has(char_at(&text, "two"), "carrel-bold"));
    // The caret ended on the "four" line, so these lines hide their syntax.
    assert!(has(char_at(&text, "**two**"), "carrel-cite-hidden"));
    assert!(has(char_at(&text, "three"), "carrel-italic"));
    assert!(has(char_at(&text, "_three_"), "carrel-cite-hidden"));
    assert!(has(char_at(&text, "still bold"), "carrel-bold"));

    let expected_words = crate::store::stats::count_words(&text);
    assert!(
        shell
            .editor
            .bottom_line_text()
            .contains(&format!("{expected_words} words")),
        "expected {expected_words} words in {:?}",
        shell.editor.bottom_line_text()
    );

    let incremental_tags = snapshot_tags();
    shell.editor.reapply_style();
    settle();
    let full_tags = snapshot_tags();
    assert_eq!(incremental_tags, full_tags);

    // Also verify inserting \n immediately after a lone \r (merging into \r\n)
    // stays consistent between incremental and full restyle.
    let after_cr = char_at(&text, "**two**") as i32;
    buffer.place_cursor(&buffer.iter_at_offset(after_cr));
    buffer.insert_at_cursor("\n");
    settle();
    let incremental_tags = snapshot_tags();
    shell.editor.reapply_style();
    settle();
    let full_tags = snapshot_tags();
    assert_eq!(incremental_tags, full_tags);
}

fn intra_buffer_rich_paste_strips_stale_tags() {
    let initial = "**bold**\nplain\n";
    let shell = TestShell::new(&[("RichPaste.md", initial)], "RichPaste.md");
    let buffer = shell.editor.buffer();
    let clipboard = gdk::Display::default().expect("display").clipboard();

    let has = |offset: i32, name: &str| {
        buffer
            .iter_at_offset(offset)
            .tags()
            .iter()
            .any(|tag| tag.name().as_deref() == Some(name))
    };

    // Select "bold" without its "**" delimiters and copy intra-buffer rich text.
    assert!(has(2, "carrel-bold"));
    shell.editor.select_range(2, 4);
    buffer.copy_clipboard(&clipboard);

    // Paste onto the plain line: the stale carrel-bold tag must be stripped.
    let plain_end = "**bold**\nplain".chars().count() as i32;
    buffer.place_cursor(&buffer.iter_at_offset(plain_end));
    buffer.paste_clipboard(&clipboard, None, true);
    pump(|| contents(&buffer).contains("plainbold"));
    settle();

    let text = contents(&buffer);
    assert_eq!(text, "**bold**\nplainbold\n");
    let pasted_start = text.find("plainbold").expect("pasted line") + "plain".len();
    for offset in pasted_start..pasted_start + 4 {
        assert!(
            !has(offset as i32, "carrel-bold"),
            "pasted text at offset {offset} must not retain stale carrel-bold tag"
        );
    }

    // Even a single copied bold character pasted onto a plain line must be stripped.
    shell.editor.select_range(2, 1);
    buffer.copy_clipboard(&clipboard);
    let end_of_line = contents(&buffer).find("\n").expect("first newline");
    let second_line_end = end_of_line + 1 + "plainbold".len();
    buffer.place_cursor(&buffer.iter_at_offset(second_line_end as i32));
    buffer.paste_clipboard(&clipboard, None, true);
    pump(|| contents(&buffer).contains("plainboldb"));
    settle();

    let pasted_char_offset = contents(&buffer).find("plainboldb").unwrap() + "plainbold".len();
    assert!(
        !has(pasted_char_offset as i32, "carrel-bold"),
        "single-char paste must not retain stale carrel-bold tag"
    );
}

/// Typewriter scrolling: once the caret is past the middle, its line holds
/// half the page while the text travels underneath, and typing one more line
/// moves the page, not the line.
fn the_caret_line_holds_its_height() {
    // The application turns animations off; the scroll must land at once.
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(false);
    }
    let mut text = String::from("# Long\n\n");
    for index in 1..=60 {
        text.push_str(&format!(
            "Paragraph {index}. The kettle clicks off at six and the house is still asleep while the first sentence arrives.\n\n"
        ));
    }
    let shell = TestShell::new(&[("Long.md", &text)], "Long.md");
    let middle = text.find("Paragraph 30.").expect("paragraph thirty") as i32;
    shell.editor.select_range(middle, 0);
    settle();

    let view = shell.editor.view();
    let buffer = shell.editor.buffer();
    // The viewport origin is the adjustment value minus the top margin, so
    // the line's height on the page includes that margin.
    let caret_y = |view: &sourceview::View, buffer: &sourceview::Buffer| {
        let iter = buffer.iter_at_mark(&buffer.get_insert());
        let adjustment = view.vadjustment().expect("the scroller");
        f64::from(view.iter_location(&iter).y()) + f64::from(view.top_margin()) - adjustment.value()
    };
    let adjustment = view.vadjustment().expect("the scroller");
    assert!(adjustment.value() > 0.0, "the page follows a long document");
    let height = f64::from(view.height());
    let before = caret_y(&view, &buffer);
    assert!(
        (before - height / 2.0).abs() <= 40.0,
        "the caret line rests at half the page (at {before}, page {height})"
    );

    shell.type_text("\nmore");
    settle();
    let after = caret_y(&view, &buffer);
    assert!(
        (after - before).abs() <= 2.0,
        "the line stays put while the text moves ({before} -> {after})"
    );
}

// --- end UI round 5 (Editor, issue #32) ---

/// Issue #118: Settings > Device > Storage shows free and total space in
/// plain words, flags low space with one quiet line, and Enter opens Trash.
fn settings_storage_row_shows_space_and_opens_trash() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.daemon.set_update("none");
    shell.settings_page.open_row(SettingRow::Storage);
    settle();
    assert_eq!(shell.visible(), "settings");
    assert!(shell.has_label("Storage"));
    assert!(
        shell.has_label("12.4 GB free of 64 GB"),
        "the Storage row shows free and total space"
    );
    assert!(shell.has_label("Space for drafts, history and trash. Enter opens Trash."));
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), "Free space in Trash."),
        0,
        "normal space shows no low-space line"
    );
    assert!(
        shell.settings_page.storage_timer_active(),
        "the Settings timer runs only while mapped"
    );

    // Rendering keys must use the cached reading, not probe on every key.
    let before_refresh = shell.storage_probes.get();
    for _ in 0..5 {
        shell.settings_page.refresh();
    }
    assert_eq!(
        shell.storage_probes.get(),
        before_refresh,
        "refresh renders from the cached StorageInfo"
    );
    shell.settings_page.probe_storage();
    assert_eq!(shell.storage_probes.get(), before_refresh + 1);

    shell.storage.set(StorageInfo {
        free: 471_859_200,     // 450 MB
        total: 34_359_738_368, // 32 GB
    });
    shell.settings_page.probe_storage();
    settle();
    assert!(shell.has_label("450 MB free of 32 GB"));
    let low = "450 MB free. Free space in Trash.";
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), low),
        1,
        "one quiet low-space line on Settings"
    );
    assert!(
        !has_dialog_button("Cancel"),
        "no modal pop-up for low space"
    );
    assert!(!has_dialog_button("Empty trash"));

    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert_eq!(shell.visible(), "trash", "Enter on Storage opens Trash");
    assert!(shell.has_label("Trash"));

    // Trash returns to the editor on Esc; opening Settings again after space
    // is freed shows the normal value and no low-space line.
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert_eq!(shell.visible(), "editor");
    assert!(
        !shell.settings_page.storage_timer_active(),
        "unmapping Settings cancels its timer source"
    );
    shell.storage.set(StorageInfo {
        free: 13_314_398_208,
        total: 68_719_476_736,
    });
    shell.settings_page.open_row(SettingRow::Storage);
    settle();
    assert!(shell.has_label("12.4 GB free of 64 GB"));
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), "Free space in Trash."),
        0
    );
    assert!(shell.settings_page.storage_timer_active());
}

/// Issue #118: the editor shows the same single quiet line, never steals
/// focus or interrupts typing, explains an ENOSPC save failure, and the line
/// disappears once space returns.
fn the_low_space_line_is_quiet_and_leaves_when_space_returns() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.storage.set(StorageInfo {
        free: 471_859_200,
        total: 34_359_738_368,
    });
    shell.editor.refresh_storage();
    settle();
    let low = "450 MB free. Free space in Trash.";
    assert_eq!(shell.editor.storage_note_text().as_deref(), Some(low));
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), low),
        1,
        "one quiet line on the editor"
    );
    assert!(!low.contains('!'));
    assert!(
        !has_dialog_button("Cancel"),
        "no modal pop-up for low space"
    );

    // Typing continues untouched while the line is visible.
    shell.type_text("A");
    assert!(contents(&shell.editor.buffer()).ends_with('A'));
    assert_eq!(shell.editor.storage_note_text().as_deref(), Some(low));

    // Space freed: the quiet line disappears.
    shell.storage.set(StorageInfo {
        free: 13_314_398_208,
        total: 68_719_476_736,
    });
    shell.editor.refresh_storage();
    settle();
    assert_eq!(shell.editor.storage_note_text(), None);
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), "Free space in Trash."),
        0
    );

    // A full disk during autosave keeps the old file intact, leaves no temp
    // file, and shows why the text is not saved yet.
    let file = shell.root.join("Alpha.md");
    let before = std::fs::read_to_string(&file).unwrap();
    let fault = crate::store::fsutil::enospc(&file);
    shell.type_text("B");
    shell.editor.flush();
    settle();
    let full = "Storage is full. Your text is kept; free space in Trash.";
    assert_eq!(shell.editor.storage_note_text().as_deref(), Some(full));
    assert!(contents(&shell.editor.buffer()).ends_with("AB"));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), before);
    assert!(!shell.root.join(".Alpha.md.tmp").exists());
    assert!(!shell.root.join("Alpha.md.tmp").exists());
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), full),
        1,
        "one quiet line explains the full disk"
    );
    assert!(
        !has_dialog_button("Cancel"),
        "no modal pop-up for a full disk"
    );

    // Space returns: the next save succeeds and the line disappears.
    drop(fault);
    shell.editor.flush();
    settle();
    assert_eq!(shell.editor.storage_note_text(), None);
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "# Alpha\nAB");
}

/// Issue #118 blocker: with the journal full (ENOSPC), switching documents,
/// creating a new file, an affected file operation and window close all refuse
/// to drop unsaved text; they succeed once space returns.
fn full_disk_keeps_unsaved_text_and_refuses_to_drop_it() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(
        &[("Alpha.md", "# Alpha\n"), ("Other.md", "Other\n")],
        "Alpha.md",
    );
    let journals = shell.root.join(".carrel").join("journal");
    let fault = crate::store::fsutil::enospc(&journals);
    shell.type_text("A");
    let unsaved = "# Alpha\nA";
    assert_eq!(contents(&shell.editor.buffer()), unsaved);

    // Switching documents fails, keeps Alpha open, and says why.
    let error = shell
        .editor
        .open_rel(Path::new("Other.md"))
        .expect_err("switch must refuse to drop unsaved text");
    assert!(error.contains("Cannot save the open file"), "{error}");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Alpha.md"))
    );
    assert_eq!(contents(&shell.editor.buffer()), unsaved);
    assert_eq!(
        shell.editor.storage_note_text().as_deref(),
        Some("Storage is full. Your text is kept; free space in Trash.")
    );
    assert!(shell.editor.bottom_line_text().contains("not saved"));
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Alpha.md")).unwrap(),
        "# Alpha\n"
    );

    // Creating a new file fails before creating an orphan empty file.
    let error = shell
        .editor
        .create_new_file_in(Path::new(""))
        .expect_err("create must refuse to drop unsaved text");
    assert!(error.contains("Cannot save the open file"), "{error}");
    assert!(!shell.root.join("Untitled.md").exists());
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Alpha.md"))
    );
    assert_eq!(contents(&shell.editor.buffer()), unsaved);

    // Affected close fails; an unrelated path still returns None so other
    // files can be deleted or Trash emptied to free space.
    let error = shell
        .editor
        .close_if_affected(Path::new("Alpha.md"))
        .expect_err("affected operation must refuse");
    assert!(error.contains("Cannot save the open file"), "{error}");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Alpha.md"))
    );
    assert_eq!(contents(&shell.editor.buffer()), unsaved);
    assert_eq!(
        shell
            .editor
            .close_if_affected(Path::new("Other.md"))
            .unwrap(),
        None
    );

    // Closing the window stops instead of dropping the text.
    assert_eq!(
        crate::app::handle_close_request(&shell.editor),
        glib::Propagation::Stop
    );
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Alpha.md"))
    );
    assert_eq!(contents(&shell.editor.buffer()), unsaved);
    let note = shell.editor.note_text().unwrap_or_default();
    assert!(
        !note.is_empty() && note.contains("No space left"),
        "the close refusal flashed the error: {note:?}"
    );

    // Files screen's delete of the open affected document is refused too.
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.press("Delete", gdk::Key::Delete, none);
    wait_for_dialog_button("Delete");
    shell.press("Right", gdk::Key::Right, none);
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert!(
        shell.root.join("Alpha.md").is_file(),
        "the affected delete must not happen"
    );
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert_eq!(shell.visible(), "editor");
    assert_eq!(contents(&shell.editor.buffer()), unsaved);
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Alpha.md"))
    );

    // Space returns: switching saves Alpha and opens Other.
    drop(fault);
    shell
        .editor
        .open_rel(Path::new("Other.md"))
        .expect("switch succeeds after space returns");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Other.md"))
    );
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Alpha.md")).unwrap(),
        unsaved
    );
    assert_eq!(shell.editor.storage_note_text(), None);

    // Creating a new file succeeds and closing the window proceeds.
    shell
        .editor
        .create_new_file_in(Path::new(""))
        .expect("create succeeds after space returns");
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Untitled.md"))
    );
    assert_eq!(
        crate::app::handle_close_request(&shell.editor),
        glib::Propagation::Proceed
    );
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Untitled.md")).unwrap(),
        ""
    );
    // An affected close succeeds once the document is clean and space returns.
    shell
        .editor
        .open_rel(Path::new("Alpha.md"))
        .expect("reopen Alpha");
    assert_eq!(
        shell
            .editor
            .close_if_affected(Path::new("Alpha.md"))
            .unwrap(),
        Some(PathBuf::from("Alpha.md"))
    );
}

/// Issue #118 round 2: a failed auto-rename restores the untitled path and
/// the untitled flag so the next naming attempt stays consistent.
fn a_full_disk_auto_rename_restores_the_untitled_path() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.press("Ctrl+N", gdk::Key::n, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.type_text("Title");
    let fault = crate::store::fsutil::enospc(&shell.root.join("Untitled.md"));
    // The 1 s timer names the file after 1.5 s; the move save fails, the next
    // timer tick restores the path and the untitled flag.
    wait_for(Duration::from_millis(4000));
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Untitled.md"))
    );
    assert!(shell.editor.is_untitled());
    assert!(!shell.root.join("Title.md").exists());
    assert_eq!(contents(&shell.editor.buffer()), "Title");
    assert!(shell.root.join("Untitled.md").is_file());

    drop(fault);
    shell.editor.maybe_name_untitled(true);
    settle();
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Title.md"))
    );
    assert!(!shell.editor.is_untitled());
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Title.md")).unwrap(),
        "Title"
    );
}

/// Issue #118 round 2: when rename and the reopen recovery both fail, the
/// error names both failures and the bottom line says the file is not saved.
fn renaming_to_a_broken_path_reports_both_errors_and_sets_not_saved() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    let shell = TestShell::new(&[("Alpha.md", "text")], "Alpha.md");
    let alpha = shell.root.join("Alpha.md");
    let root_permissions = std::fs::metadata(&shell.root).unwrap().permissions();
    std::fs::set_permissions(&alpha, std::fs::Permissions::from_mode(0o000)).unwrap();
    std::fs::set_permissions(&shell.root, std::fs::Permissions::from_mode(0o500)).unwrap();
    let result = shell.editor.rename_current("Beta");
    std::fs::set_permissions(&shell.root, root_permissions).unwrap();
    std::fs::set_permissions(&alpha, std::fs::Permissions::from_mode(0o644)).unwrap();
    let error = result.expect_err("rename must fail when the directory is read-only");
    assert!(error.contains("Cannot rename"), "{error}");
    assert!(error.contains("Cannot reopen"), "{error}");
    assert!(!shell.editor.has_document());
    assert!(
        shell.editor.bottom_line_text().contains("not saved"),
        "bottom line: {:?}",
        shell.editor.bottom_line_text()
    );
}

/// Issue #118 round 2: a failed "Keep theirs" reopens the document that was
/// closed for the operation instead of falling back to a different file.
fn keep_theirs_failure_reopens_the_closed_document() {
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    use std::os::unix::fs::PermissionsExt;
    const COPY: &str = "Notes (conflict 2026-11-13 0912 from Studio).md";
    const COPY_TEXT: &str = "# Notes, from the studio\n";
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(&[("Notes.md", "# Notes\n"), (COPY, COPY_TEXT)], "Notes.md");
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    shell.type_search("conflict");
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    wait_for_dialog_button("Keep theirs");
    shell.press("Left", gdk::Key::Left, none);
    let root_permissions = std::fs::metadata(&shell.root).unwrap().permissions();
    std::fs::set_permissions(&shell.root, std::fs::Permissions::from_mode(0o500)).unwrap();
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    std::fs::set_permissions(&shell.root, root_permissions).unwrap();
    assert!(shell.root.join("Notes.md").is_file());
    assert!(shell.root.join(COPY).is_file());
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Notes.md")),
        "the closed original document is reopened"
    );
    assert_eq!(contents(&shell.editor.buffer()), "# Notes\n");
}

fn visible_entry(widget: &gtk::Widget) -> Option<gtk::Entry> {
    if !widget.is_visible() {
        return None;
    }
    if let Some(entry) = widget.downcast_ref::<gtk::Entry>() {
        return Some(entry.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(found) = visible_entry(&widget) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

// ---------------------------------------------------------------------------
// Keystroke baseline.
//
// Each writer task runs against the real pages and the same window dispatcher
// the application installs (`keys::Keys`). The count is the number of key
// presses the writer makes: a chord is one press, every typed character is
// one. A confirmation card counts the two keys it takes to confirm it
// (`Right`, `Enter`); both reach the card's real buttons through the same
// dispatcher.
//
// The table is printed and written to `docs/ux-baseline.md`. The counts are
// asserted, so a later UI round that needs more keys fails here and must
// change the baseline deliberately.
// ---------------------------------------------------------------------------

const BASELINE: [(&str, usize); 18] = [
    // The Recent group sits above the folder tree, so the last row is still
    // the last document: Ctrl+O End Enter opens it in three keys.
    ("Open an existing file by name", 3),
    ("Create a new file", 12),
    ("Insert a quote with @", 7),
    ("Start a sync", 1),
    // --- History and Export (issue #30) ---
    ("Export the current file to USB as .docx", 5),
    ("Export again in the last format", 2),
    ("Compare and restore a version", 5),
    // --- end History and Export ---
    ("Change the theme", 2),
    ("Open a file with the command palette", 7),
    ("Toggle focus mode with the command palette", 7),
    ("Set the theme to Sepia with the command palette", 7),
    ("Show the keyboard shortcuts", 1),
    // --- UI round 6 (Files, issue #27) ---
    ("Find and open a file by typing", 7),
    ("Move a file into a folder", 5),
    // --- Settings in groups and first run (issue #28) ---
    ("First run to editor with defaults", 2),
    ("Change font size in Settings", 6),
    // Sync and Wi-Fi from the editor (issue #29).
    ("Pair with Nostos from the editor", 2),
    ("Sync when Wi-Fi is not set up yet", 2),
];

/// What each task cost in round 1 (`docs/ux-baseline.md` at commit f810120),
/// for the tasks that existed then. A later round may not need more keys, and
/// round 10 asserts that against these numbers. `None` means the task was
/// added after round 1 and has no "before".
const ROUND_ONE: [Option<usize>; 18] = [
    Some(4),  // Open an existing file by name
    Some(12), // Create a new file
    Some(7),  // Insert a quote with @
    Some(1),  // Start a sync
    Some(6),  // Export the current file to USB as .docx
    None,     // Export again in the last format
    Some(5),  // Restore an earlier version (now "Compare and restore")
    Some(2),  // Change the theme
    None,     // Open a file with the command palette
    None,     // Toggle focus mode with the command palette
    None,     // Set the theme to Sepia with the command palette
    None,     // Show the keyboard shortcuts
    None,     // Find and open a file by typing
    None,     // Move a file into a folder
    None,     // First run to editor with defaults
    None,     // Change font size in Settings
    None,     // Pair with Nostos from the editor
    None,     // Sync when Wi-Fi is not set up yet
];

fn key_for(character: char) -> (String, gdk::Key) {
    let name = character.to_string();
    match character {
        '\n' => ("Enter".to_owned(), gdk::Key::Return),
        ' ' => ("Space".to_owned(), gdk::Key::space),
        '@' => ("@".to_owned(), gdk::Key::at),
        other => (
            other.to_string(),
            gdk::Key::from_name(&name)
                .or_else(|| gdk::Key::from_name(name.to_ascii_lowercase()))
                .unwrap_or(gdk::Key::a),
        ),
    }
}

struct TestShell {
    root: PathBuf,
    dim: gtk::Box,
    stack: gtk::Stack,
    window: gtk::Window,
    editor: Rc<EditorPage>,
    files: Rc<FilesPage>,
    trash: Rc<TrashPage>,
    quotes: Rc<QuotePalette>,
    palette: Rc<CommandPalette>,
    key_sheet: Rc<KeySheet>,
    rename_sheet: Rc<RenameSheet>,
    sync: Rc<SyncPage>,
    wifi: Rc<WifiPage>,
    export: Rc<ExportPage>,
    settings_page: Rc<SettingsPage>,
    keys: Rc<Keys>,
    nav: Rc<Navigator>,
    first_run: Rc<FirstRunPage>,
    settings: Rc<RefCell<Settings>>,
    storage: Rc<Cell<StorageInfo>>,
    storage_probes: Rc<Cell<usize>>,
    daemon: Arc<FakeDaemon>,
    session_restarts: Rc<std::cell::Cell<usize>>,
    fake_backlight: FakeBacklight,
    battery: Rc<SharedBattery>,
    sequence: RefCell<Vec<String>>,
    // Dropped last: the writing folder outlives the pages that use it.
    _temp: tempfile::TempDir,
}

/// Click `widget` the way GTK reports it: the press and release reach its own
/// gesture.
fn click(widget: &impl IsA<gtk::Widget>) {
    let controllers = widget.observe_controllers();
    let gesture = (0..controllers.n_items())
        .filter_map(|index| controllers.item(index))
        .find_map(|controller| controller.downcast::<gtk::GestureClick>().ok())
        .expect("a widget that can be clicked");
    gesture.emit_by_name::<()>("pressed", &[&1i32, &1f64, &1f64]);
    gesture.emit_by_name::<()>("released", &[&1i32, &1f64, &1f64]);
    settle();
}

/// The first visible widget under `root` with a CSS class.
fn find_class(root: &gtk::Widget, class: &str) -> Option<gtk::Widget> {
    if !root.is_visible() {
        return None;
    }
    if root.has_css_class(class) {
        return Some(root.clone());
    }
    let mut child = root.first_child();
    while let Some(widget) = child {
        if let Some(found) = find_class(&widget, class) {
            return Some(found);
        }
        child = widget.next_sibling();
    }
    None
}

impl TestShell {
    /// A window with every screen, wired like `app::run`, on a fresh writing
    /// folder. `open` is the document the editor starts on. No backlight, as
    /// on QEMU and desktops.
    fn new(files: &[(&str, &str)], open: &str) -> Self {
        Self::with_backlight(files, open, FakeBacklight::absent())
    }

    fn with_backlight(files: &[(&str, &str)], open: &str, backlight: FakeBacklight) -> Self {
        Self::with_backlight_and_settings(
            files,
            open,
            backlight,
            Settings {
                first_run_complete: true,
                ..Settings::default()
            },
        )
    }

    fn with_backlight_and_settings(
        files: &[(&str, &str)],
        open: &str,
        backlight: FakeBacklight,
        mut initial_settings: Settings,
    ) -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path().to_path_buf();
        for (relative, text) in files {
            let path = root.join(relative);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).expect("folder");
            }
            std::fs::write(path, text).expect("fixture file");
        }
        let store = Store::open(&root).expect("store");
        let backlight_trait: Rc<dyn Backlight> = Rc::new(backlight.clone());
        apply_startup_brightness(&mut initial_settings, backlight_trait.as_ref());
        let settings = Rc::new(RefCell::new(initial_settings));
        let provider = gtk::CssProvider::new();
        if let Some(display) = gdk::Display::default() {
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
            );
        }
        crate::theme::apply(&provider, &settings.borrow());

        let window = gtk::Window::builder()
            .title("Carrel test")
            .default_width(1280)
            .default_height(800)
            .decorated(false)
            .build();
        let stack = gtk::Stack::new();
        let daemon = Arc::new(FakeDaemon::new());
        let client = Client::new(daemon.clone());
        let shared_battery = Rc::new(SharedBattery::new());
        let battery: Rc<dyn crate::battery::Battery> =
            Rc::clone(&shared_battery) as Rc<dyn crate::battery::Battery>;
        let storage = Rc::new(Cell::new(StorageInfo {
            free: 13_314_398_208,
            total: 68_719_476_736,
        }));
        let storage_probes = Rc::new(Cell::new(0));
        let storage_probe = {
            let storage = Rc::clone(&storage);
            let storage_probes = Rc::clone(&storage_probes);
            StorageProbe::dynamic(move |_| {
                storage_probes.set(storage_probes.get() + 1);
                Ok(storage.get())
            })
        };

        let editor = EditorPage::new_with_storage(
            store.clone(),
            Rc::clone(&settings),
            stack.clone(),
            provider.clone(),
            battery,
            Rc::clone(&backlight_trait),
            storage_probe.clone(),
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
        let handoff = WifiHandoff::new();
        let sync = SyncPage::new(
            client.clone(),
            Rc::clone(&nav),
            handoff.clone(),
            root.clone(),
        );
        let wifi = WifiPage::new(client.clone(), Rc::clone(&nav), handoff);
        let restyle: Rc<dyn Fn()> = {
            let settings = Rc::clone(&settings);
            let provider = provider.clone();
            let editor = Rc::clone(&editor);
            Rc::new(move || {
                {
                    let settings = settings.borrow();
                    theme::apply(&provider, &settings);
                    if let Some(gtk_settings) = gtk::Settings::default() {
                        gtk_settings
                            .set_gtk_application_prefer_dark_theme(theme::prefers_dark(&settings));
                    }
                }
                editor.reapply_style();
            })
        };
        let session_restarts = Rc::new(std::cell::Cell::new(0usize));
        let restart_session: Rc<dyn Fn()> = {
            let editor = Rc::clone(&editor);
            let session_restarts = Rc::clone(&session_restarts);
            Rc::new(move || {
                editor.maybe_name_untitled(true);
                editor.flush();
                session_restarts.set(session_restarts.get() + 1);
            })
        };
        let session_keyboard = Some(settings.borrow().keyboard.clone());
        let settings_page = SettingsPage::new_with_storage(
            client.clone(),
            Rc::clone(&nav),
            Rc::clone(&settings),
            root.clone(),
            Rc::clone(&restyle),
            session_keyboard.clone(),
            Rc::clone(&restart_session),
            storage_probe,
            Rc::clone(&backlight_trait),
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
            restyle,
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
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&stack));
        overlay.add_overlay(&dim);
        overlay.add_overlay(&palette.widget);
        overlay.add_overlay(&key_sheet.widget);
        overlay.add_overlay(&rename_sheet.widget);
        overlay.add_overlay(editor.idle.overlay());
        editor.idle.attach_pointer_activity(&window);
        window.set_child(Some(&overlay));

        // The same signal wiring `app::run` installs: Sync draws the daemon's
        // progress and pairing signals (issue #29 moved the flows onto them),
        // and battery/resume events update the editor and the idle controller.
        {
            let sync = Rc::clone(&sync);
            let editor = Rc::clone(&editor);
            let battery = Rc::clone(&shared_battery);
            client.subscribe(move |event| match event {
                DaemonEvent::Battery(status) => {
                    battery.set(status);
                    editor.on_battery();
                    editor.idle.on_battery_event();
                }
                DaemonEvent::Sync(info) => sync.on_sync(info),
                DaemonEvent::Pair {
                    state,
                    code,
                    message,
                } => sync.on_pair_status(&state, &code, message),
                DaemonEvent::Flush => editor.flush(),
                DaemonEvent::Wake => editor.idle.on_wake(),
            });
        }
        if open.is_empty() {
            editor.open_last_or_new().expect("open new document");
        } else {
            editor.open_rel(Path::new(open)).expect("open fixture");
        }
        window.present();
        settle();

        let keys = Keys::new(
            stack.clone(),
            Rc::clone(&nav),
            Rc::clone(&editor),
            Rc::clone(&files),
            Rc::clone(&trash),
            history,
            Rc::clone(&quotes),
            Rc::clone(&sync),
            Rc::clone(&settings_page),
            Rc::clone(&wifi),
            Rc::clone(&export),
            Rc::clone(&first_run),
            Rc::clone(&palette),
            Rc::clone(&key_sheet),
            Rc::clone(&rename_sheet),
        );
        keys.wire_pointer(&dim);

        Self {
            root,
            dim,
            stack,
            window,
            editor,
            files,
            trash,
            quotes,
            palette,
            key_sheet,
            rename_sheet,
            sync,
            wifi,
            export: Rc::clone(&export),
            settings_page,
            keys,
            nav,
            first_run,
            settings,
            storage,
            storage_probes,
            daemon,
            session_restarts,
            fake_backlight: backlight,
            battery: shared_battery,
            sequence: RefCell::new(Vec::new()),
            _temp: temp,
        }
    }

    /// One key press, recorded and dispatched through the window's dispatcher.
    fn press(&self, label: &str, key: gdk::Key, modifiers: gdk::ModifierType) {
        self.sequence.borrow_mut().push(label.to_owned());
        self.keys.handle(key, modifiers);
    }

    /// One key press carrying a hardware keycode, matching `EventControllerKey`.
    fn press_keycode(
        &self,
        label: &str,
        key: gdk::Key,
        keycode: u32,
        modifiers: gdk::ModifierType,
    ) {
        self.sequence.borrow_mut().push(label.to_owned());
        self.keys.handle_keycode(key, keycode, modifiers);
    }

    /// Deliver a daemon battery event through the same subscription `app::run`
    /// installs, waiting for it to reach the main loop.
    fn emit_battery(&self, percent: u8, charging: bool, present: bool) {
        self.daemon.emit(DaemonEvent::Battery(BatteryStatus {
            present,
            percent,
            charging,
        }));
        pump(|| {
            self.battery.status().present == present
                && self.battery.status().percent == percent
                && self.battery.status().charging == charging
        });
    }

    fn set_idle_config(&self, dim_ms: u64, off_ms: u64) {
        self.editor.idle.set_config(IdleConfig {
            dim_after: Duration::from_millis(dim_ms),
            off_after: Duration::from_millis(off_ms),
        });
    }

    /// Type text as GTK delivers it: the key goes through the dispatcher
    /// first, then the character reaches the focused text view. While the
    /// command palette is open it takes the letters itself, as it does in the
    /// application.
    fn type_text(&self, text: &str) {
        let palette_open = self.palette.is_open();
        for character in text.chars() {
            let (label, key) = key_for(character);
            self.press(&label, key, gdk::ModifierType::empty());
            if !palette_open {
                self.editor
                    .buffer()
                    .insert_at_cursor(&character.to_string());
            }
        }
        settle();
    }

    /// Type into a screen that reads keys itself (the Files search), without
    /// a text view to receive the characters.
    fn type_search(&self, text: &str) {
        for character in text.chars() {
            let (label, key) = key_for(character);
            self.press(&label, key, gdk::ModifierType::empty());
        }
        settle();
    }

    fn take_sequence(&self) -> Vec<String> {
        let mut sequence = self.sequence.borrow_mut();
        std::mem::take(&mut *sequence)
    }

    fn visible(&self) -> String {
        self.stack
            .visible_child_name()
            .map(|name| name.to_string())
            .unwrap_or_default()
    }

    /// Whether a label on this shell's visible page reads `text`.
    fn has_label(&self, text: &str) -> bool {
        self.stack
            .visible_child()
            .map(|page| widget_has_label(&page, text))
            .unwrap_or(false)
    }
}

impl Drop for TestShell {
    fn drop(&mut self) {
        self.window.destroy();
    }
}

fn keystroke_baseline() {
    let mut measured: Vec<(&'static str, Vec<String>)> = Vec::new();

    // Open an existing file by name: the Files screen lists folders first,
    // then names alphabetically. Zebra.md is the third row.
    {
        let shell = TestShell::new(
            &[
                ("Novel/Chapter one.md", "# Chapter one\n"),
                ("Alpha.md", "# Alpha\n"),
                ("Zebra.md", "# Zebra\n"),
            ],
            "Alpha.md",
        );
        shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
        settle();
        // Recents are above the tree; End reaches the last document, Zebra.
        shell.press("End", gdk::Key::End, gdk::ModifierType::empty());
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Zebra.md")),
            "the last Files row opened"
        );
        assert!(contents(&shell.editor.buffer()).contains("# Zebra"));
        measured.push(("Open an existing file by name", shell.take_sequence()));
    }

    // Create a new file and name it with its first line.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.press("Ctrl+N", gdk::Key::n, gdk::ModifierType::CONTROL_MASK);
        assert_eq!(
            shell
                .editor
                .current_rel()
                .and_then(|path| path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned()))
                .as_deref(),
            Some("Untitled.md")
        );
        shell.type_text("Chapter two");
        pump(|| shell.editor.current_rel().as_deref() == Some(Path::new("Chapter two.md")));
        shell.editor.finish_rename();
        assert!(
            shell.root.join("Chapter two.md").is_file(),
            "the new file was named from its first line"
        );
        measured.push(("Create a new file", shell.take_sequence()));
    }

    // Insert a quote with `@`: type the trigger and the query, pick the
    // second match with Down, insert with Enter.
    {
        let shell = TestShell::new(&[("Room.md", "Intro\n\n")], "Room.md");
        shell.type_text("@room");
        assert!(shell.quotes.is_open(), "the @ trigger opened the palette");
        pump(|| shell.quotes.result_count() >= 2);
        shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        assert!(!shell.quotes.is_open());
        let text = contents(&shell.editor.buffer());
        assert!(!text.contains("@room"), "{text:?}");
        assert!(
            text.contains("> Silence is not the absence of work"),
            "{text:?}"
        );
        assert!(text.contains("(nostos:cite/"), "{text:?}");
        measured.push(("Insert a quote with @", shell.take_sequence()));
    }

    // Start a sync from the editor.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.press(
            "Ctrl+Shift+S",
            gdk::Key::s,
            gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
        );
        pump(|| shell.daemon.synced() == 1);
        assert_eq!(shell.visible(), "sync", "the Sync screen shows progress");
        measured.push(("Start a sync", shell.take_sequence()));
    }

    // Export the current file to the USB drive as .docx: Ctrl+E opens the one
    // screen, Down reaches Format, Right twice chooses Word .docx, Enter
    // exports. Then the same screen remembers the file, the format and the
    // drive: Ctrl+E Enter exports again in the last format.
    {
        let shell = TestShell::new(
            &[("The quiet morning.md", "# The quiet morning\n")],
            "The quiet morning.md",
        );
        shell.press("Ctrl+E", gdk::Key::e, gdk::ModifierType::CONTROL_MASK);
        settle();
        shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
        shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
        shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        pump(|| !shell.daemon.exported().is_empty());
        settle();
        let exported = shell.daemon.exported();
        assert_eq!(exported[0].1, "docx");
        assert_eq!(exported[0].0, vec!["The quiet morning.md".to_owned()]);
        measured.push((
            "Export the current file to USB as .docx",
            shell.take_sequence(),
        ));

        shell.press("Ctrl+E", gdk::Key::e, gdk::ModifierType::CONTROL_MASK);
        settle();
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        pump(|| shell.daemon.exported().len() == 2);
        settle();
        let exported = shell.daemon.exported();
        assert_eq!(exported[1].1, "docx", "the last format was remembered");
        assert_eq!(exported[1].0, vec!["The quiet morning.md".to_owned()]);
        measured.push(("Export again in the last format", shell.take_sequence()));
    }

    // Compare and restore an earlier version: open History, go to the second
    // version (the preview shows the differences against the current text),
    // Enter, then confirm the dialog with Right and Enter.
    {
        let shell = TestShell::new(
            &[("The quiet morning.md", "# The quiet morning\n")],
            "The quiet morning.md",
        );
        shell.press("Ctrl+H", gdk::Key::h, gdk::ModifierType::CONTROL_MASK);
        settle();
        shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
        settle();
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        wait_for_dialog_button("Restore");
        // Cancel, the safe button, has focus; Right reaches the real Restore
        // button and Enter activates it.
        shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        assert!(
            !has_dialog_button("Restore"),
            "Enter activated the Restore button and closed the card"
        );
        pump(|| contents(&shell.editor.buffer()).contains("The kettle clicks off at six"));
        measured.push(("Compare and restore a version", shell.take_sequence()));
    }

    // Change the theme: Settings opens on its first row, Right changes it.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        // Up to date, so the top row is Theme and nothing above it takes a key.
        shell.daemon.set_update("none");
        let before = shell.settings.borrow().theme;
        shell.press("Ctrl+,", gdk::Key::comma, gdk::ModifierType::CONTROL_MASK);
        settle();
        shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
        assert_ne!(shell.settings.borrow().theme, before, "the theme changed");
        measured.push(("Change the theme", shell.take_sequence()));
    }

    // Open a document by its name: Ctrl+K, the name, Enter. The palette lists
    // the file under the actions, so no screen and no arrows are needed.
    {
        let shell = TestShell::new(
            &[("Alpha.md", "# Alpha\n"), ("Zebra.md", "# Zebra\n")],
            "Alpha.md",
        );
        shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
        shell.type_text("zebra");
        assert_eq!(
            shell.palette.selected_label().as_deref(),
            Some("Open: Zebra")
        );
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        settle();
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Zebra.md"))
        );
        measured.push((
            "Open a file with the command palette",
            shell.take_sequence(),
        ));
    }

    // Toggle focus mode: Ctrl+K, "focus", Enter. The toggle applies at once.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
        shell.type_text("focus");
        assert_eq!(
            shell.palette.selected_label().as_deref(),
            Some("Turn focus mode on")
        );
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        settle();
        assert!(shell.settings.borrow().focus_mode);
        assert!(!shell.palette.is_open());
        measured.push((
            "Toggle focus mode with the command palette",
            shell.take_sequence(),
        ));
    }

    // Set the theme by name: Ctrl+K, "sepia", Enter.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
        shell.type_text("sepia");
        assert_eq!(
            shell.palette.selected_label().as_deref(),
            Some("Theme: Sepia")
        );
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        settle();
        assert_eq!(shell.settings.borrow().theme.label(), "Sepia");
        measured.push((
            "Set the theme to Sepia with the command palette",
            shell.take_sequence(),
        ));
    }

    // The key sheet: one chord from the editor.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.press("Ctrl+/", gdk::Key::slash, gdk::ModifierType::CONTROL_MASK);
        assert!(shell.key_sheet.is_open());
        measured.push(("Show the keyboard shortcuts", shell.take_sequence()));
    }
    // --- UI round 6 (Files, issue #27) ---

    // Find and open a file by typing: no field to focus, just the letters and
    // Enter. Zebra is the only match.
    {
        let shell = TestShell::new(
            &[
                ("Novel/Chapter one.md", "# Chapter one\n"),
                ("Alpha.md", "# Alpha\n"),
                ("Zebra.md", "# Zebra\n"),
            ],
            "Alpha.md",
        );
        shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
        settle();
        shell.type_search("zebra");
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Zebra.md")),
            "the typed query opened Zebra"
        );
        measured.push(("Find and open a file by typing", shell.take_sequence()));
    }

    // Move a file into a folder: the Recent row has Alpha selected; Down twice
    // reaches the folder's own Alpha, Shift+M opens the destinations and Enter
    // moves it into Novel.
    {
        let shell = TestShell::new(
            &[
                ("Novel/Chapter one.md", "# Chapter one\n"),
                ("Alpha.md", "# Alpha\n"),
                ("Zebra.md", "# Zebra\n"),
            ],
            "Alpha.md",
        );
        shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
        settle();
        for _ in 0..2 {
            shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
        }
        shell.press("Shift+M", gdk::Key::m, gdk::ModifierType::SHIFT_MASK);
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        assert!(shell.root.join("Novel/Alpha.md").is_file());
        assert!(!shell.root.join("Alpha.md").exists());
        assert_eq!(
            shell.editor.current_rel().as_deref(),
            Some(Path::new("Novel/Alpha.md")),
            "the editor followed the moved document"
        );
        measured.push(("Move a file into a folder", shell.take_sequence()));
    }

    // --- Settings in groups and first run (issue #28) ---

    // First run with the answers the image already guessed: Enter on "Start
    // writing", then Enter on "Not now". Two keys from power-on to the editor.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.settings.borrow_mut().first_run_complete = false;
        shell.first_run.start();
        shell.nav.show("first_run");
        settle();
        assert_eq!(shell.visible(), "first_run");
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        settle();
        assert_eq!(shell.visible(), "first_run", "the sync step comes next");
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        settle();
        assert_eq!(shell.visible(), "editor", "the editor is reached");
        assert!(shell.settings.borrow().first_run_complete);
        measured.push(("First run to editor with defaults", shell.take_sequence()));
    }

    // Change the font size: Settings opens on Theme; Up and Down step over the
    // group labels, so four Downs is Size. Right makes the text larger.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.daemon.set_update("none");
        let before = shell.settings.borrow().font_size;
        shell.press("Ctrl+,", gdk::Key::comma, gdk::ModifierType::CONTROL_MASK);
        settle();
        for _ in 0..4 {
            shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
        }
        shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
        assert_eq!(
            shell.settings.borrow().font_size,
            before + 1,
            "the size changed in place"
        );
        measured.push(("Change font size in Settings", shell.take_sequence()));
    }

    // -------------------------------------------------------------------
    // Sync and Wi-Fi from the editor (issue #29).
    // -------------------------------------------------------------------

    // Pair with Nostos from the editor: the chord opens Sync, which offers the
    // three services because nothing is paired; Enter starts the pairing and
    // the code appears. Two keys, no hunting.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.daemon.set_unpaired(true);
        shell.press(
            "Ctrl+Shift+S",
            gdk::Key::s,
            gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
        );
        pump(|| shell.sync.hero() == "Not connected yet");
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        pump(|| shell.sync.pairing_code() == "K7Q-4MZ");
        assert_eq!(shell.visible(), "sync");
        assert_eq!(shell.daemon.pairs(), 1, "the pairing reached the daemon");
        measured.push(("Pair with Nostos from the editor", shell.take_sequence()));
    }

    // Sync when Wi-Fi is not set up yet: the chord shows the failure with its
    // one action first, and Enter goes straight to the Wi-Fi screen.
    {
        let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
        shell.daemon.set_wifi_down(true);
        shell.press(
            "Ctrl+Shift+S",
            gdk::Key::s,
            gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
        );
        pump(|| shell.sync.actions().first() == Some(&Row::ChooseNetwork));
        shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
        settle();
        assert_eq!(shell.visible(), "wifi", "the fix is one key away");
        measured.push(("Sync when Wi-Fi is not set up yet", shell.take_sequence()));
    }

    finish_baseline(&measured);
}

/// The whole repair, without counting keys: no Wi-Fi, choose it, connect, and
/// Sync comes back and finishes the sync by itself (issue #29).
fn the_wifi_fix_returns_to_sync_and_syncs() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.daemon.set_wifi_down(true);
    shell.press(
        "Ctrl+Shift+S",
        gdk::Key::s,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
    );
    pump(|| shell.sync.actions().first() == Some(&Row::ChooseNetwork));
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    assert_eq!(shell.visible(), "wifi");
    pump(|| shell.wifi.network_count() > 0);

    // The connected network is first; Enter opens its password field.
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    let entry = gtk::Window::list_toplevels()
        .iter()
        .find_map(|window| mapped_entry(window.upcast_ref()))
        .expect("the password field is open");
    entry.set_text("quiet");
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    pump(|| shell.visible() == "sync");
    pump(|| shell.daemon.synced() >= 2);
    pump(|| shell.sync.hero() == "Up to date");
    assert_eq!(
        shell.sync.hero(),
        "Up to date",
        "the sync finished after the connection"
    );
}

/// Offline pairing from Sync surfaces the Wi-Fi prompt first, goes to Wi-Fi,
/// and resumes pairing Nostos as soon as Wi-Fi connects (issue #55).
fn offline_pairing_from_sync_prompts_wifi_and_resumes_pairing() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.daemon.set_unpaired(true);
    shell.daemon.set_wifi_down(true);
    shell.press(
        "Ctrl+Shift+S",
        gdk::Key::s,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
    );
    pump(|| shell.sync.hero() == "Not connected yet");

    // Enter selects Nostos; pairing fails immediately because Wi-Fi is off.
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    pump(|| shell.sync.actions().first() == Some(&Row::ChooseNetwork));
    assert_eq!(shell.sync.hero(), "Connect to Wi-Fi first");
    assert_eq!(shell.sync.detail(), "Set up Wi-Fi to pair with Nostos.");

    // ChooseNetwork is already selected at index 0: Enter opens Wi-Fi.
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    assert_eq!(shell.visible(), "wifi");
    pump(|| shell.wifi.network_count() > 0);

    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    let entry = gtk::Window::list_toplevels()
        .iter()
        .find_map(|window| mapped_entry(window.upcast_ref()))
        .expect("the password field is open");
    entry.set_text("quiet");
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());

    pump(|| shell.visible() == "sync");
    pump(|| shell.sync.pairing_code() == "K7Q-4MZ");
    assert_eq!(shell.sync.pairing_code(), "K7Q-4MZ");
    assert_eq!(shell.daemon.pairs(), 1);
}

/// Offline self-hosted pairing preserves the typed server URL across the
/// Wi-Fi handoff and resumes pairing without asking for the URL again.
fn offline_self_hosted_pairing_preserves_url_across_wifi_handoff() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.daemon.set_unpaired(true);
    shell.daemon.set_wifi_down(true);
    shell.press(
        "Ctrl+Shift+S",
        gdk::Key::s,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
    );
    pump(|| shell.sync.hero() == "Not connected yet");

    // Down to Self-hosted server, Enter opens the URL prompt.
    shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    let url_entry = gtk::Window::list_toplevels()
        .iter()
        .find_map(|window| mapped_entry(window.upcast_ref()))
        .expect("the self-hosted URL field is open");
    url_entry.set_text("https://studio.local:8443");
    url_entry.emit_activate();

    pump(|| shell.sync.actions().first() == Some(&Row::ChooseNetwork));
    assert_eq!(shell.sync.hero(), "Connect to Wi-Fi first");
    assert_eq!(
        shell.sync.detail(),
        "Set up Wi-Fi to pair with your server."
    );

    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    assert_eq!(shell.visible(), "wifi");
    pump(|| shell.wifi.network_count() > 0);
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    let pw_entry = gtk::Window::list_toplevels()
        .iter()
        .find_map(|window| mapped_entry(window.upcast_ref()))
        .expect("the password field is open");
    pw_entry.set_text("quiet");
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());

    pump(|| shell.visible() == "sync");
    pump(|| shell.sync.pairing_code() == "M2V-9RT");
    assert_eq!(shell.sync.pairing_code(), "M2V-9RT");
    assert_eq!(shell.daemon.pairs(), 1);
}

/// Offline pairing started from First Run's sync step surfaces the Wi-Fi prompt
/// and resumes pairing once Wi-Fi connects.
fn offline_pairing_from_first_run_prompts_wifi_and_resumes_pairing() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.daemon.set_unpaired(true);
    shell.daemon.set_wifi_down(true);
    shell.settings.borrow_mut().first_run_complete = false;
    shell.first_run.start();
    shell.nav.show("first_run");
    settle();

    // Start writing -> Connect sync? -> Down to Nostos -> Enter.
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());

    pump(|| shell.visible() == "sync");
    pump(|| shell.sync.actions().first() == Some(&Row::ChooseNetwork));
    assert_eq!(shell.sync.hero(), "Connect to Wi-Fi first");

    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    assert_eq!(shell.visible(), "wifi");
    pump(|| shell.wifi.network_count() > 0);
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    let pw_entry = gtk::Window::list_toplevels()
        .iter()
        .find_map(|window| mapped_entry(window.upcast_ref()))
        .expect("the password field is open");
    pw_entry.set_text("quiet");
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());

    pump(|| shell.visible() == "sync");
    pump(|| shell.sync.pairing_code() == "K7Q-4MZ");
    assert_eq!(shell.sync.pairing_code(), "K7Q-4MZ");
    assert_eq!(shell.daemon.pairs(), 1);
}

/// Issue #50: zoom shortcuts work with keypad keys, Ctrl+Shift+plus, non-US
/// layout keyvals and hardware keycode fallbacks, briefly show the new size,
/// stay in sync with Settings > Size, and persist to disk.
fn zoom_shortcuts_handle_keypad_shift_and_non_us_layouts() {
    use crate::keys::{KEYCODE_EQUAL, KEYCODE_KP_ADD, KEYCODE_KP_SUBTRACT, KEYCODE_MINUS};
    use crate::settings::{MAX_FONT_SIZE, MIN_FONT_SIZE};

    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let ctrl_shift = ctrl | gdk::ModifierType::SHIFT_MASK;
    let none = gdk::ModifierType::empty();

    let shell = TestShell::with_backlight_and_settings(
        &[(
            "Alpha.md",
            "The quiet morning begins with a single sentence.\n\nAnother paragraph.\n",
        )],
        "Alpha.md",
        FakeBacklight::absent(),
        Settings {
            first_run_complete: true,
            font_size: 19,
            ..Settings::default()
        },
    );
    shell.daemon.set_update("none");
    assert_eq!(shell.settings.borrow().font_size, 19);

    let line_height = || {
        let buffer = shell.editor.buffer();
        let iter = buffer.start_iter();
        shell.editor.view().iter_location(&iter).height()
    };
    let initial_height = line_height();

    // Keypad + and - (plus keypad keycode fallback).
    shell.press_keycode("Ctrl+KP_Add", gdk::Key::KP_Add, KEYCODE_KP_ADD, ctrl);
    settle();
    assert_eq!(shell.settings.borrow().font_size, 20);
    assert_eq!(shell.editor.note_text().as_deref(), Some("Text size 20"));
    assert_eq!(Settings::load(&shell.root).font_size, 20);
    assert!(
        line_height() > initial_height,
        "a single zoom step should visibly grow rendered line height ({initial_height} -> {})",
        line_height()
    );

    shell.press_keycode(
        "Ctrl+KP_Subtract",
        gdk::Key::KP_Subtract,
        KEYCODE_KP_SUBTRACT,
        ctrl,
    );
    settle();
    assert_eq!(shell.settings.borrow().font_size, 19);
    assert_eq!(shell.editor.note_text().as_deref(), Some("Text size 19"));

    shell.press_keycode(
        "Ctrl+KP_Add(keycode)",
        gdk::Key::VoidSymbol,
        KEYCODE_KP_ADD,
        ctrl,
    );
    assert_eq!(shell.settings.borrow().font_size, 20);
    shell.press_keycode(
        "Ctrl+KP_Subtract(keycode)",
        gdk::Key::VoidSymbol,
        KEYCODE_KP_SUBTRACT,
        ctrl,
    );
    assert_eq!(shell.settings.borrow().font_size, 19);

    // Ctrl+Shift+plus and Ctrl+Shift+- (underscore).
    shell.press_keycode("Ctrl+Shift++", gdk::Key::plus, KEYCODE_EQUAL, ctrl_shift);
    assert_eq!(shell.settings.borrow().font_size, 20);
    assert_eq!(shell.editor.note_text().as_deref(), Some("Text size 20"));

    shell.press_keycode(
        "Ctrl+Shift+-",
        gdk::Key::underscore,
        KEYCODE_MINUS,
        ctrl_shift,
    );
    assert_eq!(shell.settings.borrow().font_size, 19);
    assert_eq!(shell.editor.note_text().as_deref(), Some("Text size 19"));

    // Swedish layout keyvals: `+` sits on US minus (keycode 20), `=` sits on
    // Shift+0 (keycode 19), and `-` sits on US slash (keycode 61).
    shell.press_keycode("Swedish Ctrl++", gdk::Key::plus, KEYCODE_MINUS, ctrl);
    assert_eq!(
        shell.settings.borrow().font_size,
        20,
        "layout keyval '+' must zoom in even on US minus hardware keycode"
    );
    shell.press_keycode("Swedish Ctrl+=", gdk::Key::equal, 19, ctrl_shift);
    assert_eq!(shell.settings.borrow().font_size, 21);
    shell.press_keycode("Swedish Ctrl+-", gdk::Key::minus, 61, ctrl);
    assert_eq!(shell.settings.borrow().font_size, 20);

    // Non-US layout hardware keycode fallback: physical `=` sending dead_acute
    // (Swedish/German) zooms in; physical `-` sending ssharp (German) zooms out.
    shell.press_keycode("Ctrl+dead_acute", gdk::Key::dead_acute, KEYCODE_EQUAL, ctrl);
    assert_eq!(shell.settings.borrow().font_size, 21);
    assert_eq!(shell.editor.note_text().as_deref(), Some("Text size 21"));

    shell.press_keycode("Ctrl+ssharp", gdk::Key::ssharp, KEYCODE_MINUS, ctrl);
    assert_eq!(shell.settings.borrow().font_size, 20);
    assert_eq!(shell.editor.note_text().as_deref(), Some("Text size 20"));

    // Reaching the bounds still reports the clamped size.
    for _ in 0..10 {
        shell.press_keycode("Ctrl+KP_Add", gdk::Key::KP_Add, KEYCODE_KP_ADD, ctrl);
    }
    assert_eq!(shell.settings.borrow().font_size, MAX_FONT_SIZE);
    assert_eq!(
        shell.editor.note_text().as_deref(),
        Some(format!("Text size {MAX_FONT_SIZE}").as_str())
    );
    for _ in 0..12 {
        shell.press_keycode(
            "Ctrl+KP_Subtract",
            gdk::Key::KP_Subtract,
            KEYCODE_KP_SUBTRACT,
            ctrl,
        );
    }
    assert_eq!(shell.settings.borrow().font_size, MIN_FONT_SIZE);
    assert_eq!(
        shell.editor.note_text().as_deref(),
        Some(format!("Text size {MIN_FONT_SIZE}").as_str())
    );

    // Zoom to 22, verify persistence and Settings > Size sync (both on open
    // and when zoomed via the command palette while Settings is visible).
    for _ in 0..6 {
        shell.press_keycode("Ctrl+=", gdk::Key::equal, KEYCODE_EQUAL, ctrl);
    }
    settle();
    assert_eq!(shell.settings.borrow().font_size, 22);
    assert_eq!(Settings::load(&shell.root).font_size, 22);

    shell.press("Ctrl+,", gdk::Key::comma, ctrl);
    settle();
    assert_eq!(shell.visible(), "settings");
    assert!(
        shell.has_label("22"),
        "Settings > Size should show the zoomed size"
    );

    shell.press("Ctrl+K", gdk::Key::k, ctrl);
    shell.type_text("larger text");
    assert_eq!(
        shell.palette.selected_label().as_deref(),
        Some("Larger text")
    );
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert_eq!(shell.settings.borrow().font_size, 23);
    assert_eq!(Settings::load(&shell.root).font_size, 23);
    assert!(
        shell.has_label("23"),
        "Settings > Size should update immediately after palette zoom"
    );
}

/// Changing Time zone in Settings updates the bottom-line clock and Automatic
/// day/night theme immediately and survives reloading settings from disk.
fn time_zone_setting_updates_clock_and_automatic_theme() {
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.daemon.set_update("none");
    {
        let mut settings = shell.settings.borrow_mut();
        settings.clock = true;
        settings.theme = ThemeChoice::Automatic;
        settings.time_zone = "UTC".to_owned();
    }
    let before_utc = time::clock_text("UTC").expect("UTC clock");
    shell.editor.reapply_style();
    settle();
    let utc_line = shell.editor.bottom_line_text();
    let after_utc = time::clock_text("UTC").expect("UTC clock");
    assert!(
        utc_line.ends_with(&before_utc) || utc_line.ends_with(&after_utc),
        "bottom line {utc_line:?} should show UTC time ({before_utc} / {after_utc})"
    );

    shell.settings_page.open_row(SettingRow::TimeZone);
    settle();
    assert_eq!(shell.visible(), "settings");

    let cycle_to = |target: &str| {
        for _ in 0..locale::TIME_ZONES.len() {
            if shell.settings.borrow().time_zone == target {
                return;
            }
            shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
            settle();
        }
        panic!("could not reach time zone {target}");
    };

    let before_tokyo = time::clock_text("Asia/Tokyo").expect("Tokyo clock");
    cycle_to("Asia/Tokyo");
    let tokyo_line = shell.editor.bottom_line_text();
    let after_tokyo = time::clock_text("Asia/Tokyo").expect("Tokyo clock");
    assert!(
        tokyo_line.ends_with(&before_tokyo) || tokyo_line.ends_with(&after_tokyo),
        "bottom line {tokyo_line:?} should show Asia/Tokyo time ({before_tokyo} / {after_tokyo})"
    );
    assert_ne!(
        utc_line, tokyo_line,
        "switching between UTC and Asia/Tokyo must change the clock text immediately"
    );

    // Pick one zone firmly in daytime and one firmly at nighttime (away from
    // the 07:00 / 19:00 boundaries) so Automatic theme switching is tested at
    // every hour of the day.
    let day_zone = locale::TIME_ZONES
        .iter()
        .copied()
        .find(|zone| {
            *zone != "Local time"
                && ((DAY_START_HOUR + 1)..(DAY_END_HOUR - 1)).contains(&time::hour(zone))
        })
        .expect("a daytime zone in TIME_ZONES");
    let night_zone = locale::TIME_ZONES
        .iter()
        .copied()
        .find(|zone| {
            *zone != "Local time"
                && !((DAY_START_HOUR - 1)..=DAY_END_HOUR).contains(&time::hour(zone))
        })
        .expect("a nighttime zone in TIME_ZONES");

    cycle_to(day_zone);
    assert_eq!(theme::active_theme(&shell.settings.borrow()), Theme::Light);
    let day_css = shell.editor.applied_css();
    if let Some(gtk_settings) = gtk::Settings::default() {
        assert!(!gtk_settings.is_gtk_application_prefer_dark_theme());
    }

    cycle_to(night_zone);
    assert_eq!(theme::active_theme(&shell.settings.borrow()), Theme::Dark);
    let night_css = shell.editor.applied_css();
    assert_ne!(
        day_css, night_css,
        "switching between day ({day_zone}) and night ({night_zone}) zones must reapply the CSS"
    );
    if let Some(gtk_settings) = gtk::Settings::default() {
        assert!(gtk_settings.is_gtk_application_prefer_dark_theme());
    }

    // Returning to the editor keeps the updated clock, and a simulated restart
    // loads the saved time zone and renders the same clock immediately.
    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    settle();
    assert_eq!(shell.visible(), "editor");

    let reloaded = Settings::load(&shell.root);
    assert_eq!(reloaded.time_zone, night_zone);
    assert!(reloaded.clock);
    assert_eq!(theme::active_theme(&reloaded), Theme::Dark);

    let fresh_settings = Rc::new(RefCell::new(reloaded));
    let fresh_store = Store::open(&shell.root).expect("reopen store");
    let fresh_stack = gtk::Stack::new();
    let fresh_provider = gtk::CssProvider::new();
    let fresh_battery: Rc<dyn crate::battery::Battery> = Rc::new(SharedBattery::new());
    let fresh_editor = EditorPage::new(
        fresh_store,
        Rc::clone(&fresh_settings),
        fresh_stack,
        fresh_provider,
        fresh_battery,
        Rc::new(FakeBacklight::absent()),
    );
    let before_reloaded = time::clock_text(night_zone).expect("reloaded clock");
    fresh_editor.reapply_style();
    let reloaded_line = fresh_editor.bottom_line_text();
    let after_reloaded = time::clock_text(night_zone).expect("reloaded clock");
    assert!(
        reloaded_line.ends_with(&before_reloaded) || reloaded_line.ends_with(&after_reloaded),
        "restarted editor bottom line {reloaded_line:?} should show {night_zone} time ({before_reloaded} / {after_reloaded})"
    );

    // Changing Time zone on First run also re-evaluates the clock and theme immediately.
    {
        let mut settings = shell.settings.borrow_mut();
        settings.time_zone = "UTC".to_owned();
        settings.first_run_complete = false;
    }
    shell.editor.reapply_style();
    settle();
    let first_run_utc_line = shell.editor.bottom_line_text();
    shell.first_run.start();
    shell.nav.show("first_run");
    settle();
    shell.press("Home", gdk::Key::Home, gdk::ModifierType::empty());
    shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    let utc_idx = locale::TIME_ZONES
        .iter()
        .position(|z| *z == "UTC")
        .expect("UTC in TIME_ZONES");
    let tokyo_idx = locale::TIME_ZONES
        .iter()
        .position(|z| *z == "Asia/Tokyo")
        .expect("Asia/Tokyo in TIME_ZONES");
    for _ in utc_idx..tokyo_idx {
        shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    }
    let before_fr_tokyo = time::clock_text("Asia/Tokyo").expect("Tokyo clock");
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    settle();
    let after_fr_tokyo = time::clock_text("Asia/Tokyo").expect("Tokyo clock");
    assert_eq!(shell.settings.borrow().time_zone, "Asia/Tokyo");
    let fr_tokyo_line = shell.editor.bottom_line_text();
    assert!(
        fr_tokyo_line.ends_with(&before_fr_tokyo) || fr_tokyo_line.ends_with(&after_fr_tokyo),
        "first-run bottom line {fr_tokyo_line:?} should show Asia/Tokyo time ({before_fr_tokyo} / {after_fr_tokyo})"
    );
    assert_ne!(first_run_utc_line, fr_tokyo_line);
}

/// Issue #68: Ctrl+/ (key sheet open & close), Ctrl+' (Quotes), and Ctrl+,
/// (Settings) resolve through the shared keyval → level-0 → keycode
/// matcher without stealing Swedish/German Ctrl+- zoom out on physical US `/`.
/// The X test display's keymap, switched for one block and restored on drop.
struct Keymap(std::path::PathBuf);

impl Keymap {
    fn switch_to(layout: &str) -> Self {
        let saved = std::env::temp_dir().join(format!("carrel-keymap-{}.xkb", std::process::id()));
        let display = std::env::var("DISPLAY").expect("an X test display");
        run(std::process::Command::new("xkbcomp")
            .args(["-w", "0", "-xkb", &display])
            .arg(&saved));
        let restore = Keymap(saved);
        run(std::process::Command::new("setxkbmap").arg(layout));
        settle();
        restore
    }
}

impl Drop for Keymap {
    fn drop(&mut self) {
        let display = std::env::var("DISPLAY").expect("an X test display");
        run(std::process::Command::new("xkbcomp")
            .args(["-w", "0"])
            .arg(&self.0)
            .arg(display));
        let _ = std::fs::remove_file(&self.0);
    }
}

fn run(command: &mut std::process::Command) {
    let status = command.status().expect("keymap tool starts");
    assert!(status.success(), "{command:?} failed: {status}");
}

fn punctuation_shortcuts_handle_non_us_layouts_without_stealing_zoom() {
    use crate::keys::{
        KEYCODE_APOSTROPHE, KEYCODE_COMMA, KEYCODE_EQUAL, KEYCODE_KP_DIVIDE, KEYCODE_SLASH,
    };

    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let ctrl_shift = ctrl | gdk::ModifierType::SHIFT_MASK;
    let none = gdk::ModifierType::empty();

    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n\nSome prose ")], "Alpha.md");
    assert_eq!(shell.visible(), "editor");
    assert_eq!(shell.settings.borrow().font_size, 21);

    // Swedish/German Ctrl+Shift+7 (`/` on keycode 16) opens and closes the key sheet.
    shell.press_keycode("SE/DE Ctrl+Shift+7", gdk::Key::slash, 16, ctrl_shift);
    settle();
    assert!(
        shell.key_sheet.is_open(),
        "Swedish/German Ctrl+Shift+7 should open the key sheet"
    );
    shell.press_keycode("SE/DE Ctrl+Shift+7 close", gdk::Key::slash, 16, ctrl_shift);
    settle();
    assert!(
        !shell.key_sheet.is_open(),
        "Swedish/German Ctrl+Shift+7 should also close the key sheet"
    );

    // Keypad `/` opens and closes the key sheet.
    for (open, label) in [(true, "Ctrl+KP/"), (false, "Ctrl+KP/ close")] {
        shell.press_keycode(label, gdk::Key::KP_Divide, KEYCODE_KP_DIVIDE, ctrl);
        settle();
        assert_eq!(shell.key_sheet.is_open(), open, "{label}");
    }

    // On a real Swedish keymap, Ctrl+Shift+7 reported as the unshifted `7`
    // finds the `/` on level 1 of the same key.
    {
        let _swedish = Keymap::switch_to("se");
        for (open, label) in [(true, "SE Ctrl+Shift+7 as 7"), (false, "SE close as 7")] {
            shell.press_keycode(label, gdk::Key::_7, 16, ctrl_shift);
            settle();
            assert_eq!(shell.key_sheet.is_open(), open, "{label}");
        }
    }
    settle();

    // Swedish/German Ctrl + physical US `/` (keycode 61) produces `-` (and `_`
    // with Shift): keyval match MUST win so zoom-out works and the key sheet
    // never steals Ctrl+-.
    shell.press_keycode("SE/DE Ctrl+-", gdk::Key::minus, KEYCODE_SLASH, ctrl);
    settle();
    assert!(
        !shell.key_sheet.is_open(),
        "Swedish/German Ctrl+- on physical US `/` must not open the key sheet"
    );
    assert_eq!(
        shell.settings.borrow().font_size,
        20,
        "Swedish/German Ctrl+- on physical US `/` must zoom out"
    );
    shell.press_keycode(
        "SE/DE Ctrl+Shift+-",
        gdk::Key::underscore,
        KEYCODE_SLASH,
        ctrl_shift,
    );
    settle();
    assert!(!shell.key_sheet.is_open());
    assert_eq!(shell.settings.borrow().font_size, 19);

    // Physical US `/` (keycode 61) on layouts where it does NOT produce `-`
    // or an ASCII letter (e.g. French AZERTY `!`) falls back by hardware
    // keycode to open and close the key sheet.
    shell.press_keycode("FR Ctrl+!", gdk::Key::exclam, KEYCODE_SLASH, ctrl);
    settle();
    assert!(
        shell.key_sheet.is_open(),
        "hardware keycode fallback on physical US `/` should open the key sheet"
    );
    shell.press_keycode("FR Ctrl+! close", gdk::Key::exclam, KEYCODE_SLASH, ctrl);
    settle();
    assert!(
        !shell.key_sheet.is_open(),
        "hardware keycode fallback on physical US `/` should close the key sheet"
    );

    // US Ctrl+Shift+/ sends `?` on keycode 61; level-0 lookup resolves `/`.
    shell.press_keycode(
        "US Ctrl+Shift+/",
        gdk::Key::question,
        KEYCODE_SLASH,
        ctrl_shift,
    );
    settle();
    assert!(shell.key_sheet.is_open());
    shell.press_keycode(
        "US Ctrl+Shift+/ close",
        gdk::Key::question,
        KEYCODE_SLASH,
        ctrl_shift,
    );
    settle();
    assert!(!shell.key_sheet.is_open());

    // Dvorak Ctrl+Z sits on physical US `/` (keycode 61): ASCII letters must
    // never fall back to a punctuation shortcut.
    shell.press_keycode("Dvorak Ctrl+Z", gdk::Key::z, KEYCODE_SLASH, ctrl);
    settle();
    assert!(
        !shell.key_sheet.is_open(),
        "ASCII letter Ctrl+Z on keycode 61 must not open the key sheet"
    );

    // Quotes palette (Ctrl+'): Swedish unshifted `'` (keycode 51), German
    // shifted `'` (`Ctrl+Shift+#`, keycode 51), Swedish/German physical US `'`
    // (`ä`, keycode 48), and US-Intl dead acute (`dead_acute`, keycode 48).
    let buffer = shell.editor.buffer();
    buffer.place_cursor(&buffer.end_iter());
    let before = contents(&buffer);

    for (label, keyval, keycode, state) in [
        ("SE Ctrl+'", gdk::Key::apostrophe, 51, ctrl),
        ("DE Ctrl+Shift+#", gdk::Key::apostrophe, 51, ctrl_shift),
        (
            "SE/DE Ctrl+ä (US ' keycode)",
            gdk::Key::adiaeresis,
            KEYCODE_APOSTROPHE,
            ctrl,
        ),
        (
            "US-Intl Ctrl+dead_acute (US ' keycode)",
            gdk::Key::dead_acute,
            KEYCODE_APOSTROPHE,
            ctrl,
        ),
    ] {
        shell.press_keycode(label, keyval, keycode, state);
        settle();
        assert!(shell.quotes.is_open(), "{label} should open Quotes palette");
        shell.press("Esc", gdk::Key::Escape, none);
        settle();
        assert!(!shell.quotes.is_open());
        assert_eq!(
            contents(&buffer),
            before,
            "Esc after {label} should leave text unchanged"
        );
    }

    // Swedish/German dead_acute on physical US `=` (keycode 21) still zooms in
    // and does NOT open Quotes; Dvorak `-` on physical US `'` (keycode 48)
    // zooms out by keyval and does NOT open Quotes.
    shell.press_keycode(
        "SE/DE Ctrl+dead_acute (=)",
        gdk::Key::dead_acute,
        KEYCODE_EQUAL,
        ctrl,
    );
    settle();
    assert!(!shell.quotes.is_open());
    assert_eq!(shell.settings.borrow().font_size, 20);

    shell.press_keycode(
        "Dvorak Ctrl+- (US ' keycode)",
        gdk::Key::minus,
        KEYCODE_APOSTROPHE,
        ctrl,
    );
    settle();
    assert!(!shell.quotes.is_open());
    assert_eq!(shell.settings.borrow().font_size, 19);

    // Settings (Ctrl+,): French AZERTY `;` on physical US `,` (keycode 59)
    // opens Settings by hardware keycode fallback, and SE/DE Ctrl+Shift+7 opens
    // the key sheet over Settings while SE/DE Ctrl+- stays a no-op there.
    shell.press_keycode("FR Ctrl+;", gdk::Key::semicolon, KEYCODE_COMMA, ctrl);
    settle();
    assert_eq!(shell.visible(), "settings");

    shell.press_keycode(
        "SE/DE Ctrl+- on Settings",
        gdk::Key::minus,
        KEYCODE_SLASH,
        ctrl,
    );
    settle();
    assert!(!shell.key_sheet.is_open());
    assert_eq!(shell.visible(), "settings");

    shell.press_keycode(
        "SE/DE Ctrl+Shift+7 on Settings",
        gdk::Key::slash,
        16,
        ctrl_shift,
    );
    settle();
    assert!(shell.key_sheet.is_open());
    shell.press_keycode(
        "SE/DE Ctrl+Shift+7 close on Settings",
        gdk::Key::slash,
        16,
        ctrl_shift,
    );
    settle();
    assert!(!shell.key_sheet.is_open());
}

/// Print and write the table; fail when a count moved away from the baseline
/// or grew past what the same task cost in round 1.
fn finish_baseline(measured: &[(&str, Vec<String>)]) {
    assert_eq!(measured.len(), BASELINE.len());
    assert_eq!(measured.len(), ROUND_ONE.len());
    let mut table = String::new();
    table.push_str("# UX baseline — keystrokes per writer task\n\n");
    table.push_str(
        "Measured by `shell/src/gtk_tests.rs` through the real pages and the \
         window's key dispatcher. A later UI round must not need more key \
         presses for the same task; the test asserts these counts.\n\n",
    );
    table.push_str("A chord counts once. Every typed character counts once. ");
    table.push_str("A confirmation dialog counts the keys that reach its button.\n\n");
    table.push_str("Regenerate with `dev/run.sh bash dev/ux-baseline.sh` (Xvfb, no GPU).\n\n");
    table.push_str(
        "The \"Round 1 → round 10\" column is the first screenshot matrix \
         against this round, for every task that existed in round 1. A dash \
         means the task was added by a later round. No task needs more keys \
         than it did in round 1.\n\n",
    );
    table.push_str("| Task | Round 1 → round 10 | Keys pressed | Key sequence |\n");
    table.push_str("|---|---|---:|---|\n");

    println!("\nKeystroke baseline (a chord counts once):\n");
    println!("{:<44} {:>4}  Sequence", "Task", "Keys");
    for (index, (task, sequence)) in measured.iter().enumerate() {
        let expected = BASELINE[index].1;
        assert_eq!(
            sequence.len(),
            expected,
            "{task} needs {} keys, baseline is {expected}; update docs/ux-baseline.md and BASELINE deliberately",
            sequence.len()
        );
        let before = ROUND_ONE[index];
        if let Some(before) = before {
            assert!(
                sequence.len() <= before,
                "{task} needs {} keys, more than round 1's {before}",
                sequence.len()
            );
        }
        println!("{:<44} {:>4}  {}", task, sequence.len(), sequence.join(" "));
        let trend = match before {
            Some(before) => format!("{before} → {}", sequence.len()),
            None => "—".to_owned(),
        };
        table.push_str(&format!(
            "| {task} | {trend} | {} | {} |\n",
            sequence.len(),
            sequence.join(" ")
        ));
    }
    table.push_str(
        "\n<!-- UI round 6 (Files, issue #27): \
         \"Find and open a file by typing\" and \"Move a file into a folder\". -->\n",
    );
    println!();

    // UI round 7 (issue #28): the Settings and first-run rows above were added
    // by that round; later workers keep their own block below this note.
    table.push_str(
        "\n<!-- UI round 7 (issue #28): \"First run to editor with defaults\" and \
         \"Change font size in Settings\" are the Settings and first-run rows. -->\n",
    );
    // Sync and Wi-Fi from the editor (issue #29): the last two rows above.
    table.push_str("\n<!-- Sync and Wi-Fi from the editor (issue #29): the last two rows. -->\n");

    let docs = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("workspace root")
        .join("docs")
        .join("ux-baseline.md");
    if std::fs::read_to_string(&docs).ok().as_deref() != Some(&table) {
        std::fs::write(&docs, table).expect("write docs/ux-baseline.md");
    }
}

fn widget_has_button(widget: &gtk::Widget, label: &str) -> bool {
    // A closed card hides its scrim; the buttons inside it are not on screen.
    if !widget.is_visible() {
        return false;
    }
    if let Some(button) = widget.downcast_ref::<gtk::Button>() {
        if button.label().as_deref() == Some(label) {
            return true;
        }
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if widget_has_button(&widget, label) {
            return true;
        }
        child = widget.next_sibling();
    }
    false
}

fn has_dialog_button(label: &str) -> bool {
    gtk::Window::list_toplevels()
        .iter()
        .filter(|window| window.is_visible())
        .any(|window| widget_has_button(window.upcast_ref(), label))
}

fn widget_has_label(widget: &gtk::Widget, text: &str) -> bool {
    if !widget.is_visible() {
        return false;
    }
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        if label.text() == text {
            return true;
        }
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if widget_has_label(&widget, text) {
            return true;
        }
        child = widget.next_sibling();
    }
    false
}

fn wait_for_dialog_button(label: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !has_dialog_button(label) {
        assert!(
            Instant::now() < deadline,
            "the dialog with {label:?} did not appear"
        );
        glib::MainContext::default().iteration(false);
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn find_list_box(widget: &gtk::Widget) -> Option<gtk::ListBox> {
    if let Some(list) = widget.downcast_ref::<gtk::ListBox>() {
        return Some(list.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(list) = find_list_box(&widget) {
            return Some(list);
        }
        child = widget.next_sibling();
    }
    None
}

fn first_label(widget: &gtk::Widget) -> Option<gtk::Label> {
    if let Some(label) = widget.downcast_ref::<gtk::Label>() {
        return Some(label.clone());
    }
    let mut child = widget.first_child();
    while let Some(widget) = child {
        if let Some(label) = first_label(&widget) {
            return Some(label);
        }
        child = widget.next_sibling();
    }
    None
}

/// Every row in the Files screen's ListBox as `(is_section_header, primary_label_text)`.
fn files_list_rows(page: &gtk::Widget) -> Vec<(bool, String)> {
    let list = find_list_box(page).expect("Files ListBox");
    let mut out = Vec::new();
    let mut child = list.first_child();
    while let Some(widget) = child {
        if let Some(row) = widget.downcast_ref::<gtk::ListBoxRow>() {
            if let Some(label) = first_label(row.upcast_ref()) {
                let is_header = !row.is_selectable()
                    && !row.is_activatable()
                    && label.has_css_class("section-title");
                out.push((is_header, label.text().to_string()));
            }
        }
        child = widget.next_sibling();
    }
    out
}

fn changing_keyboard_in_settings_flushes_document_and_restarts_session() {
    let shell = TestShell::new(&[("Notes.md", "Initial text")], "Notes.md");
    shell.daemon.set_update("none");
    shell.type_text(" and unsaved words");
    assert_eq!(shell.session_restarts.get(), 0);

    // Open Settings via Ctrl+, and jump to Keyboard layout (End, then 5× Up:
    // About, Update, Storage, Time zone, Language, Keyboard).
    shell.press("Ctrl+,", gdk::Key::comma, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(shell.keys.visible(), "settings");
    shell.press("End", gdk::Key::End, gdk::ModifierType::empty());
    for _ in 0..5 {
        shell.press("Up", gdk::Key::Up, gdk::ModifierType::empty());
    }

    // Cycle from US (index 0) to Swedish (index 8): cycling must NOT restart
    // mid-way while the writer is still stepping through layouts.
    for _ in 0..8 {
        shell.press("Right", gdk::Key::Right, gdk::ModifierType::empty());
    }
    settle();
    assert_eq!(shell.settings.borrow().keyboard, "se");
    assert_eq!(Settings::load(&shell.root).keyboard, "se");
    assert_eq!(shell.session_restarts.get(), 0);

    // Pressing Esc saves and flushes the open document and requests a session
    // restart so cage picks up XKB_DEFAULT_LAYOUT=se.
    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    assert_eq!(shell.session_restarts.get(), 1);
    let saved = std::fs::read_to_string(shell.root.join("Notes.md")).expect("flushed document");
    assert_eq!(saved, "Initial text and unsaved words");

    // Pressing Enter on the changed Keyboard row also triggers the reload.
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    assert_eq!(shell.session_restarts.get(), 2);

    // Cycling back to the active session layout ("us") clears the pending reload
    // so Esc returns to the editor without restarting.
    for _ in 0..8 {
        shell.press("Left", gdk::Key::Left, gdk::ModifierType::empty());
    }
    assert_eq!(shell.settings.borrow().keyboard, "us");
    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    assert_eq!(shell.session_restarts.get(), 2);
    assert_eq!(shell.keys.visible(), "editor");
}

fn changing_keyboard_in_first_run_saves_and_restarts_session() {
    let shell = TestShell::new(&[("Notes.md", "")], "Notes.md");
    shell.settings.borrow_mut().first_run_complete = false;
    shell.first_run.start();
    shell.nav.show("first_run");
    settle();
    assert_eq!(shell.keys.visible(), "first_run");

    // Welcome starts on row 3 (Start writing). Two Ups land on row 1 (Keyboard).
    shell.press("Up", gdk::Key::Up, gdk::ModifierType::empty());
    shell.press("Up", gdk::Key::Up, gdk::ModifierType::empty());
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    // Keeping US (index 0) does not restart the session.
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    assert_eq!(shell.session_restarts.get(), 0);
    assert_eq!(shell.settings.borrow().keyboard, "us");

    // Reopen Keyboard (still selected on row 1), move down 8 to Swedish, confirm.
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    for _ in 0..8 {
        shell.press("Down", gdk::Key::Down, gdk::ModifierType::empty());
    }
    shell.press("Enter", gdk::Key::Return, gdk::ModifierType::empty());
    assert_eq!(shell.settings.borrow().keyboard, "se");
    let persisted = Settings::load(&shell.root);
    assert_eq!(persisted.keyboard, "se");
    assert!(!persisted.first_run_complete);
    assert_eq!(shell.session_restarts.get(), 1);
}

/// A modal confirmation card keeps focus until answered: global screen chords
/// cannot leave it orphaned behind another screen. Outside a modal dialog,
/// Ctrl+O opens Files from non-editor screens as well.
fn modal_dialogs_block_global_shortcuts_and_ctrl_o_works_from_other_screens() {
    let ctrl = gdk::ModifierType::CONTROL_MASK;
    let ctrl_shift = ctrl | gdk::ModifierType::SHIFT_MASK;
    let shell = TestShell::new(
        &[("Alpha.md", "# Alpha\n"), ("Beta.md", "# Beta\n")],
        "Alpha.md",
    );

    // Ctrl+O from Settings opens Files directly.
    shell.press("Ctrl+,", gdk::Key::comma, ctrl);
    settle();
    assert_eq!(shell.visible(), "settings");
    shell.press("Ctrl+O", gdk::Key::o, ctrl);
    settle();
    assert_eq!(shell.visible(), "files");

    // Open the Delete confirmation card on Files and press every global chord.
    shell.press("Delete", gdk::Key::Delete, gdk::ModifierType::empty());
    wait_for_dialog_button("Delete");
    for (label, key, state) in [
        ("Ctrl+,", gdk::Key::comma, ctrl),
        ("Ctrl+H", gdk::Key::h, ctrl),
        ("Ctrl+E", gdk::Key::e, ctrl),
        ("Ctrl+Shift+S", gdk::Key::s, ctrl_shift),
        ("Ctrl+K", gdk::Key::k, ctrl),
        ("Ctrl+/", gdk::Key::slash, ctrl),
        ("Ctrl+Shift+R", gdk::Key::r, ctrl_shift),
    ] {
        shell.press(label, key, state);
        assert_eq!(
            shell.visible(),
            "files",
            "{label} must not switch screens while a confirmation dialog is open"
        );
        assert!(
            has_dialog_button("Delete"),
            "{label} must leave the confirmation dialog open"
        );
    }

    // Esc cancels the dialog cleanly.
    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    assert!(!has_dialog_button("Delete"));
    assert_eq!(shell.visible(), "files");
}

/// Issue #115: on QEMU and desktops without a backlight there is no dead
/// Brightness row, and the hardware brightness keys are a quiet no-op that
/// lets the key through.
fn brightness_row_is_absent_without_a_backlight() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::new(&[("Alpha.md", "# Alpha\n")], "Alpha.md");
    shell.daemon.set_update("none");
    assert_eq!(
        shell.keys.handle(gdk::Key::MonBrightnessUp, none),
        glib::Propagation::Proceed
    );
    assert_eq!(
        shell.keys.handle(gdk::Key::MonBrightnessDown, none),
        glib::Propagation::Proceed
    );
    assert_eq!(shell.settings.borrow().brightness, None);
    assert!(shell.fake_backlight.writes().is_empty());

    shell.press("Ctrl+,", gdk::Key::comma, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(shell.visible(), "settings");
    assert!(!shell.has_label("Brightness"));
    assert_eq!(
        text_on_screen(shell.window.upcast_ref(), "Brightness"),
        0,
        "no Brightness row without a backlight"
    );
    assert!(
        shell.has_label("Keyboard layout"),
        "Device still starts at Keyboard layout"
    );
}

/// Issue #115: with a backlight, Settings > Device starts with Brightness,
/// Left/Right steps and persists it, clamps at 5 % and 100 %, Enter does
/// nothing, and the hardware keys work from every screen.
fn brightness_row_and_hardware_keys_work_with_a_backlight() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::with_backlight(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
    );
    shell.daemon.set_update("none");
    shell.settings_page.open_row(SettingRow::Brightness);
    settle();
    assert_eq!(shell.visible(), "settings");
    assert!(shell.has_label("Brightness"));
    assert!(shell.has_label("60%"));
    assert!(shell.has_label("Screen light. Your brightness keys change this from any screen."));
    assert!(shell.has_label("Change"));

    shell.press("Left", gdk::Key::Left, none);
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(55));
    assert_eq!(Settings::load(&shell.root).brightness, Some(55));
    assert_eq!(shell.fake_backlight.percent(), 55);
    assert_eq!(shell.fake_backlight.set_calls(), 1);
    assert_eq!(shell.fake_backlight.writes().last().copied(), Some(550));
    assert!(shell.has_label("55%"));

    shell.press("Right", gdk::Key::Right, none);
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(60));
    assert_eq!(shell.fake_backlight.percent(), 60);
    assert_eq!(shell.fake_backlight.writes().last().copied(), Some(600));
    assert!(shell.has_label("60%"));

    // Enter does nothing on a value row.
    shell.press("Enter", gdk::Key::Return, none);
    settle();
    assert_eq!(shell.visible(), "settings");
    assert_eq!(shell.settings.borrow().brightness, Some(60));

    // Step all the way down to 5 % and up to 100 %, never 0 and never wrapped.
    for _ in 0..20 {
        shell.press("Left", gdk::Key::Left, none);
    }
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(5));
    assert_eq!(shell.fake_backlight.percent(), 5);
    assert_eq!(shell.fake_backlight.raw(), 50);
    assert!(shell.has_label("5%"));
    assert!(!shell.has_label("0%"));
    shell.press("Left", gdk::Key::Left, none);
    assert_eq!(shell.settings.borrow().brightness, Some(5));
    assert_eq!(shell.fake_backlight.percent(), 5);

    for _ in 0..30 {
        shell.press("Right", gdk::Key::Right, none);
    }
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(100));
    assert_eq!(shell.fake_backlight.percent(), 100);
    assert_eq!(shell.fake_backlight.raw(), 1000);
    assert!(shell.has_label("100%"));
    shell.press("Right", gdk::Key::Right, none);
    assert_eq!(shell.settings.borrow().brightness, Some(100));
    assert_eq!(shell.fake_backlight.percent(), 100);

    // Editor: the hardware key changes brightness and never enters the text.
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert_eq!(shell.visible(), "editor");
    let before = contents(&shell.editor.buffer());
    shell.press("MonBrightnessDown", gdk::Key::MonBrightnessDown, none);
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(95));
    assert_eq!(Settings::load(&shell.root).brightness, Some(95));
    assert_eq!(shell.fake_backlight.percent(), 95);
    assert_eq!(contents(&shell.editor.buffer()), before);

    // Files: the same key works there and stays on Files.
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(shell.visible(), "files");
    shell.press("MonBrightnessUp", gdk::Key::MonBrightnessUp, none);
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(100));
    assert_eq!(shell.fake_backlight.percent(), 100);
    assert_eq!(shell.visible(), "files");

    // Settings: the displayed value follows the hardware key live.
    shell.settings_page.open_row(SettingRow::Brightness);
    settle();
    assert!(shell.has_label("100%"));
    shell.press("MonBrightnessDown", gdk::Key::MonBrightnessDown, none);
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(95));
    assert_eq!(shell.fake_backlight.percent(), 95);
    assert_eq!(shell.visible(), "settings");
    assert!(shell.has_label("95%"));
    assert!(!shell.has_label("100%"));
}

/// Issue #115 / D7: brightness keys are handled before overlays, modal
/// dialogs and first run, so they always act and never leak.
fn brightness_keys_work_over_overlays_dialogs_and_first_run() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::with_backlight(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(50, 1000),
    );
    shell.daemon.set_update("none");

    // Command palette: key changes brightness, palette stays open and its
    // filter query is untouched.
    shell.press("Ctrl+K", gdk::Key::k, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(shell.palette.is_open());
    let labels_before = shell.palette.labels();
    shell.press("MonBrightnessUp", gdk::Key::MonBrightnessUp, none);
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(55));
    assert_eq!(shell.fake_backlight.percent(), 55);
    assert!(
        shell.palette.is_open(),
        "brightness key must not close the palette"
    );
    assert_eq!(shell.palette.labels(), labels_before);
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert!(!shell.palette.is_open());

    // Key sheet: also keeps its state while brightness changes.
    shell.press("Ctrl+/", gdk::Key::slash, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(shell.key_sheet.is_open());
    shell.press("MonBrightnessDown", gdk::Key::MonBrightnessDown, none);
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(50));
    assert_eq!(shell.fake_backlight.percent(), 50);
    assert!(shell.key_sheet.is_open());
    shell.press("Esc", gdk::Key::Escape, none);
    settle();
    assert!(!shell.key_sheet.is_open());

    // Modal confirmation dialog on Files: key still works and the dialog
    // stays open.
    shell.press("Ctrl+O", gdk::Key::o, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(shell.visible(), "files");
    shell.press("Delete", gdk::Key::Delete, none);
    wait_for_dialog_button("Delete");
    shell.press("MonBrightnessUp", gdk::Key::MonBrightnessUp, none);
    settle();
    assert_eq!(shell.settings.borrow().brightness, Some(55));
    assert_eq!(shell.fake_backlight.percent(), 55);
    assert_eq!(shell.visible(), "files");
    assert!(has_dialog_button("Delete"), "the dialog stays open");
    shell.press("Esc", gdk::Key::Escape, none);
    assert!(!has_dialog_button("Delete"));

    // First run: the closed flow still lets brightness keys through.
    let first_run = TestShell::with_backlight_and_settings(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(50, 1000),
        Settings {
            first_run_complete: false,
            ..Settings::default()
        },
    );
    first_run.first_run.start();
    first_run.nav.show("first_run");
    settle();
    assert_eq!(first_run.visible(), "first_run");
    first_run.press("MonBrightnessUp", gdk::Key::MonBrightnessUp, none);
    settle();
    assert_eq!(first_run.settings.borrow().brightness, Some(55));
    assert_eq!(first_run.fake_backlight.percent(), 55);
    assert_eq!(first_run.visible(), "first_run");
}

/// Issue #115: startup restores saved brightness (clamping 0 to 5 %), while
/// an unset setting keeps the existing hardware level instead of forcing
/// 100 % brightness.
fn brightness_startup_restores_saved_clamps_zero_and_keeps_hardware_level() {
    // Saved level restored and applied.
    let saved = TestShell::with_backlight_and_settings(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(30, 1000),
        Settings {
            first_run_complete: true,
            brightness: Some(60),
            ..Settings::default()
        },
    );
    assert_eq!(saved.settings.borrow().brightness, Some(60));
    assert_eq!(saved.fake_backlight.percent(), 60);
    assert_eq!(saved.fake_backlight.writes(), vec![600]);

    // A hand-edited 0 cannot black out the screen.
    let zero = TestShell::with_backlight_and_settings(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(30, 1000),
        Settings {
            first_run_complete: true,
            brightness: Some(0),
            ..Settings::default()
        },
    );
    assert_eq!(zero.settings.borrow().brightness, Some(5));
    assert_eq!(zero.fake_backlight.percent(), 5);
    assert_eq!(zero.fake_backlight.writes(), vec![50]);

    // Nothing saved: the hardware level (40 %) stays; no write, no 100 %.
    let kept = TestShell::with_backlight_and_settings(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(40, 1000),
        Settings {
            first_run_complete: true,
            ..Settings::default()
        },
    );
    assert_eq!(kept.settings.borrow().brightness, None);
    assert_eq!(kept.fake_backlight.percent(), 40);
    assert_eq!(kept.fake_backlight.set_calls(), 0);
    assert!(kept.fake_backlight.writes().is_empty());
    kept.daemon.set_update("none");
    kept.settings_page.open_row(SettingRow::Brightness);
    settle();
    assert!(kept.has_label("40%"), "the row shows the hardware level");
    assert_eq!(kept.fake_backlight.set_calls(), 0);
    assert_eq!(Settings::load(&kept.root).brightness, None);

    // Hardware raw 0 with nothing saved is lifted to the 5 % floor.
    let dark = TestShell::with_backlight_and_settings(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::from_raw(0, 1000),
        Settings {
            first_run_complete: true,
            ..Settings::default()
        },
    );
    assert_eq!(dark.fake_backlight.percent(), 5);
    assert_eq!(dark.fake_backlight.writes(), vec![50]);
    assert_eq!(dark.settings.borrow().brightness, None);
}

/// Issue #115: showing the hardware level in Settings while brightness is
/// unset must never make an unrelated change persist a brightness value.
fn brightness_auto_detected_level_is_not_persisted_by_unrelated_changes() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::with_backlight(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(40, 1000),
    );
    shell.daemon.set_update("none");
    shell.settings_page.open_row(SettingRow::Brightness);
    settle();
    assert!(shell.has_label("40%"));
    assert_eq!(shell.settings.borrow().brightness, None);
    assert_eq!(shell.fake_backlight.set_calls(), 0);

    // Change Theme (Automatic -> Light); Settings refreshes and saves.
    shell.settings_page.open_row(SettingRow::Theme);
    settle();
    shell.press("Right", gdk::Key::Right, none);
    settle();
    assert_eq!(shell.settings.borrow().theme, ThemeChoice::Light);
    crate::store::settle().expect("flush settings");
    let json = std::fs::read_to_string(crate::settings::settings_path(&shell.root))
        .expect("settings written by the theme change");
    assert!(
        !json.contains("brightness"),
        "an unrelated change must not persist the hardware level: {json}"
    );
    assert_eq!(Settings::load(&shell.root).brightness, None);
    assert!(shell.fake_backlight.writes().is_empty());
    assert_eq!(shell.fake_backlight.set_calls(), 0);
}

/// Issue #115: at the 5 % and 100 % limits the hardware keys do nothing: no
/// D-Bus write, no settings save, no persisted Some(100) from None. A
/// modifier does not disable the key.
fn brightness_keys_at_limits_are_noops_and_modifiers_still_step() {
    let none = gdk::ModifierType::empty();

    // brightness = None at 100 %: Up must not write or persist.
    let top = TestShell::with_backlight(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(100, 1000),
    );
    top.daemon.set_update("none");
    assert_eq!(top.settings.borrow().brightness, None);
    assert!(top.fake_backlight.writes().is_empty());
    top.press("MonBrightnessUp", gdk::Key::MonBrightnessUp, none);
    settle();
    assert_eq!(top.fake_backlight.set_calls(), 0);
    assert!(top.fake_backlight.writes().is_empty());
    assert_eq!(top.settings.borrow().brightness, None);
    if let Ok(json) = std::fs::read_to_string(crate::settings::settings_path(&top.root)) {
        assert!(!json.contains("brightness"), "{json}");
    }
    assert_eq!(Settings::load(&top.root).brightness, None);

    // brightness = Some(100) at 100 %: startup applies once, Up adds nothing.
    let saved = TestShell::with_backlight_and_settings(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(100, 1000),
        Settings {
            first_run_complete: true,
            brightness: Some(100),
            ..Settings::default()
        },
    );
    saved.daemon.set_update("none");
    let writes_before = saved.fake_backlight.writes();
    let calls_before = saved.fake_backlight.set_calls();
    assert_eq!(calls_before, 1);
    saved.press("MonBrightnessUp", gdk::Key::MonBrightnessUp, none);
    settle();
    assert_eq!(saved.fake_backlight.set_calls(), calls_before);
    assert_eq!(saved.fake_backlight.writes(), writes_before);
    assert_eq!(saved.settings.borrow().brightness, Some(100));

    // None at 5 %: Down adds nothing.
    let bottom = TestShell::with_backlight(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(5, 1000),
    );
    bottom.daemon.set_update("none");
    assert_eq!(bottom.fake_backlight.percent(), 5);
    bottom.press("MonBrightnessDown", gdk::Key::MonBrightnessDown, none);
    settle();
    assert_eq!(bottom.fake_backlight.set_calls(), 0);
    assert!(bottom.fake_backlight.writes().is_empty());
    assert_eq!(bottom.settings.borrow().brightness, None);

    // Shift/Ctrl plus a brightness key still steps cleanly.
    let modified = TestShell::with_backlight(
        &[("Alpha.md", "# Alpha\n")],
        "Alpha.md",
        FakeBacklight::new(40, 1000),
    );
    modified.daemon.set_update("none");
    modified.press(
        "Shift+MonBrightnessUp",
        gdk::Key::MonBrightnessUp,
        gdk::ModifierType::SHIFT_MASK,
    );
    settle();
    assert_eq!(modified.settings.borrow().brightness, Some(45));
    assert_eq!(modified.fake_backlight.percent(), 45);
    modified.press(
        "Ctrl+MonBrightnessDown",
        gdk::Key::MonBrightnessDown,
        gdk::ModifierType::CONTROL_MASK,
    );
    settle();
    assert_eq!(modified.settings.borrow().brightness, Some(40));
    assert_eq!(modified.fake_backlight.percent(), 40);
    assert_eq!(modified.visible(), "editor");
}

fn changing_the_language_changes_the_screens_at_once() {
    let shell = TestShell::new(&[("Notes.md", "one two")], "Notes.md");
    shell.daemon.set_update("none");
    let press = |label: &str, key: gdk::Key| {
        shell.press(label, key, gdk::ModifierType::empty());
        settle();
    };
    shell.press("Ctrl+,", gdk::Key::comma, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(shell.has_label("Settings"));
    // Language is fifth from the end (About, Update, Storage, Time zone,
    // Language).
    press("End", gdk::Key::End);
    for _ in 0..4 {
        press("Up", gdk::Key::Up);
    }
    press("Right", gdk::Key::Right);
    assert_eq!(shell.settings.borrow().language, "Deutsch");
    assert!(shell.has_label("Einstellungen"), "the title");
    assert!(shell.has_label("Ändern"), "a hint word");
    assert!(shell.has_label("Sprache"), "a row");

    // Text built once follows when it is next shown.
    press("Esc", gdk::Key::Escape);
    assert!(shell.editor.bottom_line_text().contains("2 Wörter"));
    shell.press("Ctrl+/", gdk::Key::slash, gdk::ModifierType::CONTROL_MASK);
    settle();
    let sheet = shell.key_sheet.widget.upcast_ref::<gtk::Widget>();
    assert!(widget_has_label(sheet, "Tastenkürzel"));
    assert!(widget_has_label(sheet, "Schreiben"), "a group");
    assert!(widget_has_label(sheet, "Neue Datei"), "a key's word");
    press("Esc", gdk::Key::Escape);

    shell.press("Ctrl+,", gdk::Key::comma, gdk::ModifierType::CONTROL_MASK);
    settle();
    press("Left", gdk::Key::Left);
    assert_eq!(shell.settings.borrow().language, "English");
    assert!(shell.has_label("Settings"));
    assert!(shell.has_label("Change"));
    assert!(!shell.has_label("Einstellungen"));
    press("Esc", gdk::Key::Escape);
    assert!(shell.editor.bottom_line_text().contains("2 words"));
    shell.press("Ctrl+/", gdk::Key::slash, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert!(widget_has_label(
        shell.key_sheet.widget.upcast_ref(),
        "Keyboard shortcuts"
    ));
}

/// Issue #117: on battery the screen dims to 15 % after the configured idle
/// delay without changing settings.brightness; a waking key from Dimmed
/// restores brightness and passes through to type normally.
fn idle_dims_and_wakes_with_key_passthrough_on_battery() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::with_backlight(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
    );
    shell.daemon.set_update("none");
    shell.emit_battery(55, false, true);
    shell.set_idle_config(80, 5_000);
    assert_eq!(shell.editor.idle.phase(), IdlePhase::Active);
    pump(|| shell.editor.idle.phase() == IdlePhase::Dimmed);
    assert_eq!(shell.fake_backlight.percent(), 15);
    assert_eq!(shell.fake_backlight.raw(), 150);
    assert_eq!(shell.editor.idle.restore_percent(), Some(60));
    assert_eq!(shell.settings.borrow().brightness, None);
    if let Ok(json) = std::fs::read_to_string(crate::settings::settings_path(&shell.root)) {
        assert!(!json.contains("brightness"), "{json}");
    }
    let before = contents(&shell.editor.buffer());
    let prop = shell.keys.handle(gdk::Key::a, none);
    assert_eq!(
        prop,
        glib::Propagation::Proceed,
        "a dimmed key must type normally"
    );
    if prop == glib::Propagation::Proceed {
        shell.editor.buffer().insert_at_cursor("a");
    }
    assert_eq!(shell.editor.idle.phase(), IdlePhase::Active);
    assert_eq!(shell.fake_backlight.percent(), 60);
    assert_eq!(contents(&shell.editor.buffer()), format!("{before}a"));
    assert_eq!(shell.settings.borrow().brightness, None);

    // A saved brightness is restored exactly and never rewritten by sleep/wake.
    let saved = TestShell::with_backlight_and_settings(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(30, 1000),
        Settings {
            first_run_complete: true,
            brightness: Some(70),
            ..Settings::default()
        },
    );
    saved.daemon.set_update("none");
    saved.emit_battery(55, false, true);
    saved.set_idle_config(80, 5_000);
    pump(|| saved.editor.idle.phase() == IdlePhase::Dimmed);
    assert_eq!(saved.fake_backlight.percent(), 15);
    assert_eq!(saved.settings.borrow().brightness, Some(70));
    let prop = saved.keys.handle(gdk::Key::b, none);
    assert_eq!(prop, glib::Propagation::Proceed);
    assert_eq!(saved.editor.idle.phase(), IdlePhase::Active);
    assert_eq!(saved.fake_backlight.percent(), 70);
    assert_eq!(saved.settings.borrow().brightness, Some(70));
}

/// Issue #117: after the off delay the open document is flushed, the panel
/// gets raw 0 (blanked) plus the black veil, and the first waking key is
/// consumed: neither Backspace nor a letter alters the text.
fn idle_off_flushes_blanks_veils_and_consumes_the_wake_key() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::with_backlight(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
    );
    shell.daemon.set_update("none");
    shell.emit_battery(55, false, true);
    shell.set_idle_config(60, 180);
    let buffer = shell.editor.buffer();
    shell.press("x", gdk::Key::x, none);
    buffer.insert_at_cursor("x");
    assert_eq!(contents(&buffer), "Hellox");
    pump(|| shell.editor.idle.phase() == IdlePhase::Off);
    // Flush happened before blank/veil: the Markdown file already has the edit.
    assert_eq!(
        std::fs::read_to_string(shell.root.join("Alpha.md")).unwrap(),
        "Hellox"
    );
    assert_eq!(shell.fake_backlight.raw(), 0);
    assert!(shell.fake_backlight.blanked());
    assert!(shell.editor.idle.veil_visible());
    assert_eq!(shell.settings.borrow().brightness, None);
    assert_eq!(shell.editor.idle.restore_percent(), Some(60));

    // Backspace from Off only wakes the screen.
    let prop = shell.keys.handle(gdk::Key::BackSpace, none);
    assert_eq!(prop, glib::Propagation::Stop);
    if prop == glib::Propagation::Proceed {
        return;
    }
    assert_eq!(contents(&buffer), "Hellox");
    assert_eq!(shell.editor.idle.phase(), IdlePhase::Active);
    assert_eq!(shell.fake_backlight.percent(), 60);
    assert!(!shell.fake_backlight.blanked());
    assert!(!shell.editor.idle.veil_visible());

    // Let it turn off again, then a letter from Off only wakes the screen too.
    pump(|| shell.editor.idle.phase() == IdlePhase::Off);
    assert!(shell.editor.idle.veil_visible());
    let prop = shell.keys.handle(gdk::Key::a, none);
    assert_eq!(prop, glib::Propagation::Stop);
    if prop == glib::Propagation::Proceed {
        return;
    }
    assert_eq!(
        contents(&buffer),
        "Hellox",
        "the waking key must not insert stray text"
    );
    assert_eq!(shell.editor.idle.phase(), IdlePhase::Active);
    assert_eq!(shell.fake_backlight.percent(), 60);
    assert!(!shell.editor.idle.veil_visible());
}

/// Issue #117: plugged in and no-battery machines never dim; plugging the
/// charger into an Off or Dimmed laptop wakes it immediately.
fn idle_never_acts_plugged_in_or_without_a_battery_and_charger_wakes() {
    for (percent, charging, present) in [(55, true, true), (0, false, false)] {
        let shell = TestShell::with_backlight(
            &[("Alpha.md", "Hello")],
            "Alpha.md",
            FakeBacklight::new(50, 1000),
        );
        shell.daemon.set_update("none");
        shell.emit_battery(percent, charging, present);
        shell.set_idle_config(50, 100);
        wait_for(Duration::from_millis(220));
        assert_eq!(
            shell.editor.idle.phase(),
            IdlePhase::Active,
            "battery {percent} charging {charging} present {present} must never idle off"
        );
        assert_eq!(shell.fake_backlight.percent(), 50);
        assert_eq!(shell.fake_backlight.raw(), 500);
        assert!(shell.fake_backlight.writes().is_empty());
        assert!(!shell.editor.idle.veil_visible());
    }

    // Charging wakes from Off immediately and restores the exact level.
    let off = TestShell::with_backlight(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
    );
    off.daemon.set_update("none");
    off.emit_battery(55, false, true);
    off.set_idle_config(50, 100);
    pump(|| off.editor.idle.phase() == IdlePhase::Off);
    assert!(off.editor.idle.veil_visible());
    assert_eq!(off.fake_backlight.raw(), 0);
    off.emit_battery(55, true, true);
    pump(|| off.editor.idle.phase() == IdlePhase::Active);
    assert_eq!(off.fake_backlight.percent(), 60);
    assert!(!off.fake_backlight.blanked());
    assert!(!off.editor.idle.veil_visible());

    // Charging wakes from Dimmed immediately too.
    let dim = TestShell::with_backlight(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
    );
    dim.daemon.set_update("none");
    dim.emit_battery(55, false, true);
    dim.set_idle_config(50, 5_000);
    pump(|| dim.editor.idle.phase() == IdlePhase::Dimmed);
    assert_eq!(dim.fake_backlight.percent(), 15);
    dim.emit_battery(55, true, true);
    pump(|| dim.editor.idle.phase() == IdlePhase::Active);
    assert_eq!(dim.fake_backlight.percent(), 60);
    assert!(!dim.editor.idle.veil_visible());
}

/// Issue #117: a hardware brightness key while Dimmed wakes to the original
/// level first and then steps from that level; while Off it only wakes and is
/// consumed (never stepping from dark).
fn idle_brightness_keys_restore_then_step_or_are_consumed_off() {
    let none = gdk::ModifierType::empty();
    let dim = TestShell::with_backlight(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
    );
    dim.daemon.set_update("none");
    dim.emit_battery(55, false, true);
    dim.set_idle_config(60, 5_000);
    pump(|| dim.editor.idle.phase() == IdlePhase::Dimmed);
    assert_eq!(dim.fake_backlight.percent(), 15);
    assert_eq!(dim.settings.borrow().brightness, None);
    dim.press("MonBrightnessUp", gdk::Key::MonBrightnessUp, none);
    assert_eq!(dim.editor.idle.phase(), IdlePhase::Active);
    assert_eq!(
        dim.settings.borrow().brightness,
        Some(65),
        "stepping must start from the restored 60 %, not the dimmed 15 %"
    );
    assert_eq!(dim.fake_backlight.percent(), 65);
    assert_eq!(dim.fake_backlight.writes().last().copied(), Some(650));

    let off = TestShell::with_backlight_and_settings(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
        Settings {
            first_run_complete: true,
            brightness: Some(60),
            ..Settings::default()
        },
    );
    off.daemon.set_update("none");
    off.emit_battery(55, false, true);
    off.set_idle_config(60, 120);
    pump(|| off.editor.idle.phase() == IdlePhase::Off);
    assert_eq!(off.fake_backlight.raw(), 0);
    let prop = off.keys.handle(gdk::Key::MonBrightnessUp, none);
    assert_eq!(
        prop,
        glib::Propagation::Stop,
        "a brightness key from Off wakes only and is consumed"
    );
    assert_eq!(off.editor.idle.phase(), IdlePhase::Active);
    assert_eq!(off.settings.borrow().brightness, Some(60));
    assert_eq!(off.fake_backlight.percent(), 60);
    assert_eq!(
        off.fake_backlight.writes().last().copied(),
        Some(600),
        "the wake restored 60 %, not 65 % or 5 %"
    );
}

/// Issue #117 review fix: a Settings refresh while the screen is dimmed used
/// to cache the dimmed 15 % level, so a later Right/Left saved the wrong
/// brightness. The step must start from the restored writer level.
fn idle_dimmed_settings_brightness_step_starts_from_restored_level() {
    let none = gdk::ModifierType::empty();
    let shell = TestShell::with_backlight(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
    );
    shell.daemon.set_update("none");
    shell.settings_page.open_row(SettingRow::Brightness);
    settle();
    assert_eq!(shell.visible(), "settings");
    shell.emit_battery(55, false, true);
    shell.set_idle_config(1_000, 5_000);
    pump(|| shell.editor.idle.phase() == IdlePhase::Dimmed);
    assert_eq!(shell.fake_backlight.percent(), 15);
    // A storage probe or update refresh can call refresh() while dimmed.
    shell.settings_page.refresh();
    settle();
    assert!(
        shell.has_label("60%"),
        "the row still shows the writer level"
    );
    // Right wakes from Dim and then steps from the restored 60 % to 65 %.
    shell.press("Right", gdk::Key::Right, none);
    settle();
    assert_eq!(shell.editor.idle.phase(), IdlePhase::Active);
    assert_eq!(shell.fake_backlight.percent(), 65);
    assert_eq!(shell.settings.borrow().brightness, Some(65));
    assert_eq!(Settings::load(&shell.root).brightness, Some(65));
}

/// Issue #117: resuming from suspend (`DaemonEvent::Wake`) wakes from screen
/// off, restores brightness and restarts the idle timer.
fn idle_suspend_resume_wakes_from_off() {
    let shell = TestShell::with_backlight(
        &[("Alpha.md", "Hello")],
        "Alpha.md",
        FakeBacklight::new(60, 1000),
    );
    shell.daemon.set_update("none");
    shell.emit_battery(55, false, true);
    shell.set_idle_config(50, 100);
    pump(|| shell.editor.idle.phase() == IdlePhase::Off);
    assert!(shell.editor.idle.veil_visible());
    assert_eq!(shell.fake_backlight.raw(), 0);
    shell.daemon.emit(DaemonEvent::Wake);
    pump(|| shell.editor.idle.phase() == IdlePhase::Active && !shell.editor.idle.veil_visible());
    assert_eq!(shell.fake_backlight.percent(), 60);
    assert!(!shell.fake_backlight.blanked());
    assert_eq!(shell.settings.borrow().brightness, None);
}

/// Issue #117 wakeup fixes: the editor has no clock timer with the default
/// clock off, enables one only while the clock is on and mapped, and Export's
/// 2 s drive poll runs only while Export is mapped on Configure.
fn idle_removed_timers_only_run_when_needed() {
    let shell = TestShell::new(&[("Alpha.md", "Hello")], "Alpha.md");
    shell.daemon.set_update("none");
    assert!(!shell.editor.clock_timer_active());
    assert!(!shell.export.drive_poll_active());

    shell.settings.borrow_mut().clock = true;
    shell.editor.reapply_style();
    settle();
    assert!(
        shell.editor.clock_timer_active(),
        "the clock arms one shot for the next minute only when enabled"
    );
    shell.settings.borrow_mut().clock = false;
    shell.editor.reapply_style();
    settle();
    assert!(
        !shell.editor.clock_timer_active(),
        "turning the clock off cancels its timer"
    );

    shell.press("Ctrl+E", gdk::Key::e, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(shell.visible(), "export");
    assert!(
        shell.export.drive_poll_active(),
        "Export polls drives only while mapped on Configure"
    );
    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    settle();
    assert_eq!(shell.visible(), "editor");
    assert!(
        !shell.export.drive_poll_active(),
        "leaving Export cancels the drive poll"
    );

    // Naming is one-shot after an edit in an untitled file, not a 1 s timer.
    assert!(!shell.editor.naming_timer_active());
    shell.press("Ctrl+N", gdk::Key::n, gdk::ModifierType::CONTROL_MASK);
    settle();
    assert_eq!(
        shell.editor.current_rel().as_deref(),
        Some(Path::new("Untitled.md"))
    );
    assert!(!shell.editor.naming_timer_active());
    shell.editor.buffer().insert_at_cursor("Title");
    assert!(
        shell.editor.naming_timer_active(),
        "an edit schedules one naming timeout"
    );
    shell.press(
        "Ctrl+Shift+R",
        gdk::Key::r,
        gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::SHIFT_MASK,
    );
    settle();
    assert!(
        !shell.editor.naming_timer_active(),
        "the open rename card cancels the naming timeout"
    );
    shell.press("Esc", gdk::Key::Escape, gdk::ModifierType::empty());
    settle();
}
