//! Free-space reporting for the data partition (issue #118).
//!
//! Pure logic and one fast `statvfs` call, so the screens can query it on the
//! main loop without walking the disk (rule 5). The write paths use
//! [`is_out_of_space`] to recognise `ENOSPC` from any I/O error.

use std::ffi::CString;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::Path;
use std::rc::Rc;
use std::thread;

use crate::i18n::trf;

const KB: u64 = 1024;
const MB: u64 = 1024 * KB;
const GB: u64 = 1024 * MB;
const TB: u64 = 1024 * GB;

/// Low space on `/data`: one quiet line appears below 500 MB free.
///
/// `/data` holds drafts, journals, Git history, the trash and the staged
/// update. A fixed 500 MB threshold is large enough for many drafts and a few
/// history commits, small enough that a 32 GB or 64 GB device does not warn
/// with gigabytes still free, and independent of the disk size.
pub const LOW_SPACE_THRESHOLD: u64 = 500 * MB;

/// Free and total bytes on the filesystem holding the writing store.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StorageInfo {
    /// Bytes available to the unprivileged writer (`f_bavail`).
    pub free: u64,
    /// Total bytes on the filesystem (`f_blocks`).
    pub total: u64,
}

impl StorageInfo {
    /// True when the one quiet low-space line should show.
    pub fn is_low(&self) -> bool {
        self.free < LOW_SPACE_THRESHOLD
    }

    /// The Storage row's value: `12.4 GB free of 64 GB`.
    pub fn value(&self) -> String {
        trf(
            "value.storage",
            &[
                ("free", &format_bytes(self.free)),
                ("total", &format_bytes(self.total)),
            ],
        )
    }
}

/// A plain-words size: whole MB under a GB, one decimal for GB and TB, and
/// the usual consumer labels (KB, MB, GB, TB), never "GiB" or a device path.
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

/// The one quiet low-space line for a storage reading, or `None` when space
/// is not low. No exclamation marks (rule 6).
pub fn low_line(info: StorageInfo) -> Option<String> {
    info.is_low()
        .then(|| trf("storage.low_line", &[("free", &format_bytes(info.free))]))
}

/// True for the OS "no space left on device" error (`ENOSPC`) or exceeding a
/// disk quota (`EDQUOT`).
pub fn is_out_of_space(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(code) if code == libc::ENOSPC || code == libc::EDQUOT)
}

/// Query the filesystem holding `path` with `statvfs`. It is a single cheap
/// metadata call, never a directory walk.
pub fn query(path: &Path) -> io::Result<StorageInfo> {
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
    Ok(StorageInfo {
        free: (stats.f_bavail as u64).saturating_mul(unit),
        total: (stats.f_blocks as u64).saturating_mul(unit),
    })
}

/// An injectable storage query. Production uses [`StorageProbe::real`]; GTK
/// tests and `dev/screenshot.sh` use fixed or dynamic values.
///
/// Immediate probes answer synchronously and are deterministic in tests and
/// screenshots. The real probe runs `statvfs` on a worker thread so the GTK
/// main loop never touches the filesystem, and delivers the result back on the
/// main context.
type StorageQuery = dyn Fn(&Path) -> io::Result<StorageInfo>;

#[derive(Clone)]
pub struct StorageProbe {
    query: Rc<StorageQuery>,
    real: bool,
}

impl StorageProbe {
    /// The real query, with the screenshot/test environment override when
    /// `CARREL_SHOT_STORAGE_FREE_BYTES` is set. The override is immediate.
    pub fn real() -> Self {
        if let Some(info) = env_override() {
            return Self::fixed(info);
        }
        Self::real_query()
    }

    /// Always return the same reading, synchronously.
    pub fn fixed(info: StorageInfo) -> Self {
        Self::dynamic(move |_| Ok(info))
    }

    /// Wrap any query (a closure or a fake cell in the tests). Immediate.
    pub fn dynamic<F>(query: F) -> Self
    where
        F: Fn(&Path) -> io::Result<StorageInfo> + 'static,
    {
        Self {
            query: Rc::new(query),
            real: false,
        }
    }

    /// Convenience for the real query: mark it as the only kind that runs off
    /// the main thread.
    fn real_query() -> Self {
        Self {
            query: Rc::new(query),
            real: true,
        }
    }

