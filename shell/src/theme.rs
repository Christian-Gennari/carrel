//! Themes and the single CSS provider shared by every screen.
//!
//! Six palettes, straight from `spec/03-ui.md`: the five Nostos themes (Light,
//! Sepia, Mist, Writer's Study, Dark) so the two products feel like one
//! ecosystem, plus a High contrast theme. Each one names its paper, ink,
//! accent and border; dim text and the other quiet shades are mixed from them,
//! so there is no second accent and no pure black.

use gtk::CssProvider;
use gtk::{gdk, glib};

use std::time::Duration;

use crate::settings::{Settings, Theme, DAY_END_HOUR, DAY_START_HOUR};
use crate::time;

/// The one type scale for the whole interface, in pixels. Rows follow the
/// editor's body size (spec/03-ui.md: 21 px default), a step under it and
/// never under 16, so a writer who needs larger text gets it everywhere. Nothing on screen is smaller
/// than a hint; the hint is the floor.
pub const TITLE_PX: u32 = 34;
pub const SECTION_PX: u32 = 14;
pub const CARD_NAME_PX: u32 = 15;
pub const STEP_PX: u32 = 23;
pub const SECONDARY_PX: u32 = 15;
pub const HINT_PX: u32 = 13;
pub const PREVIEW_PX: u32 = 16;
pub const MIN_ROW_PX: u32 = 16;
pub const BOTTOM_LINE_PX: u32 = 13;
pub const BUTTON_PX: u32 = 15;

/// The interface has its own voice: one quiet sans for every row, value and
/// hint, and the book serif for titles. The writer's font choice is for the
/// page they write on, so a Mono page does not turn the whole device into a
/// terminal.
pub const UI_FAMILY: &str = "\"Inter\", \"DejaVu Sans\", sans-serif";
pub const TITLE_FAMILY: &str = "\"Source Serif 4\", \"Source Serif Pro\", \"DejaVu Serif\", serif";

/// Corners, in pixels: floating cards, then rows, fields and buttons.
pub const CARD_RADIUS: u32 = 10;
pub const ROW_RADIUS: u32 = 4;

/// The colours a theme names out loud. The rest is mixed from them.
#[derive(Clone, Copy)]
pub struct Palette {
    pub background: &'static str,
    pub text: &'static str,
    pub accent: &'static str,
    pub danger: &'static str,
    /// The hairline between surfaces, from the theme's own border token.
    pub border: &'static str,
    /// High contrast cannot show a selected row as a 20 % tint: the row would
    /// be a whisper on white. It uses the accent itself and the paper's own
    /// light on it, so selection is unmistakable in the one theme whose job
    /// is exactly that.
    pub strong_selection: bool,
}

impl Palette {
    /// Light: Nostos Light's obsidian ink and forest accent on a warm paper. A
    /// full screen of pure white glares; this is a page under a lamp.
    pub fn light() -> Self {
        Self {
            background: "#FBFAF7",
            text: "#1C1D1F",
            accent: "#293E32",
            danger: "#B3261E",
            border: "#E8E5DE",
            strong_selection: false,
        }
    }

    /// Nostos Sepia: parchment paper, brown-black ink, the same forest accent.
    pub fn sepia() -> Self {
        Self {
            background: "#FBF4E5",
            text: "#2B2118",
            accent: "#293E32",
            danger: "#A8372A",
            border: "#E6DFD3",
            strong_selection: false,
        }
    }

    /// Nostos Mist: cool grey paper with slate-blue ink and accent.
    pub fn mist() -> Self {
        Self {
            background: "#1E2026",
            text: "#C8CCD4",
            accent: "#8494B0",
            danger: "#E39A9A",
            border: "#33363D",
            strong_selection: false,
        }
    }

    /// Nostos Writer's Study: a dark room, warm paper and an amber accent.
    pub fn study() -> Self {
        Self {
            background: "#1A1814",
            text: "#E4D5BF",
            accent: "#C9953E",
            danger: "#E3A08A",
            border: "#3A342C",
            strong_selection: false,
        }
    }

    /// Nostos Dark: near-black paper with silver ink and a mint accent.
    pub fn dark() -> Self {
        Self {
            background: "#121318",
            text: "#F0F1F4",
            accent: "#8FBFAE",
            danger: "#FFB4AB",
            border: "#2A2D37",
            strong_selection: false,
        }
    }

    /// High contrast: near-black on white, a strong blue accent and visible
    /// control edges. Body text is 18.9:1, dim text 5.9:1.
    pub fn high_contrast() -> Self {
        Self {
            background: "#FFFFFF",
            text: "#111111",
            accent: "#0043CE",
            danger: "#B00020",
            border: "#767676",
            strong_selection: true,
        }
    }

    pub fn of(theme: Theme) -> Self {
        match theme {
            Theme::Light => Self::light(),
            Theme::Sepia => Self::sepia(),
            Theme::Mist => Self::mist(),
            Theme::Study => Self::study(),
            Theme::Dark => Self::dark(),
            Theme::HighContrast => Self::high_contrast(),
        }
    }

    /// Markdown syntax and other quiet text: the ink stepped toward the paper
    /// until it clears the 4.5:1 text minimum (WCAG AA), with a little margin
    /// so rounding never leaves it on the floor. 55 % where the paper allows
    /// it, a little more on light paper.
    pub fn dim(&self) -> String {
        let mut alpha = 0.55;
        let mut colour = blend(self.text, self.background, alpha);
        while contrast_ratio(&colour, self.background) < DIM_CONTRAST_TARGET && alpha < 1.0 {
            alpha += 0.01;
            colour = blend(self.text, self.background, alpha);
        }
        colour
    }

    /// Secondary interface text: the bottom line, hints, values.
    pub fn muted(&self) -> String {
        blend(self.text, self.background, 0.72)
    }

    /// A quiet raised surface for entries and buttons. Neutral, not accent:
    /// the accent belongs to the caret, the selection and the hairline only.
    pub fn surface(&self) -> String {
        blend(self.text, self.background, 0.06)
    }

    /// A sheet of paper lying on the page: the small pages on "Your writing".
    /// A little lighter than the page it lies on, in every theme.
    pub fn sheet(&self) -> String {
        if self.is_dark() {
            blend(self.text, self.background, 0.055)
        } else {
            blend("#FFFFFF", self.background, 0.75)
        }
    }

    /// The edge of that sheet: seen, and nothing more.
    pub fn sheet_edge(&self) -> String {
        if self.strong_selection {
            self.border.to_owned()
        } else {
            blend(self.text, self.background, 0.13)
        }
    }

    /// The row under the pointer. A hover is not a selection, so it stays
    /// neutral.
    pub fn hover(&self) -> String {
        blend(self.text, self.background, 0.10)
    }

    /// The row behind a selected item: the one place a list uses the accent.
    /// A quiet tint on five themes, the accent itself on High contrast.
    pub fn selection(&self) -> String {
        if self.strong_selection {
            self.accent.to_owned()
        } else if self.is_dark() {
            blend(self.accent, self.background, 0.17)
        } else {
            blend(self.accent, self.background, 0.09)
        }
    }

