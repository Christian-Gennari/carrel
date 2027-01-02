//! The first lines of a document, for the small pages on "Your writing".
//!
//! A page shows prose, not Markdown: the marks that the editor hides are left
//! out here too. Only the start of the file is read, so a long book costs no
//! more than a note.

use std::io::Read;
use std::path::Path;

/// Enough for a small page in any language, and one quick read.
pub const READ_BYTES: u64 = 2_048;
/// How much text one small page can show before it fades out.
const BODY_CHARACTERS: usize = 420;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Preview {
    /// The document's first heading, when it starts with one.
    pub heading: String,
    /// The text after it, one paragraph per line.
    pub body: String,
}

/// Read the start of the document at `path`. A file that cannot be read gives
/// an empty page; opening it says what is wrong.
pub fn read(path: &Path) -> Preview {
    let mut bytes = Vec::new();
    let read =
        std::fs::File::open(path).and_then(|file| file.take(READ_BYTES).read_to_end(&mut bytes));
    if read.is_err() {
        return Preview::default();
    }
    let text = String::from_utf8_lossy(&bytes);
    // The cut may fall inside a character.
    preview(text.trim_end_matches('\u{FFFD}'))
}

pub fn preview(text: &str) -> Preview {
    let mut heading = String::new();
    let mut body = String::new();
    let mut characters = 0;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        let words = plain(strip_mark(trimmed));
        if words.is_empty() {
            continue;
        }
        if heading.is_empty() && body.is_empty() && is_heading(trimmed) {
            heading = words;
            continue;
        }
        if !body.is_empty() {
            body.push('\n');
        }
        for character in words.chars() {
            if characters == BODY_CHARACTERS {
                return Preview { heading, body };
            }
            body.push(character);
            characters += 1;
        }
    }
    Preview { heading, body }
}

fn is_heading(line: &str) -> bool {
    let rest = line.trim_start_matches('#');
    rest.len() < line.len() && line.len() - rest.len() <= 6 && rest.starts_with(' ')
}

/// The line without the mark that makes it a heading or a quote.
fn strip_mark(line: &str) -> &str {
    if is_heading(line) {
        return line.trim_start_matches('#').trim();
    }
    line.trim_start_matches(['>', ' '])
}

/// The words of a line: no emphasis marks, and a link by its text alone.
fn plain(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(character) = rest.chars().next() {
        if character == '[' {
            if let Some((words, after)) = link(rest) {
                // A bare footnote mark ("[^1](…)") is not part of the prose.
                if !words.starts_with('^') {
                    out.push_str(&plain(words));
                }
                rest = after;
                continue;
            }
        }
        rest = &rest[character.len_utf8()..];
        match character {
            '*' | '`' => {
                // A list's own star stays: "* milk".
                if character == '*' && out.is_empty() && rest.starts_with(' ') {
                    out.push('–');
                }
            }
            '_' if out.chars().last().is_none_or(|c| !c.is_alphanumeric())
                || rest.chars().next().is_none_or(|c| !c.is_alphanumeric()) => {}
            '-' if out.is_empty() && rest.starts_with(' ') => out.push('–'),
            _ => out.push(character),
        }
    }
    out.trim().to_owned()
}

/// `[words](target)` at the start of `text`: the words, and what follows.
fn link(text: &str) -> Option<(&str, &str)> {
    let close = text.find("](")?;
    let words = &text[1..close];
    if words.contains('[') {
        return None;
    }
    let target = &text[close + 2..];
    let end = target.find(')')?;
    Some((words, &target[end + 1..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_shows_prose_without_marks() {
        let page = preview(
            "# The quiet morning\n\nThe house is **asleep**, and _still_.\n\n> A quote.\n\n- milk\n",
        );
        assert_eq!(page.heading, "The quiet morning");
        assert_eq!(
            page.body,
            "The house is asleep, and still.\nA quote.\n– milk"
        );
    }

    #[test]
    fn links_show_their_words_and_footnotes_disappear() {
        assert_eq!(
            plain("He said [so it goes](nostos:cite/12)[^1](nostos:cite/12). [x] done"),
            "He said so it goes. [x] done"
        );
        assert_eq!(plain("snake_case stays"), "snake_case stays");
    }

    #[test]
    fn a_text_without_a_heading_is_all_body() {
        let page = preview("Dear Anna,\n\n# Later\n");
        assert_eq!(page.heading, "");
        assert_eq!(page.body, "Dear Anna,\nLater");
        assert_eq!(preview(""), Preview::default());
        assert!(!is_heading("#hashtag"));
    }

    #[test]
    fn a_long_text_stops_and_a_cut_character_is_dropped() {
        let long = "ö".repeat(3_000);
        assert_eq!(preview(&long).body.chars().count(), BODY_CHARACTERS);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.md");
        std::fs::write(&path, format!("a{long}")).unwrap();
        assert!(!read(&path).body.contains('\u{FFFD}'));
        assert_eq!(read(&dir.path().join("none.md")), Preview::default());
    }
}
