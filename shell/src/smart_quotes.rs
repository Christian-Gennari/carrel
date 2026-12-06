//! Smart quotes: a typed `"` or `'` becomes the typographic quote of the
//! writer's language. Pure text rules, no GTK; the editor applies them.
//!
//! * The character before the quote decides: at the start of a line, after a
//!   space, an opening bracket, a dash, a slash or another opening quote the
//!   quote opens; everywhere else it closes. Markdown emphasis markers
//!   (`* _ ~`) directly before the quote are skipped first, so `*"word"*`
//!   opens and closes correctly.
//! * `'` after a letter or a digit is always the apostrophe ’ (U+2019), in
//!   every style: `don’t`, `l’amico`, `geht’s`.
//! * Never inside a code span, a fenced code block or a Markdown link
//!   destination.
//!
//! The styles follow the Unicode CLDR quotation marks of each language.

use serde::{Deserialize, Serialize};

use crate::i18n::{tr, trf};
use crate::quote_trigger;

/// The apostrophe, which is also the English closing single quote.
pub const APOSTROPHE: char = '\u{2019}';

/// One set of typographic quotes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QuoteStyle {
    /// “…” and ‘…’: English, Brazilian Portuguese, Danish, Turkish.
    English,
    /// ”…” and ’…’: Swedish.
    Swedish,
    /// „…“ and ‚…‘: German.
    German,
    /// «…» and the apostrophe: French, Italian, Spanish, Portuguese, Norwegian.
    Guillemets,
    /// „…” and the apostrophe: Polish.
    Polish,
}

impl QuoteStyle {
    /// Opening and closing double quote.
    pub fn double(self) -> (char, char) {
        match self {
            Self::English => ('“', '”'),
            Self::Swedish => ('”', '”'),
            Self::German => ('„', '“'),
            Self::Guillemets => ('«', '»'),
            Self::Polish => ('„', '”'),
        }
    }

    /// Opening and closing single quote. Styles whose inner quotes are double
    /// quotes have no single quote to type: `'` is always the apostrophe.
    pub fn single(self) -> (char, char) {
        match self {
            Self::English => ('‘', '’'),
            Self::Swedish => ('’', '’'),
            Self::German => ('‚', '‘'),
            Self::Guillemets | Self::Polish => (APOSTROPHE, APOSTROPHE),
        }
    }

    /// A sample for the Settings row: `“…”`.
    pub fn sample(self) -> String {
        let (open, close) = self.double();
        format!("{open}…{close}")
    }

    /// The style that goes with a keyboard layout code from
    /// `locale::KEYBOARDS` (`"se"`, `"se(mac)"`, …). An unknown layout is
    /// English.
    pub fn for_keyboard(code: &str) -> Self {
        let base = code.split('(').next().unwrap_or("").trim();
        match base.to_ascii_lowercase().as_str() {
            "se" => Self::Swedish,
            "de" => Self::German,
            "fr" | "es" | "it" | "pt" | "no" => Self::Guillemets,
            "pl" => Self::Polish,
            // us, gb, br, dk, tr and anything else.
            _ => Self::English,
        }
    }
}

/// What the writer picked on the Quotes row in Settings.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QuoteChoice {
    /// The style of the keyboard layout.
    #[default]
    Automatic,
    English,
    Swedish,
    German,
    Guillemets,
    Polish,
    /// Straight quotes, as typed.
    Off,
}

impl QuoteChoice {
    /// The order the Settings row walks in.
    pub const ALL: [Self; 7] = [
        Self::Automatic,
        Self::English,
        Self::Swedish,
        Self::German,
        Self::Guillemets,
        Self::Polish,
        Self::Off,
    ];

