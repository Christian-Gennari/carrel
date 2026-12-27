//! The trash: deleted files and folders kept under `.carrel/trash/` until the
//! writer restores or empties them.
//!
//! A trash entry is one directory `<trash>/<stamp>/` (the stamp is Unix
//! milliseconds when the writer deleted it). The deleted item sits at
//! `<stamp>/<relative path>`; a small hidden manifest next to it records the
//! original path, whether it was a folder, the deletion time and the journals
//! that were moved with it. The layout before the manifest existed is still
//! read safely: the item is taken from the entry's top level and the deletion
//! time from the stamp's name.
//!
//! Restoring never overwrites an existing file or folder: a clash gets a
//! unique name in the original folder. The item stays in the trash until the
//! move to its destination has succeeded, so a crash during restore leaves
//! either the trashed copy or the restored copy, never neither.

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{collect_files, document, fsutil, Store, StoreError, StoreResult};

/// Hidden manifest inside one trash entry directory.
const META_NAME: &str = ".carrel-trash.json";
const META_VERSION: u32 = 1;

/// One deleted item in the trash, as the Trash screen lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrashEntry {
    /// Opaque id passed back to [`Store::restore_from_trash`].
    pub id: String,
    /// Original path relative to the writing root.
    pub rel: PathBuf,
    /// The deleted item was a folder.
    pub is_dir: bool,
    /// Deletion time in Unix milliseconds.
    pub deleted_at: i64,
    /// Path inside the trash entry directory holding the item.
    stored: PathBuf,
    /// Name of the stamp directory under `.carrel/trash/`.
    entry_dir: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrashMeta {
    #[serde(default)]
    version: u32,
    rel: String,
    is_dir: bool,
    deleted_at: i64,
    #[serde(default)]
    journals: Vec<TrashJournal>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrashJournal {
    /// File name inside the trash entry directory.
    stored: String,
    /// Original path relative to the writing root of the file it belongs to.
    rel: String,
}

impl Store {
    /// Delete by moving into `.carrel/trash/`. Nothing is ever destroyed by
    /// the shell, so a mistaken delete can still be recovered.
    pub fn delete(&self, rel: &Path) -> StoreResult<()> {
        let source = self.resolve(rel)?;
        if !source.exists() {
            return Ok(());
        }
        let is_dir = source.is_dir();
        let mut files = Vec::new();
        if is_dir {
            collect_files(&source, rel, &mut files)?;
        } else {
            files.push(rel.to_path_buf());
        }

        let deleted_at = now_millis();
        let stamp = deleted_at.to_string();
        let trash_root = self.carrel_dir().join("trash");
        let trash_dir = fsutil::unique_path(&trash_root, &stamp, "");
        fs::create_dir_all(&trash_dir)?;

        let target = trash_dir.join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut journals = Vec::new();
        for (index, file_rel) in files.iter().enumerate() {
            let journal = self.journal_path(file_rel);
            if journal.exists() {
                journals.push(TrashJournal {
                    stored: format!("{index:02}-{}", document::journal_id(file_rel)),
                    rel: rel_string(file_rel),
                });
            }
        }
        let meta = TrashMeta {
            version: META_VERSION,
            rel: rel_string(rel),
            is_dir,
            deleted_at,
            journals,
        };
        write_meta(&trash_dir, &meta)?;

        if let Err(error) = fs::rename(&source, &target) {
            let _ = fs::remove_file(trash_dir.join(META_NAME));
            return Err(error.into());
        }
        if let Some(parent) = target.parent() {
            let _ = fsutil::sync_dir(parent);
        }
        let _ = fsutil::sync_dir(&trash_dir);

        for journal in &meta.journals {
            let original = self.journal_path(Path::new(&journal.rel));
            if original.exists() {
                let _ = fs::rename(&original, trash_dir.join(&journal.stored));
            }
        }
        let _ = fsutil::sync_dir(&trash_dir);
        Ok(())
    }

    /// Every item in the trash, most recently deleted first.
    pub fn trash_entries(&self) -> StoreResult<Vec<TrashEntry>> {
        let trash_root = self.carrel_dir().join("trash");
        let read_dir = match fs::read_dir(&trash_root) {
            Ok(read_dir) => read_dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut entries = Vec::new();
        for item in read_dir {
            let item = item?;
            let name = item.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let dir = item.path();
            let metadata = match fs::symlink_metadata(&dir) {
                Ok(metadata) => metadata,
                Err(_) => continue,
            };
            if !metadata.is_dir() {
                continue;
            }
            let fallback_time = metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                .map(|duration| duration.as_millis() as i64)
                .unwrap_or(0);
            read_entry_dir(&name, &dir, fallback_time, &mut entries);
        }
        entries.sort_by(|a, b| {
            b.deleted_at
                .cmp(&a.deleted_at)
                .then_with(|| a.rel.cmp(&b.rel))
        });
        Ok(entries)
    }

    /// Move one trash entry back to its original folder (or a unique name in
    /// that folder when something already uses the name). Never overwrites.
    /// Returns the restored path relative to the writing root.
    pub fn restore_from_trash(&self, id: &str) -> StoreResult<PathBuf> {
        let entry = self
            .trash_entries()?
            .into_iter()
            .find(|entry| entry.id == id)
            .ok_or_else(|| {
                StoreError::Io(io::Error::new(
                    io::ErrorKind::NotFound,
                    "trash item not found",
                ))
            })?;
        let trash_root = self.carrel_dir().join("trash");
        let entry_dir = trash_root.join(&entry.entry_dir);
        let source = entry_dir.join(&entry.stored);
        if !source.exists() {
            return Err(StoreError::Io(io::Error::new(
                io::ErrorKind::NotFound,
                "trash item not found",
            )));
        }

        let source_is_dir = fs::symlink_metadata(&source)
            .map(|metadata| metadata.is_dir())
            .unwrap_or(entry.is_dir);

        let parent_rel = entry
            .rel
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let clash = self.resolve(&entry.rel)?.exists();
        let target_rel = if !clash {
            entry.rel.clone()
        } else if source_is_dir {
            let name = entry
                .rel
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            self.unique_rel_path(&parent_rel, &name, "")?
        } else {
            let stem = entry
                .rel
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_default();
            let extension = entry
                .rel
                .extension()
                .map(|extension| extension.to_string_lossy().to_string())
                .unwrap_or_default();
            self.unique_rel_path(&parent_rel, &stem, &extension)?
        };

        let target = self.resolve(&target_rel)?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
            let _ = fsutil::sync_dir(parent);
        }
        move_no_replace(&source, &target, source_is_dir)?;
        if let Some(parent) = target.parent() {
            let _ = fsutil::sync_dir(parent);
        }

        // Put pending journals back where the restored files look for them.
        if let Ok(bytes) = fs::read(entry_dir.join(META_NAME)) {
            if let Ok(meta) = serde_json::from_slice::<TrashMeta>(&bytes) {
                let original = PathBuf::from(&meta.rel);
                for journal in &meta.journals {
                    let stored = entry_dir.join(&journal.stored);
                    if !stored.exists() {
                        continue;
                    }
                    let rel = PathBuf::from(&journal.rel);
                    let destination_rel = if rel == original {
                        target_rel.clone()
                    } else if let Ok(suffix) = rel.strip_prefix(&original) {
                        target_rel.join(suffix)
                    } else {
                        continue;
                    };
                    let destination = self.journal_path(&destination_rel);
                    if destination.exists() {
                        continue;
                    }
                    if let Some(parent) = destination.parent() {
                        let _ = fs::create_dir_all(parent);
                    }
                    let _ = fs::rename(&stored, &destination);
                }
            }
        }

        // The item has moved safely. Clean up the empty directories and the
        // manifest; leftover unknown files (for example a legacy journal) stay
        // until the writer empties the trash.
        let _ = fs::remove_file(entry_dir.join(META_NAME));
        prune_empty_dirs(&entry_dir, &entry.stored);
        let _ = fs::remove_dir(&entry_dir);
        let _ = fsutil::sync_dir(&trash_root);
        Ok(target_rel)
    }

    /// Erase everything in the trash. Only the writer's explicit action calls
    /// this; nothing in Carrel deletes trash automatically.
    pub fn empty_trash(&self) -> StoreResult<usize> {
        let trash_root = self.carrel_dir().join("trash");
        let read_dir = match fs::read_dir(&trash_root) {
            Ok(read_dir) => read_dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        let mut removed = 0usize;
        for item in read_dir {
            let item = item?;
            let path = item.path();
            let metadata = fs::symlink_metadata(&path)?;
            if metadata.is_dir() {
                fs::remove_dir_all(&path)?;
            } else {
                fs::remove_file(&path)?;
            }
            removed += 1;
        }
        let _ = fsutil::sync_dir(&trash_root);
        Ok(removed)
    }
}

fn read_entry_dir(entry_dir: &str, dir: &Path, fallback_time: i64, out: &mut Vec<TrashEntry>) {
    if let Ok(bytes) = fs::read(dir.join(META_NAME)) {
        if let Ok(meta) = serde_json::from_slice::<TrashMeta>(&bytes) {
            if let Some(rel) = safe_trash_rel(&meta.rel) {
                let stored = rel.clone();
                let item = dir.join(&stored);
                let Ok(metadata) = fs::symlink_metadata(&item) else {
                    // A crash after the item moved out left only the manifest.
                    return;
                };
                let is_dir = metadata.is_dir();
                let deleted_at = if meta.deleted_at > 0 {
                    meta.deleted_at
                } else {
                    fallback_time
                };
                out.push(TrashEntry {
                    id: entry_dir.to_string(),
                    rel,
                    is_dir: is_dir || meta.is_dir,
                    deleted_at,
                    stored,
                    entry_dir: entry_dir.to_string(),
                });
                return;
            }
        }
    }

    // Legacy entry without a manifest: one top-level item was the deleted
    // file/folder; its parent directories were created by delete(). The
    // numeric stamp directory gives the deletion time.
    let stamp_time = parse_stamp_millis(entry_dir).unwrap_or(fallback_time);
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    for item in read_dir.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || is_legacy_journal(&name) {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(item.path()) else {
            continue;
        };
        let stored = PathBuf::from(&name);
        out.push(TrashEntry {
            id: format!("{entry_dir}/{name}"),
            rel: stored.clone(),
            is_dir: metadata.is_dir(),
            deleted_at: stamp_time,
            stored,
            entry_dir: entry_dir.to_string(),
        });
    }
}

fn write_meta(trash_dir: &Path, meta: &TrashMeta) -> StoreResult<()> {
    let json = serde_json::to_vec_pretty(meta).map_err(io::Error::other)?;
    fsutil::atomic_write(&trash_dir.join(META_NAME), &json)?;
    Ok(())
}

/// Move `source` to `target` without ever replacing an existing file. A file
/// is hard-linked first (the link fails atomically when `target` exists), then
/// the trashed name is removed; a directory is renamed after checking that the
/// destination does not exist. A crash at any point leaves one intact copy.
fn move_no_replace(source: &Path, target: &Path, is_dir: bool) -> io::Result<()> {
    if fs::symlink_metadata(target).is_ok() {
        return Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            format!("{} already exists", target.display()),
        ));
    }
    if is_dir {
        return fs::rename(source, target);
    }
    match fs::hard_link(source, target) {
        Ok(()) => match fs::remove_file(source) {
            Ok(()) => Ok(()),
            Err(error) => {
                let _ = fs::remove_file(target);
                Err(error)
            }
        },
        Err(error)
            if error.kind() == io::ErrorKind::Unsupported
                || error.raw_os_error() == Some(1) /* EPERM on filesystems without links */ =>
        {
            if fs::symlink_metadata(target).is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} already exists", target.display()),
                ));
            }
            fs::rename(source, target)
        }
        Err(error) => Err(error),
    }
}

