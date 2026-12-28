//! Small filesystem helpers shared by the daemon: atomic writes that leave no
//! temp file on failure, and a fast `statvfs` free-space query.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

const KB: u64 = 1024;
const MB: u64 = 1024 * KB;
const GB: u64 = 1024 * MB;
const TB: u64 = 1024 * GB;

/// Free bytes available to this process on the filesystem holding `path`, or
/// its nearest existing parent. One fast `statvfs`, no directory walk.
pub fn free_bytes(path: &Path) -> io::Result<u64> {
    let mut current = path.to_path_buf();
    loop {
        match statvfs(&current) {
            Ok(free) => return Ok(free),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let Some(parent) = current.parent() else {
                    return Err(error);
                };
                if parent == current {
                    return Err(error);
                }
                current = parent.to_path_buf();
            }
            Err(error) => return Err(error),
        }
    }
}

fn statvfs(path: &Path) -> io::Result<u64> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;
    let mut stats: libc::statvfs = unsafe { std::mem::zeroed() };
    let result = unsafe { libc::statvfs(c_path.as_ptr(), &mut stats) };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    let unit = if stats.f_frsize != 0 {
        stats.f_frsize as u64
    } else {
        stats.f_bsize as u64
    };
    Ok((stats.f_bavail as u64).saturating_mul(unit))
}

/// Plain-words bytes for an error message, matching the shell's formatting:
/// MB under a GB, one decimal for GB and TB.
pub fn format_bytes(bytes: u64) -> String {
    if bytes >= TB {
        format!("{} TB", one_decimal(bytes as f64 / TB as f64))
    } else if bytes >= GB {
        format!("{} GB", one_decimal(bytes as f64 / GB as f64))
    } else if bytes >= MB {
        format!("{} MB", bytes / MB)
    } else {
        format!("{} KB", bytes / KB)
    }
}

fn one_decimal(value: f64) -> String {
    let rounded = (value * 10.0).round() / 10.0;
    if (rounded - rounded.round()).abs() < 0.05 {
        format!("{rounded:.0}")
    } else {
        format!("{rounded:.1}")
    }
}

/// True for the OS out-of-space errors: `ENOSPC` and `EDQUOT`.
pub fn is_out_of_space(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(code) if code == libc::ENOSPC || code == libc::EDQUOT)
}

/// Write `bytes` atomically: hidden temp file → write → sync → rename → sync
/// the directory. The directory sync happens after the rename. On every error
/// the temp file is removed and the existing target is left exactly as it was.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_atomic_mode(path, bytes, None)
}

/// Like [`write_atomic`], with an explicit file mode. When `mode` is `Some`,
/// that mode is always enforced, even if the existing file had wider
/// permissions (for example tightening a credential file to `0o600`).
pub fn write_atomic_mode(path: &Path, bytes: &[u8], mode: Option<u32>) -> io::Result<()> {
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "file has no parent directory")
    })?;
    fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "file has no name"))?;
    let mut temp_name = std::ffi::OsString::from(".");
    temp_name.push(file_name);
    temp_name.push(".tmp");
    let temporary = path.with_file_name(temp_name);

    #[cfg(test)]
    let fault = fault_for(path);
    #[cfg(test)]
    if matches!(fault, Some(WriteFault::Enospc)) {
        return Err(enospc_error());
    }

    let existing_permissions = fs::metadata(path).ok().map(|meta| meta.permissions());
    let result = (|| -> io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        if let Some(mode) = mode {
            options.mode(mode);
        }
        let mut file = options.open(&temporary)?;
        if let Some(mode) = mode {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(fs::Permissions::from_mode(mode))?;
        } else if let Some(permissions) = existing_permissions {
            let _ = file.set_permissions(permissions);
        }
        #[cfg(test)]
        if let Some(WriteFault::PartialEnospc(limit)) = fault {
            let take = limit.min(bytes.len());
            file.write_all(&bytes[..take])?;
            return Err(enospc_error());
        }
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        #[cfg(test)]
        if matches!(fault, Some(WriteFault::SyncEnospc)) {
            return Err(enospc_error());
        }
        fs::rename(&temporary, path)?;
        sync_dir(parent)
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result
}

