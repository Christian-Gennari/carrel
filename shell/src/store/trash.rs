//! The trash: deleted files and folders kept under `.carrel/trash/` until the
//! writer restores or empties them.
//!
//! A trash entry is one directory `<trash>/<stamp>/` (the stamp is Unix
//! milliseconds when the writer deleted it). The deleted item sits at
//! `<stamp>/<relative path>`; a small hidden manifest next to it records the
//! original path, whether it was a folder, the deletion time, the journals
//! that were moved with it and, during a restore, the chosen destination.
//! The layout before the manifest existed is still read safely: the item is
//! taken from the entry's top level and the deletion time from the stamp's
//! name.
//!
//! Restoring never overwrites an existing file or folder: a clash gets a
//! unique name in the original folder. Delete stages every entry in a hidden
//! directory and renames it into place only when complete. Restore records its
//! destination before moving the item, writes a durable marker under
//! `.carrel/restored/` so sync knows the file is back, and removes the trash
//! manifest only after journals, marker and directories are synced.

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::{document, fsutil, Store, StoreError, StoreResult};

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
    #[serde(default)]
    restore_target: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct TrashJournal {
    /// File name inside the trash entry directory.
    stored: String,
    /// Original path relative to the writing root of the file it belongs to.
    rel: String,
}

#[derive(Serialize, Deserialize)]
struct RestoredMarker {
    #[serde(default)]
    paths: Vec<String>,
}