    /// The text on a selected row: the ink on a tint, the paper's light on the
    /// High contrast accent.
    pub fn selected_text(&self) -> &'static str {
        if self.strong_selection {
            self.background
        } else {
            self.text
        }
    }

    /// Selected text inside the editor and the entries.
    pub fn text_selection(&self) -> String {
        blend(self.accent, self.background, 0.30)
    }

    /// A hint under a selected row: the ink mixed onto the row's own accent
    /// tint, so the smaller text still clears 4.5:1 there.
    pub fn selected_note(&self) -> String {
        blend(self.selected_text(), &self.selection(), 0.72)
    }

    /// The visible hairline around a theme swatch. The theme's border token is
    /// a surface divider (about 1.2:1) and disappears when a swatch shows its
    /// own paper, so a swatch draws its edge from the ink instead, at 3:1.
    pub fn edge(&self) -> String {
        blend(self.text, self.background, 0.55)
    }

    /// The ring a focused field draws. A neutral step of the ink, never the
    /// accent, and always at least 3:1 against the paper so the edge of a
    /// control is findable.
    pub fn focus_ring(&self) -> String {
        blend(self.text, self.background, 0.70)
    }

    /// The translucent layer under every floating card: the theme's own paper,
    /// so the page steps back into the light instead of turning grey.
    pub fn scrim(&self) -> String {
        rgba_css(self.background, 0.72)
    }

    /// The soft shadow under a confirmation card. On a day theme it is a
    /// little ink; on a night theme it is the dark paper.
    pub fn shadow(&self) -> String {
        if self.is_dark() {
            rgba_css(self.background, 0.72)
        } else {
            rgba_css(self.text, 0.13)
        }
    }

    /// The light a small page blocks. Nothing on a night theme, where a shadow
    /// cannot be seen, and nothing on High contrast, which has edges.
    pub fn sheet_shadow(&self) -> String {
        if self.is_dark() || self.strong_selection {
            rgba_css(self.background, 0.0)
        } else {
            rgba_css(self.text, 0.05)
        }
    }

    /// A slightly firmer hairline for the Quotes popover, which has no drop
    /// shadow under the software renderer and relies on its border alone to
    /// separate from the editor paper beneath it.
    pub fn popover_border(&self) -> String {
        if self.strong_selection {
            self.border.to_owned()
        } else if self.is_dark() {
            blend(self.text, self.background, 0.22)
        } else {
            blend(self.text, self.background, 0.18)
        }
    }

    /// Whether this palette is a night theme.
    pub fn is_dark(&self) -> bool {
        luminance(self.background) < 0.5
    }

    /// A paragraph outside the cursor, drawn at 35 % opacity.
    pub fn focus_text(&self) -> gdk::RGBA {
        rgba_color(self.text, 0.35)
    }
}

/// The active theme on screen now. Automatic resolves to its day or night
/// theme for the hour in `settings.time_zone`.
pub fn active_theme(settings: &Settings) -> Theme {
    settings.theme_at(local_hour(&settings.time_zone))
}

/// The palette on screen now. Automatic resolves to its day or night theme
/// for the hour in the chosen time zone; the app re-applies it when the hour
/// turns or the time zone changes.
pub fn palette(settings: &Settings) -> Palette {
    Palette::of(active_theme(settings))
}

/// Whether GTK should be told the app is dark: true when the palette on
/// screen is a night theme.
pub fn prefers_dark(settings: &Settings) -> bool {
    active_theme(settings).is_dark()
}

/// Current hour (0–23) in `time_zone`. Carrel has no OS preference, so
/// Automatic follows this instead (spec/03-ui.md). Noon when even the clock
/// is unknown, because a day theme is the calmer mistake.
pub fn local_hour(time_zone: &str) -> u8 {
    time::hour(time_zone)
}

/// Exact time from `now` until the next Automatic day/night boundary
/// (07:00:00 or 19:00:00 in `now`'s time zone), plus a one-second margin so
/// clock rounding or an early timer wake can never re-arm before the boundary.
pub fn duration_until_next_transition_from(now: &glib::DateTime) -> Duration {
    let hour = now.hour().clamp(0, 23) as u8;
    let (target_hour, next_day) = if hour < DAY_START_HOUR {
        (DAY_START_HOUR, false)
    } else if hour < DAY_END_HOUR {
        (DAY_END_HOUR, false)
    } else {
        (DAY_START_HOUR, true)
    };
    let day = if next_day {
        now.add_days(1).unwrap_or_else(|_| now.clone())
    } else {
        now.clone()
    };
    let target = glib::DateTime::new(
        &now.timezone(),
        day.year(),
        day.month(),
        day.day_of_month(),
        i32::from(target_hour),
        0,
        0.0,
    );
    match target {
        Ok(target) => {
            let seconds = target.to_unix().saturating_sub(now.to_unix()).max(0) as u64;
            Duration::from_secs(seconds) + Duration::from_secs(1)
        }
        Err(_) => Duration::from_secs(60),
    }
}

/// Exact time until the next Automatic boundary in the configured time zone.
pub fn duration_until_next_theme_change(time_zone: &str) -> Duration {
    match time::now(time_zone) {
        Some(now) => duration_until_next_transition_from(&now),
        None => Duration::from_secs(60),
    }
}

/// The WCAG AA minimum for body text. Dim text aims a little above it so
/// rounding never leaves it exactly on the floor.
const DIM_CONTRAST_TARGET: f64 = 4.6;

/// `#RRGGBB` to `(r, g, b)` in the 0..1 range Cairo wants.
pub fn rgb(hex: &str) -> (f64, f64, f64) {
    let (r, g, b) = parse_hex(hex);
    (
        f64::from(r) / 255.0,
        f64::from(g) / 255.0,
        f64::from(b) / 255.0,
    )
}

/// `over` drawn at `alpha` on top of `base`, as `#RRGGBB`. The result is a
/// solid colour so GTK and Pango both draw it the same way.
pub fn blend(over: &str, base: &str, alpha: f64) -> String {
    let (or, og, ob) = parse_hex(over);
    let (br, bg, bb) = parse_hex(base);
    let alpha = alpha.clamp(0.0, 1.0);
    let mix = |front: u8, back: u8| {
        (f64::from(front) * alpha + f64::from(back) * (1.0 - alpha)).round() as u8
    };
    format!("#{:02X}{:02X}{:02X}", mix(or, br), mix(og, bg), mix(ob, bb))
}

/// `rgba(r, g, b, alpha)` for GTK CSS: the dim layer under a dialog, where
/// the page must still show through.
pub fn rgba_css(hex: &str, alpha: f64) -> String {
    let (red, green, blue) = parse_hex(hex);
    format!("rgba({red}, {green}, {blue}, {:.2})", alpha.clamp(0.0, 1.0))
}

/// `rgba(r, g, b, alpha)` for a text tag that must stay translucent.
pub fn rgba_color(hex: &str, alpha: f64) -> gdk::RGBA {
    let (red, green, blue) = rgb(hex);
    gdk::RGBA::new(
        red as f32,
        green as f32,
        blue as f32,
        alpha.clamp(0.0, 1.0) as f32,
    )
}

fn parse_hex(hex: &str) -> (u8, u8, u8) {
    let hex = hex.trim_start_matches('#');
    let value = u32::from_str_radix(hex, 16).unwrap_or(0);
    (
        ((value >> 16) & 0xFF) as u8,
        ((value >> 8) & 0xFF) as u8,
        (value & 0xFF) as u8,
    )
}

/// WCAG 2.1 contrast between two solid colours, from 1:1 to 21:1.
pub fn contrast_ratio(first: &str, second: &str) -> f64 {
    let (high, low) = {
        let a = luminance(first);
        let b = luminance(second);
        if a >= b {
            (a, b)
        } else {
            (b, a)
        }
    };
    (high + 0.05) / (low + 0.05)
}

