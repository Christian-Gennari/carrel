//! The screens of the installer and of recovery (`carrel-setup`).
//!
//! `/usr/lib/carrel/installer` and `/usr/lib/carrel/recovery` do the work and
//! hold every safety check. This program only draws their questions, in the
//! same look as the rest of Carrel: one request per line on standard input,
//! one answer per line on standard output. The scripts fall back to plain text
//! screens when this program cannot start or stops, so nothing here may be the
//! only place where something is decided.
//!
//! A line is a list of fields separated by tabs. In a field, `\n` is a line
//! break and `\\` a backslash. Requests:
//!
//! ```text
//! menu      TITLE  TEXT  ESC-WORD  (KEY  NAME  VALUE  NOTE)...
//! message   TITLE  TEXT  ACTION
//! confirm   TITLE  TEXT  ACTION
//! word      TITLE  TEXT  WORD
//! busy      TITLE  TEXT
//! progress  PERCENT
//! ```
//!
//! `menu`, `message`, `confirm` and `word` are answered with `ok<TAB>VALUE` or
//! `cancel`; the others have no answer. `ready` is sent once, when the first
//! frame is on the screen.

use std::cell::{Cell, RefCell};
use std::io::{BufRead, Write};
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};

use crate::settings::{Settings, Theme};
use crate::theme;
use crate::ui;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Choice {
    pub key: String,
    pub name: String,
    pub value: String,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Menu {
        title: String,
        text: String,
        /// The hint for Esc: "back", or "shut_down" on a first screen.
        leave: String,
        choices: Vec<Choice>,
    },
    Message {
        title: String,
        text: String,
        action: String,
    },
    Confirm {
        title: String,
        text: String,
        action: String,
    },
    Word {
        title: String,
        text: String,
        word: String,
    },
    Busy {
        title: String,
        text: String,
    },
    Progress(u8),
}

fn unescape(field: &str) -> String {
    let mut out = String::with_capacity(field.len());
    let mut chars = field.chars();
    while let Some(char) = chars.next() {
        if char != '\\' {
            out.push(char);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some(other) => out.push(other),
            None => out.push('\\'),
        }
    }
    out
}

impl Request {
    /// One request line, or nothing when it is not a request.
    pub fn parse(line: &str) -> Option<Self> {
        let mut fields = line.trim_end_matches('\n').split('\t').map(unescape);
        let kind = fields.next()?;
        if kind == "progress" {
            let percent: u8 = fields.next()?.trim().parse().ok()?;
            return Some(Self::Progress(percent.min(100)));
        }
        let title = fields.next()?;
        let text = fields.next()?;
        match kind.as_str() {
            "menu" => {
                let leave = fields.next()?;
                let mut choices = Vec::new();
                while let Some(key) = fields.next() {
                    choices.push(Choice {
                        key,
                        name: fields.next()?,
                        value: fields.next().unwrap_or_default(),
                        note: fields.next().unwrap_or_default(),
                    });
                }
                (!choices.is_empty()).then_some(Self::Menu {
                    title,
                    text,
                    leave,
                    choices,
                })
            }
            "message" => Some(Self::Message {
                title,
                text,
                action: fields.next()?,
            }),
            "confirm" => Some(Self::Confirm {
                title,
                text,
                action: fields.next()?,
            }),
            "word" => Some(Self::Word {
                title,
                text,
                word: fields.next()?,
            }),
            "busy" => Some(Self::Busy { title, text }),
            _ => None,
        }
    }
}

/// The word is typed before a keyboard is chosen, so the layout is still the
/// US one. On a French keyboard the A key then gives a Q; the word to type
/// decides, not the layout.
fn typed_for(word: &str, typed: &str) -> String {
    typed
        .chars()
        .map(|char| match char {
            'Q' if !word.contains('Q') => 'A',
            'q' if !word.contains('q') => 'a',
            other => other,
        })
        .collect()
}