fn prune_empty_dirs(entry_dir: &Path, stored: &Path) {
    let mut current = stored.parent().map(Path::to_path_buf);
    while let Some(parent) = current {
        if parent.as_os_str().is_empty() {
            break;
        }
        let path = entry_dir.join(&parent);
        if path == *entry_dir {
            break;
        }
        if fs::remove_dir(&path).is_err() {
            break;
        }
        current = parent.parent().map(Path::to_path_buf);
    }
}

fn safe_trash_rel(text: &str) -> Option<PathBuf> {
    if text.is_empty() || text.contains('\\') {
        return None;
    }
    let path = PathBuf::from(text);
    if path.is_absolute() {
        return None;
    }
    for component in path.components() {
        match component {
            Component::Normal(name) => {
                if name.to_string_lossy().starts_with('.') {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(path)
}

fn rel_string(rel: &Path) -> String {
    rel.to_string_lossy().replace('\\', "/")
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn parse_stamp_millis(name: &str) -> Option<i64> {
    let digits: String = name.chars().take_while(|ch| ch.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<i64>().ok().filter(|value| *value > 0)
}

fn is_legacy_journal(name: &str) -> bool {
    let Some((prefix, rest)) = name.split_once('-') else {
        return false;
    };
    !prefix.is_empty() && prefix.chars().all(|ch| ch.is_ascii_digit()) && rest.ends_with(".log")
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn delete_records_the_original_path_and_restores_a_file() {
        let (_dir, store) = store();
        store.create_dir(Path::new("Novel")).unwrap();
        store
            .create_file(Path::new("Novel/Chapter one.md"))
            .unwrap();
        fs::write(store.root().join("Novel/Chapter one.md"), "text").unwrap();
        let before = fs::metadata(store.root().join("Novel/Chapter one.md"))
            .unwrap()
            .modified()
            .unwrap();

        store.delete(Path::new("Novel/Chapter one.md")).unwrap();
        let entries = store.trash_entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].rel, PathBuf::from("Novel/Chapter one.md"));
        assert!(!entries[0].is_dir);
        assert!(entries[0].deleted_at > 0);

        let restored = store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(restored, PathBuf::from("Novel/Chapter one.md"));
        assert_eq!(
            fs::read_to_string(store.root().join("Novel/Chapter one.md")).unwrap(),
            "text"
        );
        let after = fs::metadata(store.root().join("Novel/Chapter one.md"))
            .unwrap()
            .modified()
            .unwrap();
        assert_eq!(before, after, "the file timestamp is preserved");
        assert!(store.trash_entries().unwrap().is_empty());
    }

    #[test]
    fn restore_recreates_missing_nested_folders() {
        let (_dir, store) = store();
        store.create_dir(Path::new("Novel/Part one")).unwrap();
        store
            .create_file(Path::new("Novel/Part one/Chapter.md"))
            .unwrap();
        fs::write(store.root().join("Novel/Part one/Chapter.md"), "old").unwrap();
        store
            .delete(Path::new("Novel/Part one/Chapter.md"))
            .unwrap();
        fs::remove_dir_all(store.root().join("Novel")).unwrap();

        let entries = store.trash_entries().unwrap();
        let restored = store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(restored, PathBuf::from("Novel/Part one/Chapter.md"));
        assert!(store.root().join("Novel/Part one").is_dir());
        assert_eq!(
            fs::read_to_string(store.root().join("Novel/Part one/Chapter.md")).unwrap(),
            "old"
        );
    }

    #[test]
    fn restoring_a_file_never_overwrites_a_clashing_file() {
        let (_dir, store) = store();
        store.create_file(Path::new("Notes.md")).unwrap();
        fs::write(store.root().join("Notes.md"), "deleted").unwrap();
        store.delete(Path::new("Notes.md")).unwrap();
        fs::write(store.root().join("Notes.md"), "new current").unwrap();

        let entries = store.trash_entries().unwrap();
        let restored = store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(restored, PathBuf::from("Notes 2.md"));
        assert_eq!(
            fs::read_to_string(store.root().join("Notes.md")).unwrap(),
            "new current"
        );
        assert_eq!(
            fs::read_to_string(store.root().join("Notes 2.md")).unwrap(),
            "deleted"
        );
        assert!(store.trash_entries().unwrap().is_empty());
    }

    #[test]
    fn restoring_a_folder_keeps_its_tree_and_avoids_a_clashing_folder() {
        let (_dir, store) = store();
        store.create_dir(Path::new("Novel/Part")).unwrap();
        store.create_file(Path::new("Novel/Part/one.md")).unwrap();
        store.create_file(Path::new("Novel/two.md")).unwrap();
        fs::write(store.root().join("Novel/Part/one.md"), "one").unwrap();
        fs::write(store.root().join("Novel/two.md"), "two").unwrap();
        store.delete(Path::new("Novel")).unwrap();
        assert!(!store.root().join("Novel").exists());
        store.create_dir(Path::new("Novel")).unwrap();
        fs::write(store.root().join("Novel/new.md"), "new").unwrap();

        let entries = store.trash_entries().unwrap();
        assert!(entries[0].is_dir);
        let restored = store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(restored, PathBuf::from("Novel 2"));
        assert_eq!(
            fs::read_to_string(store.root().join("Novel 2/Part/one.md")).unwrap(),
            "one"
        );
        assert_eq!(
            fs::read_to_string(store.root().join("Novel 2/two.md")).unwrap(),
            "two"
        );
        assert_eq!(
            fs::read_to_string(store.root().join("Novel/new.md")).unwrap(),
            "new"
        );
    }

    #[test]
    fn a_failed_restore_leaves_the_trashed_copy_and_existing_file_intact() {
        let (_dir, store) = store();
        store.create_dir(Path::new("Novel")).unwrap();
        store.create_file(Path::new("Novel/one.md")).unwrap();
        fs::write(store.root().join("Novel/one.md"), "trashed").unwrap();
        store.delete(Path::new("Novel/one.md")).unwrap();
        // Something now blocks the folder the restore must recreate.
        fs::remove_dir(store.root().join("Novel")).unwrap();
        fs::write(store.root().join("Novel"), "a file in the way").unwrap();

        let entries = store.trash_entries().unwrap();
        let error = store.restore_from_trash(&entries[0].id).unwrap_err();
        assert!(matches!(error, StoreError::Io(_)), "{error}");
        assert_eq!(
            fs::read_to_string(store.root().join("Novel")).unwrap(),
            "a file in the way"
        );
        let entries = store.trash_entries().unwrap();
        assert_eq!(entries.len(), 1, "the trashed copy is still there");
        assert!(store
            .carrel_dir()
            .join("trash")
            .join(&entries[0].entry_dir)
            .join(&entries[0].stored)
            .is_file());

        fs::remove_file(store.root().join("Novel")).unwrap();
        let restored = store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(restored, PathBuf::from("Novel/one.md"));
        assert_eq!(
            fs::read_to_string(store.root().join("Novel/one.md")).unwrap(),
            "trashed"
        );
    }

    #[test]
    fn restore_moves_the_pending_journal_back() {
        let (_dir, store) = store();
        store.create_dir(Path::new("Novel")).unwrap();
        store.create_file(Path::new("Novel/one.md")).unwrap();
        let journal = store.journal_path(Path::new("Novel/one.md"));
        fs::write(&journal, b"pending").unwrap();
        store.delete(Path::new("Novel/one.md")).unwrap();
        assert!(!journal.exists());

        let entries = store.trash_entries().unwrap();
        store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(fs::read(&journal).unwrap(), b"pending");
    }

    #[test]
    fn a_folder_restore_puts_nested_journals_back_at_the_new_path() {
        let (_dir, store) = store();
        store.create_dir(Path::new("Novel")).unwrap();
        store.create_file(Path::new("Novel/one.md")).unwrap();
        store.create_file(Path::new("Novel/two.md")).unwrap();
        for name in ["Novel/one.md", "Novel/two.md"] {
            fs::write(store.journal_path(Path::new(name)), b"pending").unwrap();
        }
        store.delete(Path::new("Novel")).unwrap();
        store.create_dir(Path::new("Novel")).unwrap();
        fs::write(store.root().join("Novel/new.md"), "new").unwrap();

        let entries = store.trash_entries().unwrap();
        let restored = store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(restored, PathBuf::from("Novel 2"));
        assert_eq!(
            fs::read(store.journal_path(Path::new("Novel 2/one.md"))).unwrap(),
            b"pending"
        );
        assert_eq!(
            fs::read(store.journal_path(Path::new("Novel 2/two.md"))).unwrap(),
            b"pending"
        );
    }

    #[test]
    fn legacy_trash_entries_are_listed_and_restored_safely() {
        let (_dir, store) = store();
        let trash = store.carrel_dir().join("trash");
        fs::create_dir_all(trash.join("1700000000123/Novel")).unwrap();
        fs::write(trash.join("1700000000123/Novel/Old.md"), "old").unwrap();
        fs::write(trash.join("1700000000123/00-old-0000000000000000.log"), "j").unwrap();
        fs::create_dir_all(trash.join("recovery")).unwrap();
        fs::write(trash.join("recovery/Old?.md"), "legacy").unwrap();

        let entries = store.trash_entries().unwrap();
        assert_eq!(entries.len(), 2);
        let stamped = entries
            .iter()
            .find(|entry| entry.rel == Path::new("Novel"))
            .unwrap();
        assert!(stamped.is_dir);
        assert_eq!(stamped.deleted_at, 1700000000123);
        let recovery = entries
            .iter()
            .find(|entry| entry.rel == Path::new("Old?.md"))
            .unwrap();
        assert!(!recovery.is_dir);
        assert!(recovery.deleted_at > 0);

        let restored = store.restore_from_trash(&stamped.id).unwrap();
        assert_eq!(restored, PathBuf::from("Novel"));
        assert_eq!(
            fs::read_to_string(store.root().join("Novel/Old.md")).unwrap(),
            "old"
        );
        let restored = store.restore_from_trash(&recovery.id).unwrap();
        assert_eq!(restored, PathBuf::from("Old?.md"));
        assert_eq!(
            fs::read_to_string(store.root().join("Old?.md")).unwrap(),
            "legacy"
        );
    }

    #[test]
    fn empty_trash_erases_every_entry_and_nothing_else() {
        let (_dir, store) = store();
        store.create_file(Path::new("Keep.md")).unwrap();
        fs::write(store.root().join("Keep.md"), "keep").unwrap();
        store.create_file(Path::new("Gone.md")).unwrap();
        store.delete(Path::new("Gone.md")).unwrap();
        store.create_dir(Path::new("Novel")).unwrap();
        store.delete(Path::new("Novel")).unwrap();
        assert_eq!(store.trash_entries().unwrap().len(), 2);

        let removed = store.empty_trash().unwrap();
        assert_eq!(removed, 2);
        assert!(store.trash_entries().unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(store.root().join("Keep.md")).unwrap(),
            "keep"
        );
        assert!(store.restore_from_trash("missing").is_err());
    }

    #[test]
    fn a_crash_after_the_item_moved_out_hides_the_stale_manifest() {
        let (_dir, store) = store();
        store.create_file(Path::new("Note.md")).unwrap();
        store.delete(Path::new("Note.md")).unwrap();
        let entry_dir = store
            .carrel_dir()
            .join("trash")
            .join(&store.trash_entries().unwrap()[0].entry_dir);
        // Simulate a crash after the item was renamed to the writing root.
        fs::rename(entry_dir.join("Note.md"), store.root().join("Note.md")).unwrap();
        assert!(store.trash_entries().unwrap().is_empty());
        assert!(entry_dir.join(META_NAME).exists());
    }
}