/// WCAG relative luminance: 0 for black, 1 for white.
fn luminance(hex: &str) -> f64 {
    let channel = |value: u8| {
        let value = f64::from(value) / 255.0;
        if value <= 0.04045 {
            value / 12.92
        } else {
            ((value + 0.055) / 1.055).powf(2.4)
        }
    };
    let (red, green, blue) = parse_hex(hex);
    0.2126 * channel(red) + 0.7152 * channel(green) + 0.0722 * channel(blue)
}

pub fn css(settings: &Settings) -> String {
    let palette = palette(settings);
    let background = palette.background;
    let text = palette.text;
    let accent = palette.accent;
    let dim = palette.dim();
    let muted = palette.muted();
    let border = palette.border;
    let surface = palette.surface();
    let hover = palette.hover();
    let selection = palette.selection();
    let selected_text = palette.selected_text();
    let edge = palette.edge();
    let text_selection = palette.text_selection();
    let selected_note = palette.selected_note();
    let focus = palette.focus_ring();
    let scrim = palette.scrim();
    let shadow = palette.shadow();
    let popover_border = palette.popover_border();
    let edge_shade = palette.popover_border();
    // A button is a soft filled shape; only High contrast draws its edge.
    let button_edge = if palette.strong_selection {
        border.to_owned()
    } else {
        surface.clone()
    };
    let sheet = palette.sheet();
    let sheet_edge = palette.sheet_edge();
    let sheet_clear = rgba_css(&sheet, 0.0);
    let background_clear = rgba_css(background, 0.0);
    let family = settings.font.css_family();
    let size = settings.font_size;
    // A row reads at the editor's body size, never below the scale's floor.
    // The sans is larger on the eye than the serif, so it is set 4 px smaller.
    let row = size.saturating_sub(4).max(MIN_ROW_PX);

    format!(
        r#"
window, .carrel-page {{
    background-color: {background};
    color: {text};
    font-family: {ui};
}}
.carrel-editor, .carrel-editor text {{
    background-color: {background};
    color: {text};
    font-family: {family};
    /* Body text is measured in pixels (spec/03-ui.md): 19 px by default. */
    font-size: {size}px;
    /* The accent is the caret, and nothing else in the editor. */
    caret-color: {accent};
}}
/* One selection colour everywhere: no default GTK blue-grey in the editor,
   the Quotes search field or any list. */
selection, entry selection, entry:backdrop selection,
textview selection, .carrel-editor selection {{
    background-color: {text_selection};
    color: {text};
}}
/* Typewriter scrolling makes the scrollbar unnecessary; keep the space calm. */
scrollbar {{
    opacity: 0;
    min-width: 0;
    min-height: 0;
}}
/* The hairline goal line along the bottom window edge. */
.goal-hairline {{
    background-color: transparent;
    min-height: 2px;
}}
.bottom-line-row {{
    /* Under the text column: the words and the counts share one edge. */
    padding: 10px 32px 16px 32px;
}}
.bottom-line {{
    color: {muted};
    font-size: {bottom_line}px;
    padding: 0;
}}
/* While the writer types there is the text and nothing else. */
.bottom-line-row.typing,
.document-name.typing {{
    opacity: 0;
}}
/* The open document's name, quiet above the page. Never a bar or a tab. It is
   the dim colour at hint size, the same small voice as the bottom line. */
.document-name {{
    color: {dim};
    font-size: {hint}px;
    padding: 0;
}}
/* The bottom line ends with the way to everything else, quiet and dim. */
.bottom-cap {{
    color: {dim};
    font-size: {hint}px;
}}
/* The one line an empty document shows, exactly where the text will begin. */
.start-hint {{
    color: {dim};
    font-family: {family};
    font-size: {size}px;
}}
/* The command palette: the Quotes palette's sheet, centred near the top of
   the editor column. It carries the shared card shape and shadow, and the
   page behind it is drawn at about 40 % (paper over the page), like focus
   mode. */
.overlay-dim {{
    background-color: {scrim};
}}
.command-palette {{
    background-color: {background};
    color: {text};
    border: 1px solid {edge_shade};
    border-radius: {card}px;
    box-shadow: 0 24px 64px {shadow};
}}
.command-query-row {{
    margin: 0 24px 0 24px;
    padding: 24px 0 14px 0;
}}
.command-query {{
    color: {text};
    font-size: {size}px;
}}
.command-query.command-placeholder {{
    color: {dim};
}}
.command-caret {{
    background-color: {text};
    min-width: 1px;
    min-height: {caret}px;
    margin-right: 2px;
}}
.command-caret.command-caret-after {{
    margin-right: 0;
    margin-left: 1px;
}}
.command-list {{
    background-color: transparent;
    padding: 0 12px 12px 12px;
}}
.command-group {{
    color: {dim};
    font-size: {hint}px;
}}
/* Icons are quieter than the words they stand beside. */
.icon {{
    color: {dim};
}}
.ui-row:selected .icon,
.file-row:selected .icon,
.command-row:selected .icon {{
    color: {selected_note};
}}
.stepper {{
    margin-right: -16px;
}}
.theme-tiles {{
    margin: 0 -6px;
}}
.step-arrow {{
    padding: 1px;
}}
.row-arrow {{
    margin-right: -6px;
}}
.switch {{
    color: {edge};
}}
.switch.switch-on {{
    color: {accent};
}}
.setting-row:selected .switch {{
    color: {selected_note};
}}
.setting-row:selected .switch.switch-on {{
    color: {switch_selected};
}}
/* Where Esc goes, in words, above the title of every screen. */
.back-link {{
    margin: 0 0 20px -5px;
    padding: 4px 8px 4px 0;
}}
.back-name {{
    color: {muted};
    font-size: {secondary}px;
}}
.back-link:hover .back-name,
.hint-item:hover .hint-word {{
    color: {text};
}}
/* The last documents, as small pages lying on the desk. */
.paper {{
    background-color: {sheet};
    border: 1px solid {sheet_edge};
    border-radius: 3px;
    padding: 1px;
    box-shadow: 0 1px 2px {sheet_shadow}, 0 8px 20px {sheet_shadow};
}}
.card.chosen .paper {{
    /* One thicker line, in the room the padding kept: the text never moves. */
    border: 2px solid {accent};
    padding: 0;
}}
.paper-text {{
    padding: 18px 18px 0 18px;
}}
.paper-heading {{
    color: {text};
    font-family: {family};
    font-size: 16px;
    font-weight: 600;
}}
.paper-body {{
    color: {muted};
    font-family: {family};
    font-size: 13px;
    line-height: 1.4;
}}
.paper-fade {{
    background-image: linear-gradient(to bottom, {sheet_clear} 0%, {sheet} 90%);
}}
.card-name {{
    color: {text};
    font-size: {card_name}px;
    font-weight: 500;
}}
.card-note {{
    color: {dim};
    font-size: {hint}px;
    margin-top: 3px;
}}
.card .renaming {{
    font-size: {card_name}px;
    min-height: 0;
}}
/* One theme as a page, one font as its own letters. */
.tile {{
    border: 2px solid transparent;
    border-radius: 6px;
    padding: 2px;
}}
.tile.chosen {{
    border-color: {accent};
}}
.setting-row:selected .font-tile.chosen {{
    border-color: {switch_selected};
}}
.tile-name {{
    color: {muted};
    font-size: {hint}px;
}}
.tile-name.chosen {{
    color: {text};
    font-weight: 500;
}}
/* The chosen font is underlined, like a word, not boxed. */
.font-tile {{
    border-width: 0 0 2px 0;
    border-radius: 0;
    padding: 2px 0;
}}
.font-letters {{
    color: {text};
    font-size: 20px;
}}
.font-serif {{
    font-family: {serif};
}}
.font-sans {{
    font-family: {ui};
}}
.font-mono {{
    font-family: {mono};
}}
.setting-row:selected .font-tile .tile-name,
.setting-row:selected .font-letters {{
    color: {selected_text};
}}
.command-name {{
    color: {text};
    font-size: {row}px;
}}
.command-message {{
    color: {muted};
    font-size: {secondary}px;
    padding: 20px 24px;
}}
/* The footer of every floating card: palette, Quotes, key sheet. The inset
   hairline keeps every card's edges on one grid instead of stacking
   full-width bordered boxes. */
.hint-bar.card-hint-bar {{
    margin: 0 20px 0 20px;
    padding: 14px 0 18px 0;
}}
/* The key sheet: one centred card, grouped, with the same key caps. */
.key-sheet {{
    background-color: {background};
    color: {text};
    border: 1px solid {edge_shade};
    border-radius: {card}px;
    padding: 34px 40px 28px 40px;
    box-shadow: 0 24px 64px {shadow};
}}
.key-sheet .hint-bar.card-hint-bar {{
    margin: 0;
    padding: 12px 0 0 0;
}}
.key-sheet-title {{
    color: {text};
    font-family: {serif};
    font-size: {step}px;
    font-weight: 600;
}}
.key-group {{
    color: {muted};
    font-size: {section}px;
}}
.key-word {{
    color: {text};
    font-size: {secondary}px;
}}
.screen-title {{
    color: {text};
    font-family: {serif};
    font-size: {title}px;
    font-weight: 600;
}}
.screen-status {{
    color: {muted};
    font-size: {secondary}px;
    margin-top: 8px;
}}
.section-title {{
    color: {muted};
    font-size: {section}px;
    margin-bottom: 2px;
}}
.step-title {{
    color: {text};
    font-family: {serif};
    font-size: {step}px;
    margin-bottom: 4px;
}}
/* One row style everywhere: same height, padding, radius and accent tint. */
.file-list {{
    background-color: transparent;
}}
/* Row text stands on the title's own left edge; the selected row's soft shape
   reaches a little outside the column on both sides. */
.list-bleed {{
    margin-left: -14px;
    margin-right: -14px;
    /* GTK refuses a natural width under zero while the list is empty. */
    min-width: 28px;
}}
/* A group label and the lines between rows bring their own space. */
.quiet-row {{
    padding: 0;
    min-height: 0;
    background: none;
}}
/* A scrolled list fades into the page instead of cutting a row in half. */
.scroll-fade-top {{
    background-image: linear-gradient(to bottom, {background} 0%, {background} 30%, {background_clear} 100%);
}}
.scroll-fade-bottom {{
    background-image: linear-gradient(to top, {background} 0%, {background_clear} 100%);
}}
.file-row, .setting-row, .ui-row {{
    padding: 12px 14px;
    border-radius: {corner}px;
    color: {text};
    font-size: {row}px;
}}
/* The Theme row is taller than a line: only its first line is marked, so the
   selection is the same bar on every row and never a slab behind the tiles. */
.setting-row.theme-row, .setting-row.theme-row:selected {{
    background-color: transparent;
    padding: 0;
}}
.theme-head {{
    border-radius: {corner}px;
    padding: 12px 14px;
}}
.theme-row:selected .theme-head {{
    background-color: {selection};
}}
.theme-body {{
    padding: 12px 14px 12px 14px;
}}
.setting-row.theme-row:selected .row-note {{
    color: {dim};
    margin-top: 6px;
}}
/* Rows inside floating cards sit 12 px in from the card's edge, so the same
   soft selection fits inside the rounded corner and the text keeps the card's
   24 px grid. */
.command-row, .quote-row {{
    padding: 8px 12px;
    border-radius: {corner}px;
    color: {text};
    font-size: {row}px;
}}
/* A line of the page itself inside a screen: the Settings sample. */
.page-sample {{
    color: {text};
    font-family: {family};
    font-size: {size}px;
}}
/* One important action on the Export screen, and one quiet alternative. */
.export-action, .export-action:hover {{
    background-color: {accent};
    border-color: {accent};
    margin-left: -14px;
    margin-right: -14px;
    padding: 12px 14px;
}}
.export-action .key-cap {{
    color: {background};
    font-weight: 400;
}}
.action-word {{
    color: {background};
    font-size: {row}px;
    font-weight: 500;
}}
.quiet-action,
.quiet-action:hover,
.quiet-action:active {{
    background: none;
    background-image: none;
    border: none;
    box-shadow: none;
    outline-style: none;
    padding: 2px 0;
}}
.quiet-word {{
    color: {muted};
    font-size: {secondary}px;
}}
.action-disabled .action-word,
.action-disabled .key-cap {{
    color: {muted};
}}
.action-disabled,
.action-disabled:hover {{
    background-color: {surface};
    border-color: {button_edge};
}}
button:disabled, button:disabled label {{
    color: {muted};
}}
/* No hover tint on rows: Carrel is driven by keys, and a pointer resting on
   the screen (a touchpad, a VM's mouse) would light a second row beside the
   selected one. A click still selects. GTK's own theme tints `row:hover`
   too, so this says it outright. */
.file-row:hover:not(:selected), .setting-row:hover:not(:selected),
.ui-row:hover:not(:selected), .command-row:hover:not(:selected),
.quote-row:hover:not(:selected) {{
    background-color: transparent;
    background-image: none;
}}
.file-row:selected, .setting-row:selected,
.ui-row:selected, .command-row:selected,
.quote-row:selected {{
    background-color: {selection};
    color: {selected_text};
}}
/* A row's own labels carry their own ink, so the selected row names them.
   On five themes this is the same ink as before; on High contrast it is the
   paper's light on the accent, which is the whole point of the selection. */
.file-row:selected .file-name,
.file-row:selected .folder-name,
.file-row:selected .history-time,
.file-row:selected .conflict-tag,
.setting-row:selected .setting-label,
.ui-row:selected .setting-label,
.command-row:selected .command-name,
.quote-row:selected .quote-text {{
    color: {selected_text};
}}
.command-row .key-cap {{
    opacity: 0;
    font-weight: 400;
}}
.command-row:selected .key-cap {{
    opacity: 1;
}}
.command-row:selected .key-cap,
.ui-row:selected .key-cap {{
    color: {selected_note};
}}
/* Secondary text on a selected row: a hint of the light, mixed onto the row. */
.file-row:selected .row-note,
.file-row:selected .setting-value,
.file-row:selected .history-delta,
.file-row:selected .wifi-signal,
.setting-row:selected .row-note,
.setting-row:selected .setting-value,
.ui-row:selected .row-note,
.command-row:selected .row-note,
.quote-row:selected .quote-meta {{
    color: {selected_note};
}}
.file-row:selected .conflict-tag {{
    border-color: {selected_note};
}}
.folder-name {{
    font-weight: 500;
}}
.file-name {{
    font-weight: 400;
}}
/* The one action on a screen reads as the action, not as another value. */
.primary-row {{
    font-weight: 600;
}}
.setting-label {{
    color: {text};
    font-size: {row}px;
}}
.setting-value {{
    color: {muted};
    font-size: {secondary}px;
}}
.row-note {{
    color: {dim};
    font-size: {secondary}px;
}}
/* A conflict copy is a document with a small stamp, not an error: the ink and
   the theme's hairline, never the accent (spec/03-ui.md keeps the accent for
   the caret, the goal line and the selected row). */
.conflict-tag {{
    color: {text};
    border: 1px solid {dim};
    border-radius: 3px;
    padding: 1px 8px;
    font-size: {hint}px;
    font-weight: 500;
}}
/* Rename in place: the row itself becomes a field. */
.renaming {{
    background-color: {surface};
    color: {text};
    border: 1px solid {border};
    border-radius: {corner}px;
    padding: 2px 8px;
    font-size: {row}px;
}}
.error-text {{
    color: {danger};
}}
.calm-button {{
    background-color: {surface};
    color: {text};
    border: 1px solid transparent;
    border-radius: {corner}px;
    padding: 8px 18px;
    font-size: {button}px;
}}
button {{
    background-color: {surface};
    background-image: none;
    color: {text};
    border: 1px solid {button_edge};
    border-radius: {corner}px;
    box-shadow: none;
    padding: 9px 20px;
    font-weight: 500;
    font-size: {button}px;
}}
button:hover {{
    background-color: {hover};
}}
/* The focused answer is the one Enter gives: filled, so there is no doubt. */
button:focus, button:focus label {{
    background-color: {accent};
    color: {background};
}}
button:focus {{
    border-color: {accent};
    box-shadow: none;
    outline-style: none;
    outline-width: 0;
}}
entry {{
    background-color: {surface};
    color: {text};
    border: 1px solid {border};
    border-radius: {corner}px;
    padding: 9px 14px;
    font-size: {row}px;
    caret-color: {accent};
}}
entry:focus, entry:focus-within {{
    /* A focused field draws a visible ring, neutral and never the accent. */
    border-color: {focus};
    box-shadow: inset 0 0 0 1px {focus};
    outline-style: none;
    outline-width: 0;
}}
/* A confirmation is one card over a dimmed page, never a native strip. */
.dialog-scrim {{
    background-color: {scrim};
}}
.dialog-card {{
    background-color: {background};
    color: {text};
    border: 1px solid {edge_shade};
    border-radius: {card}px;
    padding: 32px 32px 26px 32px;
    box-shadow: 0 24px 64px {shadow};
}}
.dialog-title {{
    color: {text};
    font-family: {serif};
    font-size: {step}px;
    font-weight: 600;
}}
.dialog-text {{
    color: {muted};
    font-size: {secondary}px;
}}
/* The one hint bar, on every screen: the key in ink, what it does beside it
   in the dim colour. Words, not drawings of a keyboard. */
.hint-bar {{
    padding: 0;
}}
.key-cap {{
    color: {text};
    font-size: {hint}px;
    font-weight: 500;
}}
.hint-word {{
    color: {dim};
    font-size: {hint}px;
}}
.hint-slot {{
    padding-top: 10px;
}}
.status-line {{
    color: {muted};
    font-size: {secondary}px;
}}
.sync-progress {{
    color: {text};
    font-size: {secondary}px;
}}
.setup-text {{
    font-size: {row}px;
    color: {text};
}}
.setup-progress trough, .setup-progress progress {{
    min-height: 4px;
    border: none;
    border-radius: 2px;
    background-image: none;
    box-shadow: none;
}}
.setup-progress trough {{
    background-color: {border};
}}
.setup-progress progress {{
    min-width: 4px;
    background-color: {accent};
}}
.preview-title {{
    color: {muted};
    font-size: {hint}px;
}}
.preview-text {{
    color: {text};
    font-family: {family};
    font-size: {preview}px;
}}
/* The History preview compares an old version with the text as it is now:
   added text sits on a quiet tint, removed text is dim and struck. */
.diff-view, .diff-view text {{
    background-color: transparent;
    color: {text};
    font-family: {family};
    font-size: {preview}px;
}}
.notice-line {{
    color: {muted};
    font-size: {secondary}px;
    padding: 8px 0 2px 0;
}}
.notice-ok {{
    color: {text};
}}
.done-heading {{
    color: {text};
    font-family: {serif};
    font-size: {step}px;
    margin-top: 6px;
}}
.battery-note {{
    color: {text};
    background-color: {surface};
    border-radius: {corner}px;
    font-size: {hint}px;
    padding: 7px 16px;
}}
.pairing-code {{
    color: {text};
    font-weight: 500;
    font-feature-settings: "tnum", "zero";
    letter-spacing: 2px;
    /* The one thing to copy by eye, so the largest text on the device. */
    font-size: 40px;
}}
.pairing-sentence {{
    color: {muted};
    font-size: {row}px;
}}
/* The Sync screen's one state line: the largest text on the device, because
   the state is what the writer came to see. */
.sync-state {{
    color: {text};
    font-family: {serif};
    font-size: {step}px;
    font-weight: 500;
}}
.sync-state.error-text {{
    color: {danger};
}}
/* A state that takes the place of the content: empty, running, done, error.
   One headline line and one small detail line, the same shape everywhere. */
.state-headline {{
    color: {text};
    font-family: {serif};
    font-size: {step}px;
}}
.state-headline.error-text {{
    color: {danger};
}}
.state-detail {{
    color: {dim};
    font-size: {secondary}px;
}}
.wifi-signal, .wifi-signal-off {{
    font-size: {hint}px;
}}
.wifi-signal {{
    color: {dim};
}}
.wifi-signal-off {{
    color: {border};
}}
.history-time {{
    color: {text};
    font-size: {row}px;
}}
.history-delta {{
    color: {muted};
    font-size: {secondary}px;
}}
.quote-list {{
    background-color: transparent;
    padding: 8px;
}}
.quote-text {{
    color: {text};
    font-family: {serif};
    font-size: {row}px;
}}
.quote-meta {{
    color: {dim};
    font-size: {hint}px;
}}
.quote-message {{
    color: {muted};
    font-size: {preview}px;
    padding: 20px 20px;
}}
.quote-heading {{
    color: {dim};
    font-size: {hint}px;
    padding: 12px 20px 2px 20px;
}}
/* The palette at the caret: the same card shape as the command palette and
   the key sheet. It is a popover (its own surface), so it keeps no shadow:
   under the software renderer a popover's shadow has no alpha to fade with
   and would draw as a black box. The surface itself is the theme's paper, so
   the rounded corners show paper, not a dark edge, and names the interface
   font explicitly because a popover is a separate surface. The
   accent stays on the selected row only. */
popover.quote-popover {{
    background-color: {background};
    font-family: {ui};
}}
popover.quote-popover > contents {{
    background-color: {background};
    color: {text};
    font-family: {ui};
    border: 1px solid {popover_border};
    border-radius: 8px;
    padding: 0;
    box-shadow: none;
}}
.quote-card {{
    border-radius: 7px;
}}
/* A QR code needs a white quiet zone on every theme to scan. The edge keeps
   that white card visible on white paper too. */
.qr {{
    background-color: #FFFFFF;
    border: 1px solid {edge};
    padding: 10px;
    border-radius: {corner}px;
}}
"#,
        background = background,
        text = text,
        accent = accent,
        danger = palette.danger,
        sheet = sheet,
        sheet_edge = sheet_edge,
        sheet_clear = sheet_clear,
        sheet_shadow = palette.sheet_shadow(),
        // High contrast selects with the accent itself, so a control on the
        // selected row takes the paper's light.
        switch_selected = if palette.strong_selection {
            background
        } else {
            accent
        },
        card_name = CARD_NAME_PX,
        mono = crate::settings::FontChoice::Mono.css_family(),
        dim = dim,
        muted = muted,
        border = border,
        popover_border = popover_border,
        surface = surface,
        hover = hover,
        selection = selection,
        selected_text = selected_text,
        edge = edge,
        text_selection = text_selection,
        selected_note = selected_note,
        focus = focus,
        scrim = scrim,
        shadow = shadow,
        edge_shade = edge_shade,
        button_edge = button_edge,
        ui = UI_FAMILY,
        serif = TITLE_FAMILY,
        card = CARD_RADIUS,
        corner = ROW_RADIUS,
        background_clear = background_clear,
        family = family,
        size = size,
        caret = size + size / 5,
        row = row,
        title = TITLE_PX,
        section = SECTION_PX,
        step = STEP_PX,
        secondary = SECONDARY_PX,
        hint = HINT_PX,
        preview = PREVIEW_PX,
        button = BUTTON_PX,
        bottom_line = BOTTOM_LINE_PX,
    )
}