fn send(line: &str) {
    let mut out = std::io::stdout().lock();
    // A closed pipe means the script is gone; the reader then ends too.
    let _ = writeln!(out, "{line}").and_then(|()| out.flush());
}

const MENU_BACK: [(&str, &str); 3] = [
    ("Enter", "hint.choose"),
    ("↑ ↓", "hint.move"),
    ("Esc", "hint.back"),
];
const MENU_SHUT_DOWN: [(&str, &str); 3] = [
    ("Enter", "hint.choose"),
    ("↑ ↓", "hint.move"),
    ("Esc", "palette.shut_down"),
];
const CONFIRM: [(&str, &str); 2] = [("Enter", "hint.choose"), ("Esc", "hint.back")];
const MESSAGE: [(&str, &str); 1] = [("Enter", "hint.choose")];

pub struct SetupPage {
    pub widget: gtk::Overlay,
    screen: Rc<ui::Screen>,
    text: gtk::Label,
    entry: gtk::Entry,
    problem: gtk::Label,
    progress: gtk::ProgressBar,
    list: gtk::ListBox,
    scroller: gtk::ScrolledWindow,
    /// The request that waits for an answer. Keys do nothing without one, so
    /// a key pressed twice never answers the next question.
    open: RefCell<Option<Request>>,
    selected: Cell<usize>,
    answer: Box<dyn Fn(&str)>,
}

impl SetupPage {
    pub fn new(answer: impl Fn(&str) + 'static) -> Rc<Self> {
        let screen = ui::Screen::new("");
        screen.content.set_margin_top(18);
        screen.content.set_spacing(22);

        let text = gtk::Label::new(None);
        text.set_xalign(0.0);
        text.set_wrap(true);
        // A long sentence wraps instead of widening the column.
        text.set_max_width_chars(64);
        text.add_css_class("setup-text");

        let entry = gtk::Entry::new();
        entry.set_max_length(16);
        entry.set_halign(gtk::Align::Start);
        entry.set_width_chars(16);
        let problem = gtk::Label::new(None);
        problem.set_xalign(0.0);
        problem.add_css_class("state-detail");

        let progress = gtk::ProgressBar::new();
        progress.add_css_class("setup-progress");

        let list = ui::list();
        let scroller = ui::scroller(&list);
        let rows = ui::fade_top(&scroller);

        screen.content.append(&text);
        screen.content.append(&entry);
        screen.content.append(&problem);
        screen.content.append(&progress);
        screen.content.append(&rows);

        let page = Rc::new(Self {
            widget: screen.root.clone(),
            screen,
            text,
            entry,
            problem,
            progress,
            list,
            scroller,
            open: RefCell::new(None),
            selected: Cell::new(0),
            answer: Box::new(answer),
        });
        page.clear();
        page.install();
        page
    }