    /// The style to type with, or `None` when smart quotes are off.
    pub fn style(self, keyboard: &str) -> Option<QuoteStyle> {
        match self {
            Self::Automatic => Some(QuoteStyle::for_keyboard(keyboard)),
            Self::English => Some(QuoteStyle::English),
            Self::Swedish => Some(QuoteStyle::Swedish),
            Self::German => Some(QuoteStyle::German),
            Self::Guillemets => Some(QuoteStyle::Guillemets),
            Self::Polish => Some(QuoteStyle::Polish),
            Self::Off => None,
        }
    }

    /// The value on the Settings row: the quotes themselves, which read the
    /// same in every language, and a word for Automatic and Off.
    pub fn label(self, keyboard: &str) -> String {
        match (self, self.style(keyboard)) {
            (Self::Off, _) | (_, None) => tr("value.off").to_owned(),
            (Self::Automatic, Some(style)) => {
                trf("value.quotes_automatic", &[("quotes", &style.sample())])
            }
            (_, Some(style)) => style.sample(),
        }
    }

    pub fn cycled(self, delta: i32) -> Self {
        let len = Self::ALL.len() as i32;
        let index = Self::ALL.iter().position(|c| *c == self).unwrap_or(0) as i32;
        Self::ALL[((index + delta.signum()).rem_euclid(len)) as usize]
    }
}

/// Whether `character` is a quote that the writer types straight.
pub fn is_straight(character: char) -> bool {
    character == '"' || character == '\''
}

/// The typographic quote for `typed`, given `before`, the text of the line
/// before the quote. `None` when `typed` is not a straight quote.
pub fn convert(style: QuoteStyle, typed: char, before: &str) -> Option<char> {
    if !is_straight(typed) {
        return None;
    }
    // The character that decides, after the emphasis markers that hug a word.
    let previous = before.chars().rev().find(|c| !matches!(c, '*' | '_' | '~'));
    let raw_previous = before.chars().next_back();
    let opens = match previous {
        None => true,
        Some(character) => opens_after(character),
    };
    if typed == '"' {
        let (open, close) = style.double();
        return Some(if opens { open } else { close });
    }
    let (open, close) = style.single();
    // Directly after a letter or digit, `'` is an apostrophe: `don't`, `90's`.
    // An emphasis marker in between means a closing quote instead (`*so*'`).
    // Where the closing quote is not the apostrophe (German ‚…‘), a single
    // quote still open on the line closes instead.
    if raw_previous.is_some_and(char::is_alphanumeric) {
        let still_open = open != close
            && close != APOSTROPHE
            && before
                .rfind(open)
                .is_some_and(|at| !before[at..].contains(close));
        return Some(if still_open { close } else { APOSTROPHE });
    }
    Some(if opens { open } else { close })
}

/// Whether a quote directly after `character` opens.
fn opens_after(character: char) -> bool {
    character.is_whitespace()
        || matches!(
            character,
            '(' | '['
                | '{'
                | '<'
                | '/'
                | '—'
                | '–'
                | '“'
                | '‘'
                | '„'
                | '‚'
                | '«'
                | '‹'
                | '"'
                | '\''
        )
}