/// Load the current theme into the app-wide provider. GTK keeps the old
/// stylesheet until the new one parses, so a mistake cannot leave a blank
/// screen.
pub fn apply(provider: &CssProvider, settings: &Settings) {
    provider.load_from_string(&css(settings));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{FontChoice, Settings, Theme, ThemeChoice};

    fn settings_for(theme: Theme, font: FontChoice) -> Settings {
        Settings {
            theme: theme.into(),
            font,
            ..Settings::default()
        }
    }

    #[test]
    fn every_theme_keeps_body_text_at_seven_and_dim_text_at_four_point_five() {
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            let name = theme.label();
            let body = contrast_ratio(palette.text, palette.background);
            let dim = contrast_ratio(&palette.dim(), palette.background);
            let accent = contrast_ratio(palette.accent, palette.background);
            let danger = contrast_ratio(palette.danger, palette.background);
            let ring = contrast_ratio(&palette.focus_ring(), palette.background);
            let hint = contrast_ratio(&palette.selected_note(), &palette.selection());
            let edge = contrast_ratio(&palette.edge(), palette.background);
            assert!(body >= 7.0, "{name}: body text is only {body:.2}:1");
            assert!(dim >= 4.5, "{name}: dim text is only {dim:.2}:1");
            assert!(accent >= 3.0, "{name}: the accent is only {accent:.2}:1");
            assert!(danger >= 4.5, "{name}: error text is only {danger:.2}:1");
            assert!(ring >= 3.0, "{name}: the focus ring is only {ring:.2}:1");
            assert!(
                hint >= 4.5,
                "{name}: a hint on a selected row is only {hint:.2}:1"
            );
            // A swatch shows its own paper, so its edge must be findable on
            // that same paper (WCAG non-text contrast).
            assert!(edge >= 3.0, "{name}: a swatch edge is only {edge:.2}:1");
        }
    }

    #[test]
    fn high_contrast_is_near_black_on_white() {
        let palette = Palette::high_contrast();
        assert_eq!(palette.background, "#FFFFFF");
        assert_eq!(palette.text, "#111111");
        assert!(contrast_ratio(palette.text, palette.background) >= 15.0);
        assert!(!Theme::HighContrast.is_dark());
        // A clearly visible accent and control edge on white.
        assert!(contrast_ratio(palette.accent, palette.background) >= 4.5);
        assert!(contrast_ratio(palette.border, palette.background) >= 3.0);
        assert!(contrast_ratio(&palette.focus_ring(), palette.background) >= 3.0);
    }

    #[test]
    fn palettes_are_exactly_the_nostos_themes() {
        let light = Palette::light();
        assert_eq!(light.background, "#FBFAF7");
        assert_eq!(light.text, "#1C1D1F");
        assert_eq!(light.accent, "#293E32");

        let sepia = Palette::sepia();
        assert_eq!(sepia.background, "#FBF4E5");
        assert_eq!(sepia.text, "#2B2118");
        assert_eq!(sepia.accent, "#293E32");

        let mist = Palette::mist();
        assert_eq!(mist.background, "#1E2026");
        assert_eq!(mist.text, "#C8CCD4");
        assert_eq!(mist.accent, "#8494B0");

        let study = Palette::study();
        assert_eq!(study.background, "#1A1814");
        assert_eq!(study.text, "#E4D5BF");
        assert_eq!(study.accent, "#C9953E");

        let dark = Palette::dark();
        assert_eq!(dark.background, "#121318");
        assert_eq!(dark.text, "#F0F1F4");
        assert_eq!(dark.accent, "#8FBFAE");
    }

    #[test]
    fn dim_text_steps_toward_the_ink_only_as_far_as_the_floor_needs() {
        // A dark paper allows the plain 55 %.
        assert_eq!(Palette::dark().dim(), blend("#F0F1F4", "#121318", 0.55));
        // Every paper ends up above the WCAG AA floor, even the tight ones.
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            assert!(
                contrast_ratio(&palette.dim(), palette.background) >= 4.5,
                "{}: dim text is {}",
                theme.label(),
                palette.dim()
            );
        }
        assert_eq!(blend("#FFFFFF", "#000000", 0.5), "#808080");
    }

    #[test]
    fn the_accent_marks_the_caret_the_selection_and_what_enter_does() {
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            let sheet = css(&settings_for(theme, FontChoice::Serif));
            assert!(sheet.contains(&format!("caret-color: {}", palette.accent)));
            // The accent fills only the focused answer and Export's one action
            // (and High contrast's selected row, which is the accent itself).
            // It never colours text. A switch that is on is drawn with it, and
            // a ring marks the page, theme or font that is chosen.
            let sheet_without_switch = sheet
                .replace(rule(&sheet, ".switch.switch-on"), "")
                .replace(rule(&sheet, ".setting-row:selected .switch.switch-on"), "");
            for line in sheet_without_switch
                .lines()
                .map(str::trim_start)
                .filter(|line| line.to_ascii_uppercase().contains(palette.accent))
            {
                assert!(
                    [
                        "caret-color:",
                        "background-color:",
                        "border:",
                        "border-color:",
                        "box-shadow:"
                    ]
                    .iter()
                    .any(|property| line.starts_with(property)),
                    "{}: the accent colours {line}",
                    theme.label()
                );
            }
            assert!(!sheet.contains(&format!("caret-color: {}", palette.text)));
            // The word on an accent fill is readable.
            let word = contrast_ratio(palette.background, palette.accent);
            assert!(word >= 4.5, "{}: {word:.2}:1", theme.label());
            // A selected row and selected text are mixed from the accent, never
            // a plain neutral or another theme's colour.
            assert!(sheet.contains(&palette.selection()));
            assert!(sheet.contains(&palette.text_selection()));
        }
    }

    #[test]
    fn rows_dialogs_and_key_caps_stay_readable_in_every_theme() {
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            let surface = palette.surface();
            let selection = palette.selection();
            let selected_text = palette.selected_text();
            let name = theme.label();
            let row = contrast_ratio(palette.text, &surface);
            let quiet = contrast_ratio(&palette.muted(), &surface);
            let selected = contrast_ratio(selected_text, &selection);
            let quiet_selected = contrast_ratio(&palette.selected_note(), &selection);
            assert!(row >= 7.0, "{name}: text on a raised surface is {row:.2}:1");
            assert!(
                quiet >= 4.5,
                "{name}: secondary text on a card is {quiet:.2}:1"
            );
            assert!(
                selected >= 7.0,
                "{name}: a row's text on its selection is {selected:.2}:1"
            );
            assert!(
                quiet_selected >= 4.5,
                "{name}: a row's hint on its selection is {quiet_selected:.2}:1"
            );
            assert!(palette.scrim().starts_with("rgba("));
        }
    }

    #[test]
    fn high_contrast_selects_in_the_accent_itself() {
        // A tint of a dark blue is a whisper on white; High contrast is
        // the one theme that must shout, so its selected row is the accent.
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            if theme == Theme::HighContrast {
                assert!(palette.strong_selection);
                assert_eq!(palette.selection(), palette.accent);
                assert_eq!(palette.selected_text(), palette.background);
                let distinct = contrast_ratio(&palette.selection(), palette.background);
                assert!(distinct >= 6.0, "the selected row is only {distinct:.2}:1");
            } else {
                assert!(!palette.strong_selection);
                // A soft tint, but one that can still be found on the paper.
                let tint = if palette.is_dark() { 0.17 } else { 0.09 };
                assert_eq!(
                    palette.selection(),
                    blend(palette.accent, palette.background, tint)
                );
                let found = contrast_ratio(&palette.selection(), palette.background);
                assert!(found >= 1.15, "{}: {found:.2}:1", theme.label());
                assert_eq!(palette.selected_text(), palette.text);
            }
        }
    }

    #[test]
    fn the_theme_row_marks_its_first_line_only() {
        // A tint behind the seven tiles is a slab, not a selection.
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            let sheet = css(&settings_for(theme, FontChoice::Serif));
            let row = rule(
                &sheet,
                ".setting-row.theme-row, .setting-row.theme-row:selected",
            );
            assert!(row.contains("background-color: transparent"), "{row}");
            let head = rule(&sheet, ".theme-row:selected .theme-head");
            assert!(head.contains(&palette.selection()), "{head}");
        }
    }

    #[test]
    fn the_dialog_floats_over_softened_paper() {
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            assert_eq!(palette.scrim(), rgba_css(palette.background, 0.72));
            let sheet = css(&settings_for(theme, FontChoice::Serif));
            assert!(sheet.contains(&format!("box-shadow: 0 24px 64px {}", palette.shadow())));
            assert!(sheet.contains(".scroll-fade-top"));
        }
    }

    /// One rule's body, for the tests that pin a single shared shape.
    fn rule<'a>(sheet: &'a str, selector: &str) -> &'a str {
        let start = sheet
            .find(&format!("{selector} {{"))
            .unwrap_or_else(|| panic!("{selector} is in the stylesheet"));
        let rest = &sheet[start..];
        let end = rest.find('}').expect("a closed rule");
        &rest[..end]
    }

    // --- UI round 10 (issue #38): one card, one state, one type scale. ---
    #[test]
    fn every_floating_card_has_the_same_shape() {
        let sheet = css(&Settings::default());
        // One corner on all four, one shadow on the three that are ordinary
        // widgets: a popover's shadow has no alpha under the software
        // renderer, so the Quotes sheet keeps its surface shadow-free.
        for selector in [
            ".command-palette",
            ".key-sheet",
            ".dialog-card",
            "popover.quote-popover > contents",
        ] {
            let body = rule(&sheet, selector);
            assert!(
                body.contains(&format!("border-radius: {CARD_RADIUS}px"))
                    || selector.starts_with("popover"),
                "{selector} has no shared corner"
            );
        }
        for selector in [".command-palette", ".key-sheet", ".dialog-card"] {
            let body = rule(&sheet, selector);
            assert!(
                body.contains("box-shadow: 0 24px 64px"),
                "{selector} has no shared shadow"
            );
        }
        let popover = rule(&sheet, "popover.quote-popover > contents");
        assert!(popover.contains("box-shadow: none"), "{popover}");
    }

    #[test]
    fn floating_card_rows_share_one_grid_without_nested_boxes() {
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            let sheet = css(&settings_for(theme, FontChoice::Serif));

            // One soft corner for every row, on a page and inside a card. A
            // card's rows sit 12 px in, so 12 + 12 keeps its 24 px grid.
            let corner = format!("border-radius: {ROW_RADIUS}px");
            let open_rows = rule(&sheet, ".file-row, .setting-row, .ui-row");
            assert!(open_rows.contains(&corner), "{open_rows}");
            let card_rows = rule(&sheet, ".command-row, .quote-row");
            assert!(card_rows.contains(&corner), "{card_rows}");
            assert!(card_rows.contains("padding: 8px 12px"), "{card_rows}");
            assert!(rule(&sheet, ".command-list").contains("padding: 0 12px"));
            assert!(rule(&sheet, ".quote-list").contains("padding: 8px"));
            let ui_pos = sheet.find(".file-row, .setting-row, .ui-row").unwrap();
            let card_pos = sheet.find(".command-row, .quote-row").unwrap();
            assert!(
                card_pos > ui_pos,
                "card row rule must come after open-page .ui-row"
            );

            // The menu's query, messages and rows share one 24 px grid; the
            // smaller quotes card keeps its parts on 20 px.
            let query_row = rule(&sheet, ".command-query-row");
            assert!(query_row.contains("margin: 0 24px"), "{query_row}");

            let cmd_msg = rule(&sheet, ".command-message");
            assert!(cmd_msg.contains("padding: 20px 24px"), "{cmd_msg}");

            let quote_msg = rule(&sheet, ".quote-message");
            assert!(quote_msg.contains("padding: 20px 20px"), "{quote_msg}");

            let quote_heading = rule(&sheet, ".quote-heading");
            assert!(
                quote_heading.contains("padding: 12px 20px 2px 20px"),
                "{quote_heading}"
            );

            let card_footer = rule(&sheet, ".hint-bar.card-hint-bar");
            assert!(
                card_footer.contains("margin: 0 20px 0 20px"),
                "{card_footer}"
            );

            // Key sheet already has 40 px outer padding, so its footer must
            // reset horizontal inset to align flush with its columns.
            let key_footer = rule(&sheet, ".key-sheet .hint-bar.card-hint-bar");
            assert!(key_footer.contains("margin: 0;"), "{key_footer}");
            assert!(key_footer.contains("padding: 12px 0 0 0"), "{key_footer}");

            // A key is a word, not a drawing of a key: no box, no code font.
            let cap = rule(&sheet, "\n.key-cap");
            assert!(!cap.contains("border"), "{cap}");
            assert!(!cap.contains("background"), "{cap}");
            assert!(!cap.contains("font-family"), "{cap}");
            // On a selected row it still reads (High contrast above all).
            let selected_cap = rule(
                &sheet,
                ".command-row:selected .key-cap,\n.ui-row:selected .key-cap",
            );
            assert!(
                selected_cap.contains(&format!("color: {}", palette.selected_note())),
                "{selected_cap}"
            );
        }
    }

    #[test]
    fn the_sync_state_stays_under_the_page_title() {
        for theme in Theme::ALL {
            let sheet = css(&settings_for(theme, FontChoice::Serif));
            let code = rule(&sheet, ".pairing-code");
            let state = rule(&sheet, ".sync-state");
            assert!(code.contains("font-size: 40px"), "{code}");
            assert!(
                state.contains(&format!("font-size: {STEP_PX}px")),
                "{state}"
            );
            // The instruction under the code is body text, on the scale.
            let sentence = rule(&sheet, ".pairing-sentence");
            assert!(sentence.contains("font-size: 17px"), "{sentence}");
        }
    }

    #[test]
    fn the_document_name_and_the_state_block_use_the_shared_sizes() {
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            let sheet = css(&settings_for(theme, FontChoice::Serif));
            let name = rule(&sheet, ".document-name");
            assert!(name.contains(&format!("color: {}", palette.dim())));
            assert!(name.contains("font-size: 13px"), "{name}");
            let headline = rule(&sheet, ".state-headline");
            assert!(headline.contains("font-size: 23px"), "{headline}");
            let detail = rule(&sheet, ".state-detail");
            assert!(detail.contains("font-size: 15px"), "{detail}");
            assert!(detail.contains(&format!("color: {}", palette.dim())));
        }
    }
    // --- end UI round 10 (issue #38) ---

    #[test]
    fn no_ui_text_is_below_the_hint_floor() {
        for theme in Theme::ALL {
            let sheet = css(&settings_for(theme, FontChoice::Serif));
            for line in sheet.lines() {
                let Some(value) = line.trim().strip_prefix("font-size: ") else {
                    continue;
                };
                let Some(px) = value.strip_suffix("px;") else {
                    continue;
                };
                let px: u32 = px.parse().expect("a pixel size");
                assert!(
                    px >= 13,
                    "{}: the stylesheet asks for {px} px text",
                    theme.label()
                );
            }
        }
    }

    #[test]
    fn the_stylesheet_carries_each_theme_whole() {
        for theme in Theme::ALL {
            let sheet = css(&settings_for(theme, FontChoice::Serif)).to_ascii_lowercase();
            assert!(
                !sheet.contains("#000000"),
                "{}: no pure black",
                theme.label()
            );
            assert!(sheet.contains("font-size: 21px"));
            assert!(sheet.contains("dejavu serif"));
            assert!(sheet.contains(&Palette::of(theme).background.to_ascii_lowercase()));
            assert!(sheet.contains(&Palette::of(theme).border.to_ascii_lowercase()));
        }
        assert!(css(&settings_for(Theme::HighContrast, FontChoice::Serif))
            .contains("background-color: #FFFFFF"));
    }

    #[test]
    fn a_fixed_choice_ignores_the_hour_and_automatic_does_not() {
        let fixed = Settings {
            theme: ThemeChoice::Mist,
            ..Settings::default()
        };
        assert_eq!(palette(&fixed).background, "#1E2026");
        let automatic = Settings::default();
        assert_eq!(
            Palette::of(automatic.theme_at(12)).background,
            "#FBFAF7",
            "the default day theme is Light"
        );
        assert_eq!(
            Palette::of(automatic.theme_at(22)).background,
            "#121318",
            "the default night theme is Dark"
        );
    }

    #[test]
    fn automatic_theme_timer_targets_the_exact_next_boundary_plus_one_second() {
        // 2026-01-15 12:00:00 UTC.
        const NOON: i64 = 1_768_478_400;
        let at = |unix: i64, zone: &str| time::at_unix(unix, zone).expect("date");
        // 06:59:30 UTC -> 30 s to 07:00, plus 1 s margin.
        let before_day = at(NOON - 5 * 3600 - 30, "UTC");
        assert_eq!(
            duration_until_next_transition_from(&before_day),
            Duration::from_secs(31)
        );
        // Exactly 07:00:00 -> next boundary is 19:00:00 (12 h), plus margin.
        let morning = at(NOON - 5 * 3600, "UTC");
        assert_eq!(
            duration_until_next_transition_from(&morning),
            Duration::from_secs(12 * 3600 + 1)
        );
        // 18:59:59 -> 1 s to 19:00, plus margin.
        let before_night = at(NOON + 6 * 3600 + 59 * 60 + 59, "UTC");
        assert_eq!(
            duration_until_next_transition_from(&before_night),
            Duration::from_secs(2)
        );
        // 19:00:00 -> tomorrow's 07:00 (12 h), plus margin.
        let night = at(NOON + 7 * 3600, "UTC");
        assert_eq!(
            duration_until_next_transition_from(&night),
            Duration::from_secs(12 * 3600 + 1)
        );
        // A time zone far from UTC uses its own local boundary.
        let tokyo = at(NOON, "Asia/Tokyo"); // 21:00 local -> 07:00 next day (10 h)
        assert_eq!(
            duration_until_next_transition_from(&tokyo),
            Duration::from_secs(10 * 3600 + 1)
        );
        assert!(duration_until_next_theme_change("UTC") > Duration::from_secs(1));
        assert!(duration_until_next_theme_change("UTC") <= Duration::from_secs(12 * 3600 + 61));
    }

    #[test]
    fn the_three_fonts_are_distinct_families() {
        let serif = css(&settings_for(Theme::Light, FontChoice::Serif));
        let sans = css(&settings_for(Theme::Light, FontChoice::Sans));
        let mono = css(&settings_for(Theme::Light, FontChoice::Mono));
        let page = |sheet: &str| rule(sheet, ".carrel-editor, .carrel-editor text").to_owned();
        assert!(page(&serif).contains("DejaVu Serif"));
        assert!(page(&sans).contains("DejaVu Sans\""));
        assert!(page(&mono).contains("DejaVu Sans Mono"));
        // The writer's font is for the page. The interface keeps its own, so a
        // Mono page never turns the device into a terminal.
        let chrome = rule(&mono, "window, .carrel-page");
        assert!(chrome.contains("Inter"), "{chrome}");
        assert!(!chrome.contains("Mono"), "{chrome}");
    }

    #[test]
    fn the_scrollbar_is_hidden_for_typewriter_scrolling() {
        let sheet = css(&Settings::default());
        assert!(sheet.contains("scrollbar"));
        assert!(sheet.contains("opacity: 0"));
    }

    // --- UI round 5 (Editor, issue #32) ---
    #[test]
    fn selected_text_stays_readable_in_every_theme() {
        // The selection is a transient surface over the paper; the ink on it
        // still clears the WCAG AA floor, and it is visibly distinct from the
        // paper so the range can be found.
        for theme in Theme::ALL {
            let palette = Palette::of(theme);
            let ratio = contrast_ratio(palette.text, &palette.text_selection());
            let distinct = contrast_ratio(&palette.text_selection(), palette.background);
            assert!(
                ratio >= 4.5,
                "{}: selected text is only {ratio:.2}:1",
                theme.label()
            );
            assert!(
                distinct >= 1.4,
                "{}: the selection is nearly the paper ({distinct:.2}:1)",
                theme.label()
            );
            // The caret itself must be easy to find on the paper.
            let caret = contrast_ratio(palette.accent, palette.background);
            assert!(
                caret >= 3.0,
                "{}: the caret is only {caret:.2}:1 against the page",
                theme.label()
            );
        }
    }
    // --- end UI round 5 (Editor, issue #32) ---

    #[test]
    fn focus_text_is_ink_at_thirty_five_percent() {
        let colour = Palette::light().focus_text();
        assert!((colour.red() - 28.0 / 255.0).abs() < 1e-6);
        assert!((colour.green() - 29.0 / 255.0).abs() < 1e-6);
        assert!((colour.blue() - 31.0 / 255.0).abs() < 1e-6);
        assert!((colour.alpha() - 0.35).abs() < 1e-6);
        assert_eq!(rgb("#000000"), (0.0, 0.0, 0.0));
        let (r, g, b) = rgb("#8FBFAE");
        assert!((r - 143.0 / 255.0).abs() < f64::EPSILON);
        assert!((g - 191.0 / 255.0).abs() < f64::EPSILON);
        assert!((b - 174.0 / 255.0).abs() < f64::EPSILON);
    }
}