    fn install(self: &Rc<Self>) {
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
            Some(page) => page.handle_key(key),
            None => glib::Propagation::Proceed,
        });
        self.widget.add_controller(keys);

        let weak = Rc::downgrade(self);
        self.list.connect_row_activated(move |_, row| {
            if let Some(page) = weak.upgrade() {
                page.selected.set(row.index().max(0) as usize);
                page.accept();
            }
        });

        let weak = Rc::downgrade(self);
        self.entry.connect_changed(move |entry| {
            let Some(page) = weak.upgrade() else {
                return;
            };
            page.problem.set_visible(false);
            let word = match &*page.open.borrow() {
                Some(Request::Word { word, .. }) => word.clone(),
                _ => return,
            };
            let typed = entry.text();
            let wanted = typed_for(&word, &typed);
            if wanted != typed.as_str() {
                let entry = entry.clone();
                // An entry may not be changed inside its own change signal.
                glib::idle_add_local_once(move || {
                    let position = entry.position();
                    entry.set_text(&typed_for(&word, &entry.text()));
                    entry.set_position(position);
                });
            }
        });
    }

    fn clear(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        self.selected.set(0);
        self.entry.set_visible(false);
        self.problem.set_visible(false);
        self.progress.set_visible(false);
        self.scroller.set_visible(false);
    }

    fn head(&self, title: &str, text: &str) {
        self.screen.set_title(title);
        self.text.set_text(text);
        self.text.set_visible(!text.is_empty());
    }

    fn rows(&self, rows: &[gtk::ListBoxRow]) {
        for row in rows {
            self.list.append(row);
        }
        self.scroller.set_visible(true);
        ui::select(&self.list, 0);
        self.screen.focus_page();
    }

    pub fn show(&self, request: Request) {
        if let Request::Progress(percent) = request {
            self.progress.set_visible(true);
            self.progress.set_fraction(f64::from(percent) / 100.0);
            return;
        }
        self.clear();
        match &request {
            Request::Menu {
                title,
                text,
                leave,
                choices,
            } => {
                self.head(title, text);
                self.screen.set_hints(if leave == "shut_down" {
                    &MENU_SHUT_DOWN
                } else {
                    &MENU_BACK
                });
                let rows: Vec<_> = choices
                    .iter()
                    .map(|choice| ui::value_row(&choice.name, &choice.value, &choice.note))
                    .collect();
                self.rows(&rows);
            }
            Request::Message {
                title,
                text,
                action,
            }
            | Request::Confirm {
                title,
                text,
                action,
            } => {
                self.head(title, text);
                self.screen
                    .set_hints(if matches!(request, Request::Confirm { .. }) {
                        &CONFIRM
                    } else {
                        &MESSAGE
                    });
                self.rows(&[ui::primary_row(action)]);
            }
            Request::Word { title, text, .. } => {
                self.head(title, text);
                self.screen.set_hints(&CONFIRM);
                self.entry.set_text("");
                self.entry.set_visible(true);
                self.entry.grab_focus();
            }
            Request::Busy { title, text } => {
                self.head(title, text);
                self.screen.set_hints(&[]);
            }
            Request::Progress(_) => {}
        }
        let waits = !matches!(request, Request::Busy { .. });
        *self.open.borrow_mut() = waits.then_some(request);
    }

    fn reply(&self, line: &str) {
        self.open.borrow_mut().take();
        (self.answer)(line);
    }

    fn accept(&self) {
        let open = self.open.borrow().clone();
        match open {
            Some(Request::Menu { choices, .. }) => {
                if let Some(choice) = choices.get(self.selected.get()) {
                    self.reply(&format!("ok\t{}", choice.key));
                }
            }
            Some(Request::Message { .. } | Request::Confirm { .. }) => self.reply("ok\t"),
            Some(Request::Word { word, .. }) => {
                if typed_for(&word, &self.entry.text()) == word {
                    self.reply(&format!("ok\t{word}"));
                } else {
                    self.problem
                        .set_text(&format!("Type {word} in capital letters to continue."));
                    self.problem.set_visible(true);
                }
            }
            _ => {}
        }
    }

    pub fn handle_key(&self, key: gdk::Key) -> glib::Propagation {
        let (count, leaves) = match &*self.open.borrow() {
            Some(Request::Menu { choices, .. }) => (choices.len(), true),
            Some(Request::Confirm { .. } | Request::Word { .. }) => (1, true),
            Some(Request::Message { .. }) => (1, false),
            _ => return glib::Propagation::Stop,
        };
        let move_to = |index: usize| {
            self.selected.set(index);
            ui::select(&self.list, index);
            if let Some(row) = self.list.row_at_index(index as i32) {
                ui::scroll_to_row(&self.scroller, &self.list, &row);
            }
        };
        let now = self.selected.get();
        match key {
            gdk::Key::Return | gdk::Key::KP_Enter => self.accept(),
            gdk::Key::Escape if leaves => self.reply("cancel"),
            gdk::Key::Down if self.scroller.is_visible() => move_to((now + 1) % count),
            gdk::Key::Up if self.scroller.is_visible() => move_to((now + count - 1) % count),
            _ if WidgetExt::is_visible(&self.entry) => return glib::Propagation::Proceed,
            _ => {}
        }
        glib::Propagation::Stop
    }
}