pub fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Test-only ENOSPC injection scoped to a path prefix, so tests can run side
/// by side and exercise the real cleanup/rollback code.
#[cfg(test)]
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WriteFault {
    /// Fail before anything is written.
    Enospc,
    /// Write this many bytes, then fail.
    PartialEnospc(usize),
    /// Write the whole file, then fail before the rename.
    SyncEnospc,
}

#[cfg(test)]
static WRITE_FAULTS: std::sync::Mutex<Vec<(u64, std::path::PathBuf, WriteFault)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
static NEXT_FAULT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

#[cfg(test)]
pub(crate) struct FaultGuard {
    id: u64,
}

#[cfg(test)]
impl Drop for FaultGuard {
    fn drop(&mut self) {
        WRITE_FAULTS
            .lock()
            .expect("write faults")
            .retain(|(id, _, _)| *id != self.id);
    }
}

#[cfg(test)]
fn add_fault(under: &Path, fault: WriteFault) -> FaultGuard {
    let id = NEXT_FAULT_ID.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    WRITE_FAULTS
        .lock()
        .expect("write faults")
        .push((id, under.to_path_buf(), fault));
    FaultGuard { id }
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn enospc(under: &Path) -> FaultGuard {
    add_fault(under, WriteFault::Enospc)
}

#[cfg(test)]
pub(crate) fn enospc_after(under: &Path, bytes: usize) -> FaultGuard {
    add_fault(under, WriteFault::PartialEnospc(bytes))
}

#[cfg(test)]
pub(crate) fn enospc_on_sync(under: &Path) -> FaultGuard {
    add_fault(under, WriteFault::SyncEnospc)
}

#[cfg(test)]
pub(crate) fn fault_for(path: &Path) -> Option<WriteFault> {
    WRITE_FAULTS
        .lock()
        .expect("write faults")
        .iter()
        .find(|(_, under, _)| path.starts_with(under))
        .map(|(_, _, fault)| *fault)
}

#[cfg(test)]
pub(crate) fn enospc_error() -> io::Error {
    io::Error::from_raw_os_error(libc::ENOSPC)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_sizes_in_plain_words() {
        assert_eq!(format_bytes(0), "0 KB");
        assert_eq!(format_bytes(450 * MB), "450 MB");
        assert_eq!(format_bytes(64 * GB), "64 GB");
        assert_eq!(format_bytes(2 * TB), "2 TB");
        assert!(!format_bytes(64 * GB).contains("GiB"));
    }

    #[test]
    fn enospc_and_edquot_are_out_of_space() {
        assert!(is_out_of_space(&io::Error::from_raw_os_error(libc::ENOSPC)));
        assert!(is_out_of_space(&io::Error::from_raw_os_error(libc::EDQUOT)));
        assert!(!is_out_of_space(&io::Error::from(io::ErrorKind::NotFound)));
    }

    #[test]
    fn an_explicit_mode_tightens_an_existing_file() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sync.toml");
        fs::write(&path, b"old").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o644
        );

        write_atomic_mode(&path, b"secret", Some(0o600)).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "secret");
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600,
            "an explicit mode must tighten an existing wider file"
        );
    }

    #[test]
    fn free_bytes_reaches_an_existing_parent() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does/not/exist/yet");
        assert!(free_bytes(&missing).unwrap() > 0);
    }

    #[test]
    fn a_failed_atomic_write_keeps_the_old_file_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("note.md");
        write_atomic(&path, b"old text").unwrap();

        let fault = enospc_after(dir.path(), 4);
        let error = write_atomic(&path, b"new text that does not fit").unwrap_err();
        assert_eq!(error.raw_os_error(), Some(libc::ENOSPC));
        assert_eq!(fs::read_to_string(&path).unwrap(), "old text");
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        assert_eq!(names, vec!["note.md"], "no temp file is left behind");
        drop(fault);

        write_atomic(&path, b"new text").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new text");
        assert!(!dir.path().join(".note.md.tmp").exists());
    }
}