    /// Ask for a reading. Immediate probes call `done` before returning; the
    /// real probe runs on a worker thread and calls `done` on the GTK main
    /// context.
    pub fn fetch<F>(&self, path: &Path, done: F)
    where
        F: FnOnce(io::Result<StorageInfo>) + 'static,
    {
        if !self.real {
            done((self.query)(path));
            return;
        }
        let path = path.to_path_buf();
        let (sender, receiver) = async_channel::bounded(1);
        let spawned = thread::Builder::new()
            .name("carrel-storage".to_owned())
            .spawn(move || {
                let result = query(&path);
                let _ = sender.send_blocking(result);
            });
        if spawned.is_err() {
            done(Err(io::Error::other("could not start the storage probe")));
            return;
        }
        glib::spawn_future_local(async move {
            if let Ok(result) = receiver.recv().await {
                done(result);
            }
        });
    }
}

fn env_override() -> Option<StorageInfo> {
    let free = std::env::var("CARREL_SHOT_STORAGE_FREE_BYTES")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())?;
    let total = std::env::var("CARREL_SHOT_STORAGE_TOTAL_BYTES")
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .unwrap_or(64 * GB);
    Some(StorageInfo {
        free,
        total: total.max(free),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_render_in_plain_words() {
        assert_eq!(format_bytes(0), "0 KB");
        assert_eq!(format_bytes(1024), "1 KB");
        assert_eq!(format_bytes(450 * MB), "450 MB");
        assert_eq!(format_bytes(450 * MB + 900 * KB), "450 MB");
        assert_eq!(format_bytes(1024 * MB), "1 GB");
        assert_eq!(format_bytes(64 * GB), "64 GB");
        let twelve_point_four = (12.4 * GB as f64) as u64;
        assert_eq!(format_bytes(twelve_point_four), "12.4 GB");
        assert_eq!(format_bytes(2 * TB), "2 TB");
        assert!(!format_bytes(12_400 * MB).contains("GiB"));
        assert!(!format_bytes(64 * GB).contains("GBi"));
        assert!(!format_bytes(32 * GB).contains('/'));
    }

    #[test]
    fn the_threshold_is_500_mb_and_clear_when_space_returns() {
        let exactly = StorageInfo {
            free: LOW_SPACE_THRESHOLD,
            total: 32 * GB,
        };
        assert!(!exactly.is_low());
        assert_eq!(low_line(exactly), None);

        let below = StorageInfo {
            free: LOW_SPACE_THRESHOLD - 1,
            total: 32 * GB,
        };
        assert!(below.is_low());
        let line = low_line(below).expect("a quiet line");
        assert!(line.contains("499 MB"), "{line}");
        assert!(line.contains("Trash"), "{line}");
        assert!(!line.contains('!'), "no exclamation marks: {line}");

        let tiny = StorageInfo {
            free: 450 * MB,
            total: 32 * GB,
        };
        assert_eq!(
            low_line(tiny).as_deref(),
            Some("450 MB free. Free space in Trash.")
        );
    }

    #[test]
    fn storage_value_reads_like_the_spec() {
        let info = StorageInfo {
            free: (12.4 * GB as f64) as u64,
            total: 64 * GB,
        };
        assert_eq!(info.value(), "12.4 GB free of 64 GB");
        let low = StorageInfo {
            free: 450 * MB,
            total: 32 * GB,
        };
        assert_eq!(low.value(), "450 MB free of 32 GB");
    }

    #[test]
    fn enospc_and_edquot_are_recognised() {
        assert!(is_out_of_space(&io::Error::from_raw_os_error(libc::ENOSPC)));
        assert!(is_out_of_space(&io::Error::from_raw_os_error(libc::EDQUOT)));
        assert!(!is_out_of_space(&io::Error::from(io::ErrorKind::NotFound)));
    }

    #[test]
    fn fixed_and_dynamic_probes_answer_immediately() {
        let info = StorageInfo {
            free: 450 * MB,
            total: 32 * GB,
        };
        let seen = Rc::new(std::cell::RefCell::new(None));
        let seen_result = Rc::clone(&seen);
        StorageProbe::fixed(info).fetch(Path::new("/nonexistent"), move |result| {
            *seen_result.borrow_mut() = Some(result.unwrap());
        });
        assert_eq!(*seen.borrow(), Some(info));

        let seen = Rc::new(std::cell::RefCell::new(None));
        let seen_result = Rc::clone(&seen);
        let called = Rc::new(std::cell::Cell::new(false));
        let called_result = Rc::clone(&called);
        let probe = StorageProbe::dynamic(move |_| Ok(info));
        probe.fetch(Path::new("/nonexistent"), move |result| {
            called_result.set(true);
            *seen_result.borrow_mut() = Some(result.unwrap());
        });
        assert!(called.get());
        assert_eq!(*seen.borrow(), Some(info));
    }

    #[test]
    fn the_real_query_reads_positive_space() {
        let dir = tempfile::tempdir().unwrap();
        let info = query(dir.path()).unwrap();
        assert!(info.total > 0);
        assert!(info.free <= info.total);
    }
}