pub fn run(application: &gtk::Application) {
    let settings = Settings {
        theme: Theme::Light.into(),
        ..Settings::default()
    };
    let provider = gtk::CssProvider::new();
    if let Some(display) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(
            &display,
            &provider,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
    }
    theme::apply(&provider, &settings);
    if let Some(gtk_settings) = gtk::Settings::default() {
        gtk_settings.set_gtk_cursor_blink(false);
        gtk_settings.set_gtk_enable_animations(false);
        gtk_settings.set_gtk_enable_event_sounds(false);
    }

    let window = gtk::ApplicationWindow::builder()
        .application(application)
        .title("Carrel")
        .default_width(1280)
        .default_height(800)
        .decorated(false)
        .build();
    if let Some((width, height)) = std::env::var("CARREL_WINDOW_SIZE").ok().and_then(|size| {
        let (width, height) = size.split_once('x')?;
        Some((width.parse().ok()?, height.parse().ok()?))
    }) {
        window.set_default_size(width, height);
    }
    let page = SetupPage::new(send);
    window.set_child(Some(&page.widget));
    ui::rest_pointer(&window);

    let (sender, receiver) = async_channel::unbounded::<Request>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match Request::parse(&line) {
                Some(request) => {
                    if sender.send_blocking(request).is_err() {
                        break;
                    }
                }
                None => eprintln!("carrel-setup: not a request: {line}"),
            }
        }
    });
    let app = application.clone();
    glib::spawn_future_local(async move {
        while let Ok(request) = receiver.recv().await {
            page.show(request);
        }
        // The script closed its end: it is done.
        app.quit();
    });

    // The script waits for this line and shows text screens without it, so it
    // is sent only when frames really reach the screen.
    let frames = Cell::new(0);
    window.add_tick_callback(move |_, _| {
        frames.set(frames.get() + 1);
        if frames.get() < 3 {
            return glib::ControlFlow::Continue;
        }
        send("ready");
        glib::ControlFlow::Break
    });
    window.present();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_menu_line_has_four_fields_for_each_choice() {
        let request = Request::parse(
            "menu\tCarrel\t\tshut_down\tstart\tStart Carrel\t\tRuns from this drive.\tsda\tDisk\t500 GB\t",
        );
        let Some(Request::Menu { leave, choices, .. }) = request else {
            panic!("not a menu");
        };
        assert_eq!(leave, "shut_down");
        assert_eq!(choices.len(), 2);
        assert_eq!(choices[0].note, "Runs from this drive.");
        assert_eq!(choices[1].value, "500 GB");
    }

    #[test]
    fn fields_keep_line_breaks_and_backslashes() {
        assert_eq!(
            Request::parse(r"busy	Copying	One\nTwo \\ three"),
            Some(Request::Busy {
                title: "Copying".into(),
                text: "One\nTwo \\ three".into(),
            })
        );
    }

    #[test]
    fn a_broken_line_is_not_a_request() {
        for line in [
            "",
            "menu",
            "menu\tTitle\tText\tback",
            "progress\tx",
            "run\ta\tb",
        ] {
            assert_eq!(Request::parse(line), None, "{line:?}");
        }
        assert_eq!(
            Request::parse("progress\t250"),
            Some(Request::Progress(100))
        );
    }

    #[test]
    fn the_word_can_be_typed_on_a_french_keyboard() {
        assert_eq!(typed_for("ERASE", "ERQSE"), "ERASE");
        assert_eq!(typed_for("ERASE", "erase"), "erase");
        assert_eq!(typed_for("QUIT", "QUIT"), "QUIT");
    }
}