/// Whether a quote typed at character `offset` of `text` should stay
/// straight: inside code, or inside a Markdown link destination
/// (`[text](…)`), where it is part of an address.
pub fn keep_straight(text: &str, offset: usize) -> bool {
    if quote_trigger::in_code(text, offset) {
        return true;
    }
    let line_start = text
        .chars()
        .take(offset)
        .collect::<Vec<_>>()
        .iter()
        .rposition(|c| *c == '\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let before: String = text
        .chars()
        .skip(line_start)
        .take(offset - line_start)
        .collect();
    in_link_destination(&before)
}

/// Whether the end of `before` is inside an unclosed `](…` or `<…`
/// autolink.
fn in_link_destination(before: &str) -> bool {
    if let Some(start) = before.rfind("](") {
        if !before[start..].contains(')') {
            return true;
        }
    }
    if let Some(start) = before.rfind('<') {
        let rest = &before[start + 1..];
        if !rest.contains('>') && !rest.contains(char::is_whitespace) && !rest.is_empty() {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Type `text` with straight quotes in `style`, converting each quote
    /// as the editor does.
    fn typed(style: QuoteStyle, text: &str) -> String {
        let mut out = String::new();
        for character in text.chars() {
            let line = out.rsplit('\n').next().unwrap_or("").to_owned();
            if is_straight(character) && !keep_straight(&out, out.chars().count()) {
                out.push(convert(style, character, &line).unwrap());
            } else {
                out.push(character);
            }
        }
        out
    }

    #[test]
    fn english_opens_and_closes() {
        let style = QuoteStyle::English;
        assert_eq!(typed(style, r#""Hello," she said."#), "“Hello,” she said.");
        assert_eq!(typed(style, "'single' quotes"), "‘single’ quotes");
        assert_eq!(
            typed(style, r#"He said "it's 'fine'.""#),
            "He said “it’s ‘fine’.”"
        );
        assert_eq!(typed(style, r#"("a") ["b"] {"c"}"#), "(“a”) [“b”] {“c”}");
        assert_eq!(typed(style, r#"x—"y"–"z""#), "x—“y”–“z”");
        assert_eq!(typed(style, r#"and/"or""#), "and/“or”");
        assert_eq!(typed(style, "\"one\"\n\"two\""), "“one”\n“two”");
        assert_eq!(typed(style, "a\u{00A0}\"b\""), "a\u{00A0}“b”");
    }

    #[test]
    fn swedish_uses_the_same_mark_at_both_ends() {
        let style = QuoteStyle::Swedish;
        assert_eq!(typed(style, r#""Hej", sa hon."#), "”Hej”, sa hon.");
        assert_eq!(typed(style, "'inre' citat"), "’inre’ citat");
        assert_eq!(typed(style, "Christian's"), "Christian’s");
    }

    #[test]
    fn german_opens_low_and_closes_high() {
        let style = QuoteStyle::German;
        assert_eq!(typed(style, r#"Er sagt "Hallo"."#), "Er sagt „Hallo“.");
        assert_eq!(typed(style, "'so' geht's"), "‚so‘ geht’s");
        assert_eq!(typed(style, "'Ja!'"), "‚Ja!‘");
        assert_eq!(typed(style, "Wie geht's?"), "Wie geht’s?");
    }

    #[test]
    fn guillemets_and_apostrophes() {
        let style = QuoteStyle::Guillemets;
        assert_eq!(
            typed(style, r#"Disse "ciao" a l'amico."#),
            "Disse «ciao» a l’amico."
        );
        assert_eq!(typed(style, "'sto"), "’sto");
        assert_eq!(typed(style, r#"Il dit "bonjour"."#), "Il dit «bonjour».");
    }

    #[test]
    fn polish_opens_low_and_closes_high() {
        let style = QuoteStyle::Polish;
        assert_eq!(typed(style, r#"Powiedział "tak"."#), "Powiedział „tak”.");
    }

    #[test]
    fn an_apostrophe_after_a_letter_or_digit_in_every_style() {
        for style in [
            QuoteStyle::English,
            QuoteStyle::Swedish,
            QuoteStyle::German,
            QuoteStyle::Guillemets,
            QuoteStyle::Polish,
        ] {
            assert_eq!(typed(style, "don't"), "don’t", "{style:?}");
            assert_eq!(typed(style, "the 1990's"), "the 1990’s", "{style:?}");
            assert_eq!(typed(style, "Åsa's"), "Åsa’s", "{style:?}");
        }
    }

    #[test]
    fn markdown_emphasis_markers_are_skipped() {
        let style = QuoteStyle::English;
        assert_eq!(typed(style, r#"*"word"*"#), "*“word”*");
        assert_eq!(typed(style, r#"a **"b"** c"#), "a **“b”** c");
        assert_eq!(typed(style, r#"> "quoted""#), "> “quoted”");
        assert_eq!(typed(style, r#"- "item""#), "- “item”");
    }

    #[test]
    fn nested_quotes_open_after_an_opening_quote() {
        let style = QuoteStyle::English;
        assert_eq!(typed(style, r#""'Nested'""#), "“‘Nested’”");
    }

    #[test]
    fn code_and_link_destinations_stay_straight() {
        let style = QuoteStyle::English;
        assert_eq!(
            typed(style, r#"Run `echo "hi"` now"#),
            r#"Run `echo "hi"` now"#
        );
        assert_eq!(
            typed(style, "```\nlet s = \"x\";\n```\n\"after\""),
            "```\nlet s = \"x\";\n```\n“after”"
        );
        assert_eq!(
            typed(style, r#"[a "link"](http://x.org/?q="y") "z""#),
            r#"[a “link”](http://x.org/?q="y") “z”"#
        );
        assert_eq!(
            typed(style, r#"<http://x/"a"> "b""#),
            r#"<http://x/"a"> “b”"#
        );
    }

    #[test]
    fn known_misses_are_recorded() {
        // The rule cannot tell these from quotes; Ctrl+Z gives back the
        // straight quote. Recorded so a change to the rule is a choice.
        let style = QuoteStyle::English;
        assert_eq!(typed(style, "in '90"), "in ‘90"); // should be ’90
        assert_eq!(typed(style, r#"5'10""#), "5’10”"); // feet and inches
                                                       // German: an apostrophe inside an open ‚…‘ is taken for its end.
        assert_eq!(typed(QuoteStyle::German, "'geht's'"), "‚geht‘s’"); // ‚geht’s‘
    }

    #[test]
    fn other_characters_are_not_converted() {
        assert_eq!(convert(QuoteStyle::English, 'a', ""), None);
        assert_eq!(convert(QuoteStyle::English, '“', ""), None);
    }

    #[test]
    fn automatic_follows_the_keyboard_layout() {
        let cases = [
            ("us", QuoteStyle::English),
            ("gb", QuoteStyle::English),
            ("de", QuoteStyle::German),
            ("fr", QuoteStyle::Guillemets),
            ("es", QuoteStyle::Guillemets),
            ("it", QuoteStyle::Guillemets),
            ("pt", QuoteStyle::Guillemets),
            ("br", QuoteStyle::English),
            ("se", QuoteStyle::Swedish),
            ("se(mac)", QuoteStyle::Swedish),
            ("no", QuoteStyle::Guillemets),
            ("dk", QuoteStyle::English),
            ("pl", QuoteStyle::Polish),
            ("tr", QuoteStyle::English),
        ];
        for (code, style) in cases {
            assert_eq!(
                QuoteChoice::Automatic.style(code),
                Some(style),
                "layout {code}"
            );
        }
        // Every supported layout has a case above.
        for (code, _) in crate::locale::KEYBOARDS {
            assert!(cases.iter().any(|(c, _)| c == code), "layout {code}");
        }
        assert_eq!(QuoteChoice::Off.style("se"), None);
        assert_eq!(QuoteChoice::German.style("se"), Some(QuoteStyle::German));
    }

    #[test]
    fn the_choice_cycles_through_every_value() {
        let mut choice = QuoteChoice::Automatic;
        let mut seen = Vec::new();
        for _ in 0..QuoteChoice::ALL.len() {
            seen.push(choice);
            choice = choice.cycled(1);
        }
        assert_eq!(seen, QuoteChoice::ALL);
        assert_eq!(choice, QuoteChoice::Automatic);
        assert_eq!(QuoteChoice::Automatic.cycled(-1), QuoteChoice::Off);
    }

    #[test]
    fn the_choice_reads_and_writes_kebab_case() {
        let json = serde_json::to_string(&QuoteChoice::Guillemets).unwrap();
        assert_eq!(json, "\"guillemets\"");
        let back: QuoteChoice = serde_json::from_str("\"off\"").unwrap();
        assert_eq!(back, QuoteChoice::Off);
    }
}