impl Store {
    /// Delete by moving into `.carrel/trash/`. Nothing is ever destroyed by
    /// the shell, so a mistaken delete can still be recovered.
    pub fn delete(&self, rel: &Path) -> StoreResult<()> {
        let _guard = self.lock_trash();
        let source = self.resolve(rel)?;
        let source_meta = match fs::symlink_metadata(&source) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let is_dir = source_meta.is_dir();
        let mut files = Vec::new();
        if is_dir {
            collect_regular_files(&source, rel, &mut files)?;
        } else {
            files.push(rel.to_path_buf());
        }

        let deleted_at = now_millis();
        let stamp = deleted_at.to_string();
        let trash_root = self.carrel_dir().join("trash");
        fs::create_dir_all(&trash_root)?;
        let staging = unique_path_no_follow(&trash_root, &format!(".staging-{stamp}"), "");
        fs::create_dir_all(&staging)?;

        let cleanup = |staging: &Path| {
            let _ = fs::remove_dir_all(staging);
            let _ = fsutil::sync_dir(&trash_root);
        };

        let target = staging.join(rel);
        if let Some(parent) = target.parent() {
            if let Err(error) = fs::create_dir_all(parent) {
                cleanup(&staging);
                return Err(error.into());
            }
        }

        let mut journals = Vec::new();
        for (index, file_rel) in files.iter().enumerate() {
            let journal = self.journal_path(file_rel);
            if fs::symlink_metadata(&journal).is_ok() {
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
            restore_target: None,
        };
        if let Err(error) = write_meta(&staging, &meta) {
            cleanup(&staging);
            return Err(error);
        }

        if let Err(error) = fs::rename(&source, &target) {
            cleanup(&staging);
            return Err(error.into());
        }
        if let Some(parent) = target.parent() {
            let _ = fsutil::sync_dir(parent);
        }

        let journal_dir = self.carrel_dir().join("journal");
        let mut moved = Vec::new();
        for journal in &meta.journals {
            let original = self.journal_path(Path::new(&journal.rel));
            if fs::symlink_metadata(&original).is_ok() {
                let stored = staging.join(&journal.stored);
                if let Err(error) = fs::rename(&original, &stored) {
                    rollback_delete(&source, &target, &staging, &moved, &trash_root);
                    return Err(error.into());
                }
                moved.push((original, journal.stored.clone()));
            }
        }
        if let Err(error) = fsutil::sync_dir(&journal_dir).and_then(|()| fsutil::sync_dir(&staging))
        {
            rollback_delete(&source, &target, &staging, &moved, &trash_root);
            return Err(error.into());
        }

        let trash_dir = unique_path_no_follow(&trash_root, &stamp, "");
        if let Err(error) = fs::rename(&staging, &trash_dir) {
            rollback_delete(&source, &target, &staging, &moved, &trash_root);
            return Err(error.into());
        }
        if let Err(error) = fsutil::sync_dir(&trash_root) {
            let _ = fs::rename(&trash_dir, &staging);
            rollback_delete(&source, &target, &staging, &moved, &trash_root);
            return Err(error.into());
        }
        Ok(())
    }

    /// Every item in the trash, most recently deleted first. Unreadable
    /// individual entries are skipped; a root listing failure is an error.
    pub fn trash_entries(&self) -> StoreResult<Vec<TrashEntry>> {
        let trash_root = self.carrel_dir().join("trash");
        let read_dir = match fs::read_dir(&trash_root) {
            Ok(read_dir) => read_dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let mut entries = Vec::new();
        for item in read_dir {
            let item = match item {
                Ok(item) => item,
                Err(_) => continue,
            };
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
            let fallback_time = modified_millis(&metadata);
            let _ = self.read_entry_dir(&name, &dir, fallback_time, &mut entries);
        }
        entries.sort_by(|a, b| {
            b.deleted_at
                .cmp(&a.deleted_at)
                .then_with(|| a.rel.cmp(&b.rel))
        });
        Ok(entries)
    }

    /// True when `.carrel/trash/` contains any child, including hidden
    /// leftovers that `trash_entries()` does not list.
    pub fn trash_has_leftovers(&self) -> StoreResult<bool> {
        let trash_root = self.carrel_dir().join("trash");
        let mut read_dir = match fs::read_dir(&trash_root) {
            Ok(read_dir) => read_dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        Ok(read_dir.next().is_some())
    }

    /// Move one trash entry back to its original folder (or a unique name in
    /// that folder when something already uses the name). Never overwrites.
    /// Returns the restored path relative to the writing root.
    pub fn restore_from_trash(&self, id: &str) -> StoreResult<PathBuf> {
        let _guard = self.lock_trash();
        let trash_root = self.carrel_dir().join("trash");
        let (dir_name, legacy_name) = match id.split_once('/') {
            Some((dir_name, name)) => (dir_name, Some(name.to_string())),
            None => (id, None),
        };
        if !is_safe_component(dir_name) {
            return Err(invalid_trash_item());
        }
        let entry_dir = trash_root.join(dir_name);
        let dir_meta = match fs::symlink_metadata(&entry_dir) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => metadata,
            _ => return Err(invalid_trash_item()),
        };
        let fallback_time = modified_millis(&dir_meta);

        let parsed = read_meta(&entry_dir);
        if let Some(meta) = &parsed {
            if legacy_name.is_none() {
                if let Some(rel) = safe_trash_rel(&meta.rel) {
                    if let Some(target_rel) = self.reconcile_transient(&entry_dir, meta)? {
                        return Ok(target_rel);
                    }
                    check_source_parent(&entry_dir, &rel)?;
                    let source = entry_dir.join(&rel);
                    let source_meta =
                        fs::symlink_metadata(&source).map_err(|_| invalid_trash_item())?;
                    if source_meta.file_type().is_symlink() {
                        return Err(invalid_trash_item());
                    }
                    return self.restore_entry(
                        entry_dir,
                        TrashEntry {
                            id: dir_name.to_string(),
                            rel,
                            is_dir: source_meta.is_dir() || meta.is_dir,
                            deleted_at: if meta.deleted_at > 0 {
                                meta.deleted_at
                            } else {
                                fallback_time
                            },
                            stored: safe_trash_rel(&meta.rel).expect("validated rel"),
                            entry_dir: dir_name.to_string(),
                        },
                        parsed,
                        false,
                    );
                }
            }
        }

        let stored_name = match legacy_name {
            Some(name) => name,
            None => find_legacy_item(&entry_dir).ok_or_else(invalid_trash_item)?,
        };
        if !is_safe_component(&stored_name) {
            return Err(invalid_trash_item());
        }
        let stored = PathBuf::from(&stored_name);
        let source = entry_dir.join(&stored);
        let source_meta = fs::symlink_metadata(&source).map_err(|_| invalid_trash_item())?;
        if source_meta.file_type().is_symlink() {
            return Err(invalid_trash_item());
        }
        let entry = TrashEntry {
            id: id.to_string(),
            rel: stored.clone(),
            is_dir: source_meta.is_dir(),
            deleted_at: parse_stamp_millis(dir_name).unwrap_or(fallback_time),
            stored,
            entry_dir: dir_name.to_string(),
        };
        self.restore_entry(entry_dir, entry, None, true)
    }

    fn restore_entry(
        &self,
        entry_dir: PathBuf,
        entry: TrashEntry,
        existing_meta: Option<TrashMeta>,
        legacy: bool,
    ) -> StoreResult<PathBuf> {
        check_source_parent(&entry_dir, &entry.stored)?;
        let source = entry_dir.join(&entry.stored);
        let source_meta = fs::symlink_metadata(&source).map_err(|_| invalid_trash_item())?;
        if source_meta.file_type().is_symlink() {
            return Err(invalid_trash_item());
        }
        let source_is_dir = source_meta.is_dir();

        let mut meta = existing_meta.unwrap_or_else(|| TrashMeta {
            version: META_VERSION,
            rel: rel_string(&entry.rel),
            is_dir: entry.is_dir,
            deleted_at: entry.deleted_at,
            journals: Vec::new(),
            restore_target: None,
        });
        if legacy {
            if source_is_dir {
                let mut files = Vec::new();
                collect_regular_files(&source, &entry.rel, &mut files)?;
                for file_rel in files {
                    if let Some(journal) = find_legacy_journal(&entry_dir, &file_rel) {
                        meta.journals.push(TrashJournal {
                            stored: journal,
                            rel: rel_string(&file_rel),
                        });
                    }
                }
            } else if let Some(journal) = find_legacy_journal(&entry_dir, &entry.rel) {
                meta.journals.push(TrashJournal {
                    stored: journal,
                    rel: rel_string(&entry.rel),
                });
            }
        }

        // If an earlier restore already linked the item to its destination and
        // crashed before unlinking the trashed name, finish that restore.
        if let Some(recorded) = meta.restore_target.as_deref().and_then(safe_trash_rel) {
            self.check_restore_parent(&recorded)?;
            let target = self.resolve(&recorded)?;
            if let Ok(target_meta) = fs::symlink_metadata(&target) {
                if same_inode(&source_meta, &target_meta) {
                    fs::remove_file(&source)?;
                    let _ = fsutil::sync_dir(&entry_dir);
                    self.finish_restore(&entry_dir, &meta, &recorded)?;
                    return Ok(recorded);
                }
            }
        }

        self.check_restore_parent(&entry.rel)?;
        let parent_rel = entry
            .rel
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let original_exists = match fs::symlink_metadata(self.resolve(&entry.rel)?) {
            Ok(_) => true,
            Err(error) if error.kind() == io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        let target_rel = if !original_exists {
            entry.rel.clone()
        } else if source_is_dir {
            let name = entry
                .rel
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_default();
            self.unique_rel_no_follow(&parent_rel, &name, "")?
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
            self.unique_rel_no_follow(&parent_rel, &stem, &extension)?
        };
        self.prepare_restore_parent(&target_rel)?;

        meta.restore_target = Some(rel_string(&target_rel));
        write_meta(&entry_dir, &meta)?;

        let target = self.resolve(&target_rel)?;
        let restored_files = restored_paths_for_move(&source, source_is_dir, &target_rel)?;
        let marker_path = self.write_restored_marker(&restored_files)?;
        if let Err(error) = move_no_replace(&source, &target, source_is_dir) {
            let _ = fs::remove_file(&marker_path);
            if let Some(parent) = marker_path.parent() {
                let _ = fsutil::sync_dir(parent);
            }
            return Err(error.into());
        }
        if let Some(parent) = target.parent() {
            let _ = fsutil::sync_dir(parent);
        }
        self.finish_restore(&entry_dir, &meta, &target_rel)?;
        Ok(target_rel)
    }

    fn finish_restore(
        &self,
        entry_dir: &Path,
        meta: &TrashMeta,
        target_rel: &Path,
    ) -> StoreResult<()> {
        let target = self.resolve(target_rel)?;
        let target_meta = fs::symlink_metadata(&target)?;
        let mut restored_files = Vec::new();
        if target_meta.is_dir() {
            collect_regular_files(&target, target_rel, &mut restored_files)?;
        } else {
            restored_files.push(target_rel.to_path_buf());
        }

        let original = safe_trash_rel(&meta.rel).unwrap_or_else(|| PathBuf::from(&meta.rel));
        let mut destinations: BTreeMap<PathBuf, (bool, Option<PathBuf>)> = BTreeMap::new();
        for file in &restored_files {
            destinations.insert(file.clone(), (false, None));
        }
        for journal in &meta.journals {
            if !is_safe_component(&journal.stored) {
                continue;
            }
            let Some(journal_rel) = safe_trash_rel(&journal.rel) else {
                continue;
            };
            let destination_rel = if journal_rel == original {
                target_rel.to_path_buf()
            } else if let Ok(suffix) = journal_rel.strip_prefix(&original) {
                target_rel.join(suffix)
            } else {
                continue;
            };
            let stored = entry_dir.join(&journal.stored);
            let stored_valid = match fs::symlink_metadata(&stored) {
                Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
                    continue;
                }
                Ok(_) => true,
                Err(error) if error.kind() == io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            let entry = destinations.entry(destination_rel).or_insert((false, None));
            entry.0 = true;
            entry.1 = stored_valid.then_some(stored);
        }
        for (destination_rel, (owned, stored)) in &destinations {
            self.restore_file_journal(entry_dir, stored.as_deref(), *owned, destination_rel)?;
        }

        self.ensure_restored_marker(&restored_files)?;
        let _ = fsutil::sync_dir(entry_dir);

        let _ = fs::remove_file(entry_dir.join(META_NAME));
        prune_empty_dirs(entry_dir, &original);
        let _ = fs::remove_dir(entry_dir);
        if let Some(parent) = entry_dir.parent() {
            let _ = fsutil::sync_dir(parent);
        }
        Ok(())
    }

    /// Finish a restore whose item already moved (or was linked and crashed
    /// before its trashed name was removed). Returns the restored path when
    /// the manifest was completed.
    fn reconcile_transient(
        &self,
        entry_dir: &Path,
        meta: &TrashMeta,
    ) -> StoreResult<Option<PathBuf>> {
        let Some(target_rel) = meta.restore_target.as_deref().and_then(safe_trash_rel) else {
            return Ok(None);
        };
        let Some(rel) = safe_trash_rel(&meta.rel) else {
            return Ok(None);
        };
        self.check_restore_parent(&target_rel)?;
        check_source_parent(entry_dir, &rel)?;
        let source = entry_dir.join(&rel);
        let target = self.resolve(&target_rel)?;
        let source_meta = fs::symlink_metadata(&source).ok();
        let target_meta = fs::symlink_metadata(&target).ok();
        match (source_meta, target_meta) {
            (None, Some(_)) => {
                self.finish_restore(entry_dir, meta, &target_rel)?;
                Ok(Some(target_rel))
            }
            (Some(source_meta), Some(target_meta))
                if source_meta.is_file()
                    && target_meta.is_file()
                    && same_inode(&source_meta, &target_meta) =>
            {
                fs::remove_file(&source)?;
                let _ = fsutil::sync_dir(entry_dir);
                self.finish_restore(entry_dir, meta, &target_rel)?;
                Ok(Some(target_rel))
            }
            _ => Ok(None),
        }
    }

    fn check_restore_parent(&self, rel: &Path) -> StoreResult<()> {
        let Some(parent) = rel.parent() else {
            return Ok(());
        };
        let mut current = self.root().to_path_buf();
        for component in parent.components() {
            match component {
                Component::Normal(name) => {
                    current.push(name);
                    match fs::symlink_metadata(&current) {
                        Ok(metadata) if metadata.file_type().is_symlink() => {
                            return Err(StoreError::InvalidPath(parent.to_path_buf()));
                        }
                        Ok(metadata) if !metadata.is_dir() => {
                            return Err(StoreError::Io(io::Error::new(
                                io::ErrorKind::NotADirectory,
                                format!("{} is not a directory", current.display()),
                            )));
                        }
                        Ok(_) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                        Err(error) => return Err(error.into()),
                    }
                }
                Component::CurDir => {}
                _ => return Err(StoreError::InvalidPath(parent.to_path_buf())),
            }
        }
        Ok(())
    }

    fn prepare_restore_parent(&self, rel: &Path) -> StoreResult<()> {
        self.check_restore_parent(rel)?;
        if let Some(parent) = rel.parent() {
            fs::create_dir_all(self.root().join(parent))?;
        }
        Ok(())
    }

    fn unique_rel_no_follow(
        &self,
        dir_rel: &Path,
        stem: &str,
        extension: &str,
    ) -> StoreResult<PathBuf> {
        let dir = self.resolve(dir_rel)?;
        let path = unique_path_no_follow(&dir, stem, extension);
        let name = path
            .file_name()
            .map(PathBuf::from)
            .ok_or_else(|| StoreError::InvalidPath(path.clone()))?;
        Ok(if dir_rel.as_os_str().is_empty() {
            name
        } else {
            dir_rel.join(name)
        })
    }

    fn restore_file_journal(
        &self,
        entry_dir: &Path,
        stored: Option<&Path>,
        owned: bool,
        destination_rel: &Path,
    ) -> StoreResult<()> {
        let destination = self.journal_path(destination_rel);
        let journal_dir = self.carrel_dir().join("journal");
        let should_orphan = stored.is_some() || !owned;
        if should_orphan && fs::symlink_metadata(&destination).is_ok() {
            let orphans = journal_dir.join("orphans");
            fs::create_dir_all(&orphans)?;
            let file_name = destination
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
                .unwrap_or_else(|| "journal".to_owned());
            let extension = destination
                .extension()
                .map(|extension| extension.to_string_lossy().to_string())
                .unwrap_or_default();
            let stem = destination
                .file_stem()
                .map(|stem| stem.to_string_lossy().to_string())
                .unwrap_or_else(|| file_name.clone());
            let backup = unique_path_no_follow(&orphans, &stem, &extension);
            fs::rename(&destination, &backup)?;
            fsutil::sync_dir(&journal_dir)?;
            fsutil::sync_dir(&orphans)?;
        }
        if let Some(stored) = stored {
            let valid = fs::symlink_metadata(stored)
                .map(|metadata| metadata.is_file() && !metadata.file_type().is_symlink())
                .unwrap_or(false);
            if valid {
                if let Some(parent) = destination.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::rename(stored, &destination)?;
                if let Some(parent) = destination.parent() {
                    fsutil::sync_dir(parent)?;
                }
                fsutil::sync_dir(entry_dir)?;
            }
        }
        Ok(())
    }

    fn restored_marker_covers(&self, paths: &[PathBuf]) -> StoreResult<bool> {
        let wanted: std::collections::BTreeSet<String> =
            paths.iter().map(|path| rel_string(path)).collect();
        let dir = self.carrel_dir().join("restored");
        let read_dir = match fs::read_dir(&dir) {
            Ok(read_dir) => read_dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(error.into()),
        };
        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let path = item.path();
            let Ok(metadata) = fs::symlink_metadata(&path) else {
                continue;
            };
            if !metadata.is_file() || metadata.file_type().is_symlink() {
                continue;
            }
            let Ok(bytes) = fs::read(&path) else {
                continue;
            };
            let Ok(marker) = serde_json::from_slice::<RestoredMarker>(&bytes) else {
                continue;
            };
            let have: std::collections::BTreeSet<String> = marker.paths.into_iter().collect();
            if wanted.is_subset(&have) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn ensure_restored_marker(&self, paths: &[PathBuf]) -> StoreResult<()> {
        if paths.is_empty() || self.restored_marker_covers(paths)? {
            return Ok(());
        }
        self.write_restored_marker(paths)?;
        Ok(())
    }

    fn write_restored_marker(&self, paths: &[PathBuf]) -> StoreResult<PathBuf> {
        let dir = self.carrel_dir().join("restored");
        fs::create_dir_all(&dir)?;
        if let Some(parent) = dir.parent() {
            let _ = fsutil::sync_dir(parent);
        }
        let stamp = now_millis().to_string();
        let mut seq = 0u64;
        let final_path = loop {
            let candidate = dir.join(format!("{stamp}-{seq}.json"));
            match fs::symlink_metadata(&candidate) {
                Ok(_) => seq += 1,
                Err(error) if error.kind() == io::ErrorKind::NotFound => break candidate,
                Err(error) => return Err(error.into()),
            }
        };
        let marker = RestoredMarker {
            paths: paths.iter().map(|path| rel_string(path)).collect(),
        };
        let json = serde_json::to_vec_pretty(&marker).map_err(io::Error::other)?;
        // Hidden temp file: a full disk removes it on every failure, and a
        // leftover never looks like a marker if it is scanned during a crash.
        fsutil::atomic_write_hidden(&final_path, &json).map_err(StoreError::Io)?;
        Ok(final_path)
    }

    /// Detach the current trash directory for background emptying. Holds the
    /// trash lock only for the fast rename; a new delete writes into the fresh
    /// empty `.carrel/trash/` and is never touched by the purge worker.
    pub fn detach_trash_for_empty(&self) -> StoreResult<usize> {
        let _guard = self.lock_trash();
        let carrel = self.carrel_dir();
        let trash_root = carrel.join("trash");
        let read_dir = match fs::read_dir(&trash_root) {
            Ok(read_dir) => read_dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                fs::create_dir_all(&trash_root)?;
                return Ok(0);
            }
            Err(error) => return Err(error.into()),
        };
        let count = read_dir.flatten().count();
        if count == 0 {
            return Ok(0);
        }
        let stamp = now_millis().to_string();
        let detached = unique_path_no_follow(&carrel, &format!(".trash-emptying-{stamp}"), "");
        fs::rename(&trash_root, &detached)?;
        if let Err(error) = fs::create_dir_all(&trash_root) {
            let _ = fs::rename(&detached, &trash_root);
            return Err(error.into());
        }
        fsutil::sync_dir(&carrel)?;
        Ok(count)
    }

    /// Remove every detached trash directory left by `detach_trash_for_empty`.
    /// This never touches `.carrel/trash/`, so it needs no trash lock.
    pub fn purge_detached_trash(&self) -> StoreResult<()> {
        let carrel = self.carrel_dir();
        let read_dir = match fs::read_dir(&carrel) {
            Ok(read_dir) => read_dir,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let mut removed = false;
        for item in read_dir {
            let item = item?;
            let name = item.file_name().to_string_lossy().to_string();
            if !name.starts_with(".trash-emptying-") {
                continue;
            }
            let path = item.path();
            let metadata = fs::symlink_metadata(&path)?;
            let result = if metadata.is_dir() {
                fs::remove_dir_all(&path)
            } else {
                fs::remove_file(&path)
            };
            match result {
                Ok(()) => removed = true,
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if removed {
            fsutil::sync_dir(&carrel)?;
        }
        Ok(())
    }

    /// Erase everything in the trash. Only the writer's explicit action calls
    /// this; nothing in Carrel deletes trash automatically.
    pub fn empty_trash(&self) -> StoreResult<usize> {
        let count = self.detach_trash_for_empty()?;
        self.purge_detached_trash()?;
        Ok(count)
    }

    fn read_entry_dir(
        &self,
        entry_dir: &str,
        dir: &Path,
        fallback_time: i64,
        out: &mut Vec<TrashEntry>,
    ) -> StoreResult<()> {
        if let Some(meta) = read_meta(dir) {
            if let Some(rel) = safe_trash_rel(&meta.rel) {
                if self.reconcile_transient(dir, &meta)?.is_some() {
                    return Ok(());
                }
                if check_source_parent(dir, &rel).is_err() {
                    return Ok(());
                }
                let item = dir.join(&rel);
                let Ok(metadata) = fs::symlink_metadata(&item) else {
                    return Ok(());
                };
                if metadata.file_type().is_symlink() {
                    return Ok(());
                }
                out.push(TrashEntry {
                    id: entry_dir.to_string(),
                    rel: rel.clone(),
                    is_dir: metadata.is_dir() || meta.is_dir,
                    deleted_at: if meta.deleted_at > 0 {
                        meta.deleted_at
                    } else {
                        fallback_time
                    },
                    stored: rel,
                    entry_dir: entry_dir.to_string(),
                });
                return Ok(());
            }
        }

        let stamp_time = parse_stamp_millis(entry_dir).unwrap_or(fallback_time);
        let Ok(read_dir) = fs::read_dir(dir) else {
            return Ok(());
        };
        for item in read_dir {
            let Ok(item) = item else {
                continue;
            };
            let name = item.file_name().to_string_lossy().to_string();
            if name.starts_with('.') || is_legacy_journal(&name) {
                continue;
            }
            let Ok(metadata) = fs::symlink_metadata(item.path()) else {
                continue;
            };
            if metadata.file_type().is_symlink() {
                continue;
            }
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
        Ok(())
    }
}

fn rollback_delete(
    source: &Path,
    target: &Path,
    staging: &Path,
    moved: &[(PathBuf, String)],
    trash_root: &Path,
) {
    for (path, name) in moved.iter().rev() {
        let _ = fs::rename(staging.join(name), path);
    }
    let _ = fs::rename(target, source);
    let _ = fs::remove_dir_all(staging);
    let _ = fsutil::sync_dir(trash_root);
}

fn restored_paths_for_move(
    source: &Path,
    is_dir: bool,
    target_rel: &Path,
) -> StoreResult<Vec<PathBuf>> {
    if !is_dir {
        return Ok(vec![target_rel.to_path_buf()]);
    }
    let mut inside = Vec::new();
    collect_regular_files(source, Path::new(""), &mut inside)?;
    Ok(inside
        .into_iter()
        .map(|rel| {
            if rel.as_os_str().is_empty() {
                target_rel.to_path_buf()
            } else {
                target_rel.join(rel)
            }
        })
        .collect())
}

fn check_source_parent(entry_dir: &Path, stored: &Path) -> StoreResult<()> {
    let Some(parent) = stored.parent() else {
        return Ok(());
    };
    let mut current = entry_dir.to_path_buf();
    for component in parent.components() {
        match component {
            Component::Normal(name) => {
                current.push(name);
                match fs::symlink_metadata(&current) {
                    Ok(metadata) if metadata.file_type().is_symlink() => {
                        return Err(invalid_trash_item());
                    }
                    Ok(metadata) if !metadata.is_dir() => {
                        return Err(invalid_trash_item());
                    }
                    Ok(_) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                    Err(error) => return Err(error.into()),
                }
            }
            Component::CurDir => {}
            _ => return Err(invalid_trash_item()),
        }
    }
    Ok(())
}

fn invalid_trash_item() -> StoreError {
    StoreError::Io(io::Error::new(
        io::ErrorKind::NotFound,
        "trash item not found",
    ))
}

fn read_meta(dir: &Path) -> Option<TrashMeta> {
    let bytes = fs::read(dir.join(META_NAME)).ok()?;
    let mut meta = serde_json::from_slice::<TrashMeta>(&bytes).ok()?;
    safe_trash_rel(&meta.rel)?;
    meta.journals
        .retain(|journal| is_safe_component(&journal.stored));
    Some(meta)
}

fn write_meta(trash_dir: &Path, meta: &TrashMeta) -> StoreResult<()> {
    let json = serde_json::to_vec_pretty(meta).map_err(io::Error::other)?;
    fsutil::atomic_write(&trash_dir.join(META_NAME), &json)?;
    Ok(())
}

fn modified_millis(metadata: &fs::Metadata) -> i64 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn find_legacy_item(entry_dir: &Path) -> Option<String> {
    let read_dir = fs::read_dir(entry_dir).ok()?;
    for item in read_dir.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        if name.starts_with('.') || is_legacy_journal(&name) {
            continue;
        }
        return Some(name);
    }
    None
}

fn find_legacy_journal(entry_dir: &Path, rel: &Path) -> Option<String> {
    let id = document::journal_id(rel);
    let read_dir = fs::read_dir(entry_dir).ok()?;
    for item in read_dir.flatten() {
        let name = item.file_name().to_string_lossy().to_string();
        let Some((prefix, rest)) = name.split_once('-') else {
            continue;
        };
        if prefix.is_empty() || !prefix.chars().all(|ch| ch.is_ascii_digit()) || rest != id {
            continue;
        }
        let Ok(metadata) = fs::symlink_metadata(item.path()) else {
            continue;
        };
        if metadata.is_file() && !metadata.file_type().is_symlink() {
            return Some(name);
        }
    }
    None
}

fn same_inode(left: &fs::Metadata, right: &fs::Metadata) -> bool {
    left.dev() == right.dev() && left.ino() == right.ino()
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

fn unique_path_no_follow(dir: &Path, stem: &str, extension: &str) -> PathBuf {
    let mut counter = 1u32;
    loop {
        let base = if counter == 1 {
            stem.to_owned()
        } else {
            format!("{stem} {counter}")
        };
        let candidate = if extension.is_empty() {
            dir.join(&base)
        } else {
            dir.join(format!("{base}.{extension}"))
        };
        match fs::symlink_metadata(&candidate) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return candidate,
            _ => counter += 1,
        }
    }
}

fn is_safe_component(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\\')
        && !name.starts_with('.')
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
    rel.components()
        .filter_map(|component| match component {
            Component::Normal(name) => Some(name.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

fn collect_regular_files(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    let read_dir = match fs::read_dir(dir) {
        Ok(read_dir) => read_dir,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    for item in read_dir {
        let item = item?;
        let name = item.file_name();
        if name.to_string_lossy().starts_with('.') {
            continue;
        }
        let child_rel = if rel.as_os_str().is_empty() {
            PathBuf::from(&name)
        } else {
            rel.join(&name)
        };
        let Ok(metadata) = fs::symlink_metadata(item.path()) else {
            continue;
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            collect_regular_files(&item.path(), &child_rel, out)?;
        } else if metadata.is_file() {
            out.push(child_rel);
        }
    }
    Ok(())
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
    use std::io::Read;
    use tempfile::tempdir;

    fn store() -> (tempfile::TempDir, Store) {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        (dir, store)
    }

    #[test]
    fn a_full_disk_delete_keeps_the_file_and_cleans_its_staging() {
        let (_dir, store) = store();
        store.create_file(Path::new("Notes.md")).unwrap();
        fs::write(store.root().join("Notes.md"), "keep me").unwrap();

        let fault = fsutil::enospc_after(&store.carrel_dir().join("trash"), 4);
        let error = store.delete(Path::new("Notes.md")).unwrap_err();
        assert!(matches!(error, StoreError::Io(_)), "{error}");
        assert_eq!(
            fs::read_to_string(store.root().join("Notes.md")).unwrap(),
            "keep me",
            "the original file stays where it is"
        );
        let leftovers: Vec<_> = fs::read_dir(store.carrel_dir().join("trash"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(leftovers.is_empty(), "staging is cleaned up: {leftovers:?}");
        drop(fault);

        store.delete(Path::new("Notes.md")).unwrap();
        assert!(!store.root().join("Notes.md").exists());
        assert_eq!(store.trash_entries().unwrap().len(), 1);
    }

    #[test]
    fn a_full_disk_restore_keeps_both_copies_and_cleans_the_marker_tmp() {
        let (_dir, store) = store();
        store.create_file(Path::new("Notes.md")).unwrap();
        fs::write(store.root().join("Notes.md"), "trashed").unwrap();
        store.delete(Path::new("Notes.md")).unwrap();
        fs::write(store.root().join("Notes.md"), "current").unwrap();
        let entry = store.trash_entries().unwrap().remove(0);

        // The manifest write fails first: neither copy moves.
        let fault = fsutil::enospc(&store.carrel_dir().join("trash"));
        let error = store.restore_from_trash(&entry.id).unwrap_err();
        assert!(matches!(error, StoreError::Io(_)), "{error}");
        assert_eq!(
            fs::read_to_string(store.root().join("Notes.md")).unwrap(),
            "current"
        );
        assert_eq!(store.trash_entries().unwrap().len(), 1);
        drop(fault);

        // The restored marker fails after a partial temp write: the target is
        // still not created, the trash keeps the copy and no temp file leaks.
        let fault = fsutil::enospc_after(&store.carrel_dir().join("restored"), 3);
        let error = store.restore_from_trash(&entry.id).unwrap_err();
        assert!(matches!(error, StoreError::Io(_)), "{error}");
        assert_eq!(
            fs::read_to_string(store.root().join("Notes.md")).unwrap(),
            "current"
        );
        assert!(!store.root().join("Notes 2.md").exists());
        let restored_files: Vec<_> = fs::read_dir(store.carrel_dir().join("restored"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert!(
            restored_files.is_empty(),
            "no marker or temp file is left: {restored_files:?}"
        );
        assert_eq!(store.trash_entries().unwrap().len(), 1);
        drop(fault);

        let restored = store.restore_from_trash(&entry.id).unwrap();
        assert_eq!(restored, PathBuf::from("Notes 2.md"));
        assert_eq!(
            fs::read_to_string(store.root().join("Notes 2.md")).unwrap(),
            "trashed"
        );
        assert_eq!(
            fs::read_to_string(store.root().join("Notes.md")).unwrap(),
            "current"
        );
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
        let markers = restored_markers(&store);
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0], vec!["Novel/Chapter one.md".to_owned()]);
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
        let markers = restored_markers(&store);
        assert_eq!(markers[0], vec!["Notes 2.md".to_owned()]);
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
        let markers = restored_markers(&store);
        assert_eq!(markers.len(), 1);
        assert!(markers[0].contains(&"Novel 2/Part/one.md".to_owned()));
        assert!(markers[0].contains(&"Novel 2/two.md".to_owned()));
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
    fn restore_moves_a_stale_destination_journal_aside() {
        let (_dir, store) = store();
        store.create_file(Path::new("Notes.md")).unwrap();
        fs::write(store.root().join("Notes.md"), "old").unwrap();
        let journal = store.journal_path(Path::new("Notes.md"));
        fs::write(&journal, b"restored-journal").unwrap();
        store.delete(Path::new("Notes.md")).unwrap();

        // A stale journal appeared at the destination after the delete.
        fs::write(&journal, b"stale-journal").unwrap();
        let entries = store.trash_entries().unwrap();
        store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(fs::read(&journal).unwrap(), b"restored-journal");
        let orphans = store.carrel_dir().join("journal/orphans");
        let orphan_files: Vec<_> = fs::read_dir(&orphans)
            .unwrap()
            .map(|item| item.unwrap().path())
            .collect();
        assert_eq!(orphan_files.len(), 1);
        assert_eq!(fs::read(&orphan_files[0]).unwrap(), b"stale-journal");

        // Even with no trashed journal, a stale destination journal is moved
        // aside and never replays onto the restored file.
        fs::remove_file(&journal).unwrap();
        store.delete(Path::new("Notes.md")).unwrap();
        fs::write(&journal, b"another-stale").unwrap();
        let entries = store.trash_entries().unwrap();
        store.restore_from_trash(&entries[0].id).unwrap();
        assert!(
            !journal.exists(),
            "stale journal must not stay at destination"
        );
        let count = fs::read_dir(&orphans).unwrap().count();
        assert_eq!(count, 2);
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
        for name in ["Novel 2/one.md", "Novel 2/two.md"] {
            assert_eq!(
                fs::read(store.journal_path(Path::new(name))).unwrap(),
                b"pending"
            );
        }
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
    fn restoring_a_legacy_single_file_moves_its_matching_journal() {
        let (_dir, store) = store();
        let trash = store.carrel_dir().join("trash/1700000000456");
        fs::create_dir_all(&trash).unwrap();
        fs::write(trash.join("old.md"), "old text").unwrap();
        let journal_id = document::journal_id(Path::new("old.md"));
        fs::write(trash.join(format!("00-{journal_id}")), b"legacy-journal").unwrap();

        let entries = store.trash_entries().unwrap();
        assert_eq!(entries.len(), 1);
        store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(
            fs::read(store.journal_path(Path::new("old.md"))).unwrap(),
            b"legacy-journal"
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
    fn delete_after_detach_survives_background_purge() {
        let (_dir, store) = store();
        for index in 0..20 {
            let name = format!("Old{index}.md");
            store.create_file(Path::new(&name)).unwrap();
            store.delete(Path::new(&name)).unwrap();
        }
        assert_eq!(store.detach_trash_for_empty().unwrap(), 20);
        let detached = store.detach_trash_for_empty().unwrap();
        assert_eq!(detached, 0);

        let purger = store.clone();
        let purge = std::thread::spawn(move || purger.purge_detached_trash());
        store.create_file(Path::new("New.md")).unwrap();
        fs::write(store.root().join("New.md"), "new").unwrap();
        store.delete(Path::new("New.md")).unwrap();
        purge.join().unwrap().unwrap();

        let hidden: Vec<_> = fs::read_dir(store.carrel_dir())
            .unwrap()
            .flatten()
            .filter(|item| {
                item.file_name()
                    .to_string_lossy()
                    .starts_with(".trash-emptying-")
            })
            .collect();
        assert!(hidden.is_empty(), "the detached trash was purged");
        let entries = store.trash_entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].rel, PathBuf::from("New.md"));
        let restored = store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(restored, PathBuf::from("New.md"));
        assert_eq!(
            fs::read_to_string(store.root().join("New.md")).unwrap(),
            "new"
        );
    }

    #[test]
    fn a_crash_after_the_journal_moved_does_not_orphan_it() {
        let (_dir, store) = store();
        store.create_file(Path::new("Note.md")).unwrap();
        fs::write(store.root().join("Note.md"), "text").unwrap();
        let journal = store.journal_path(Path::new("Note.md"));
        fs::write(&journal, b"pending").unwrap();
        store.delete(Path::new("Note.md")).unwrap();
        let entry = store.trash_entries().unwrap().remove(0);
        let entry_dir = store.carrel_dir().join("trash").join(&entry.entry_dir);
        let mut meta = read_meta(&entry_dir).unwrap();
        meta.restore_target = Some("Note.md".to_owned());
        write_meta(&entry_dir, &meta).unwrap();
        // Crash after the file and its journal moved, before META_NAME removal.
        fs::rename(entry_dir.join("Note.md"), store.root().join("Note.md")).unwrap();
        let stored = meta.journals[0].stored.clone();
        fs::rename(entry_dir.join(&stored), &journal).unwrap();

        assert!(store.trash_entries().unwrap().is_empty());
        assert_eq!(fs::read(&journal).unwrap(), b"pending");
        let orphans = store.carrel_dir().join("journal/orphans");
        assert!(
            !orphans.exists() || fs::read_dir(&orphans).unwrap().next().is_none(),
            "the restored journal must not be moved to orphans"
        );
    }

    #[test]
    fn restoring_a_legacy_folder_moves_its_matching_journals() {
        let (_dir, store) = store();
        let trash = store.carrel_dir().join("trash/1700000000999");
        fs::create_dir_all(trash.join("Novel/Part")).unwrap();
        fs::write(trash.join("Novel/Part/one.md"), "one").unwrap();
        let journal_id = document::journal_id(Path::new("Novel/Part/one.md"));
        fs::write(trash.join(format!("00-{journal_id}")), b"folder-journal").unwrap();

        let entries = store.trash_entries().unwrap();
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_dir);
        store.restore_from_trash(&entries[0].id).unwrap();
        assert_eq!(
            fs::read(store.journal_path(Path::new("Novel/Part/one.md"))).unwrap(),
            b"folder-journal"
        );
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

    #[test]
    fn a_crash_mid_restore_recovers_the_journal_and_finishes() {
        let (_dir, store) = store();
        store.create_file(Path::new("Note.md")).unwrap();
        fs::write(store.root().join("Note.md"), "text").unwrap();
        let journal = store.journal_path(Path::new("Note.md"));
        fs::write(&journal, b"pending").unwrap();
        store.delete(Path::new("Note.md")).unwrap();
        let entry = store.trash_entries().unwrap().remove(0);
        let entry_dir = store.carrel_dir().join("trash").join(&entry.entry_dir);
        let mut meta = read_meta(&entry_dir).unwrap();
        meta.restore_target = Some("Note.md".to_owned());
        write_meta(&entry_dir, &meta).unwrap();
        // Simulate a crash after the file moved but before journals and marker.
        fs::rename(entry_dir.join("Note.md"), store.root().join("Note.md")).unwrap();

        assert!(store.trash_entries().unwrap().is_empty());
        assert_eq!(fs::read(&journal).unwrap(), b"pending");
        assert!(!entry_dir.join(META_NAME).exists());
        let markers = restored_markers(&store);
        assert_eq!(markers.len(), 1);
        assert_eq!(markers[0], vec!["Note.md".to_owned()]);
    }

    #[test]
    fn restore_rejects_a_symlinked_parent_folder() {
        let (_dir, store) = store();
        let trash = store.carrel_dir().join("trash/1700000000789");
        fs::create_dir_all(&trash).unwrap();
        fs::write(trash.join("Note.md"), "text").unwrap();
        let outside = tempdir().unwrap();
        fs::create_dir_all(outside.path().join("Link")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("Link"), store.root().join("Link")).unwrap();
        let mut meta = TrashMeta {
            version: META_VERSION,
            rel: "Link/Note.md".to_owned(),
            is_dir: false,
            deleted_at: 1700000000789,
            journals: Vec::new(),
            restore_target: None,
        };
        write_meta(&trash, &meta).unwrap();
        // Put the item at its nested relative path inside the entry.
        fs::create_dir_all(trash.join("Link")).unwrap();
        fs::rename(trash.join("Note.md"), trash.join("Link/Note.md")).unwrap();
        meta.rel = "Link/Note.md".to_owned();
        write_meta(&trash, &meta).unwrap();

        let entries = store.trash_entries().unwrap();
        assert_eq!(entries.len(), 1);
        let error = store.restore_from_trash(&entries[0].id).unwrap_err();
        assert!(matches!(error, StoreError::InvalidPath(_)), "{error}");
        assert!(!outside.path().join("Link/Note.md").exists());
        assert!(trash.join("Link/Note.md").is_file());
    }

    #[test]
    fn a_crash_after_hard_link_finishes_the_restore_at_the_same_name() {
        let (_dir, store) = store();
        store.create_file(Path::new("Note.md")).unwrap();
        fs::write(store.root().join("Note.md"), "text").unwrap();
        store.delete(Path::new("Note.md")).unwrap();
        let entry = store.trash_entries().unwrap().remove(0);
        let entry_dir = store.carrel_dir().join("trash").join(&entry.entry_dir);
        let mut meta = read_meta(&entry_dir).unwrap();
        meta.restore_target = Some("Note.md".to_owned());
        write_meta(&entry_dir, &meta).unwrap();
        // Crash after hard_link(source, target) and before remove_file(source).
        let source = entry_dir.join("Note.md");
        fs::hard_link(&source, store.root().join("Note.md")).unwrap();

        let restored = store.restore_from_trash(&entry.id).unwrap();
        assert_eq!(restored, PathBuf::from("Note.md"));
        assert!(!source.exists());
        assert_eq!(
            fs::read_to_string(store.root().join("Note.md")).unwrap(),
            "text"
        );
        assert!(store.trash_entries().unwrap().is_empty());
        assert_eq!(restored_markers(&store)[0], vec!["Note.md".to_owned()]);
    }

    fn restored_markers(store: &Store) -> Vec<Vec<String>> {
        let dir = store.carrel_dir().join("restored");
        let mut paths: Vec<_> = match fs::read_dir(&dir) {
            Ok(read_dir) => read_dir.flatten().map(|item| item.path()).collect(),
            Err(_) => Vec::new(),
        };
        paths.sort();
        paths
            .into_iter()
            .map(|path| {
                let mut text = String::new();
                fs::File::open(&path)
                    .unwrap()
                    .read_to_string(&mut text)
                    .unwrap();
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                value["paths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|item| item.as_str().unwrap().to_owned())
                    .collect()
            })
            .collect()
    }
}
