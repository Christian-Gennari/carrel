//! Read the fonts Carrel draws with into memory, away from the main loop.
//!
//! GTK opens a font file when the first word needs it, on the main thread. On
//! a slow USB stick the first bold or italic word then holds the typing for as
//! long as the stick needs (`typing-slow-disk` in `tests/boot/run.py`).

use std::path::{Path, PathBuf};
use std::time::Duration;

const FONTS: &str = "/usr/share/fonts";
/// Start-up reads the disk too; let the editor open first.
const AFTER_START: Duration = Duration::from_secs(2);

/// The styles the screens and the page use, by file name.
const FAMILIES: [(&str, &[&str]); 3] = [
    (
        "Inter-",
        &[
            "Regular",
            "Medium",
            "SemiBold",
            "Bold",
            "Italic",
            "BoldItalic",
        ],
    ),
    (
        "SourceSerif4-",
        &["Regular", "It", "Semibold", "SemiboldIt", "Bold", "BoldIt"],
    ),
    (
        "JetBrainsMono-",
        &["Regular", "Italic", "Bold", "BoldItalic"],
    ),
];

/// Bring the files into the page cache on a thread of its own.
pub fn warm() {
    std::thread::spawn(|| {
        std::thread::sleep(AFTER_START);
        let mut found = Vec::new();
        collect(Path::new(FONTS), &mut found);
        for path in found {
            // Only the cache matters; a file that cannot be read is GTK's to
            // report.
            let _ = std::fs::read(path);
        }
    });
}

fn collect(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            collect(&path, found);
        } else if path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(is_used)
        {
            found.push(path);
        }
    }
}

fn is_used(stem: &str) -> bool {
    FAMILIES.iter().any(|(family, styles)| {
        stem.strip_prefix(family)
            .is_some_and(|style| styles.contains(&style))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_styles_in_use_are_read() {
        for name in ["Inter-SemiBold", "SourceSerif4-It", "JetBrainsMono-Bold"] {
            assert!(is_used(name), "{name}");
        }
        for name in [
            "InterDisplay-Bold",
            "Inter-Thin",
            "SourceSerif4Caption-It",
            "DejaVuSans",
        ] {
            assert!(!is_used(name), "{name}");
        }
    }

    #[test]
    fn fonts_are_found_in_their_folders() {
        let root = tempfile::tempdir().unwrap();
        let inter = root.path().join("opentype/inter");
        std::fs::create_dir_all(&inter).unwrap();
        for name in ["Inter-Bold.otf", "Inter-Thin.otf"] {
            std::fs::write(inter.join(name), "x").unwrap();
        }
        let mut found = Vec::new();
        collect(root.path(), &mut found);
        assert_eq!(found, [inter.join("Inter-Bold.otf")]);
    }
}
