//! Screen backlight control (issue #115, writer research D7).
//!
//! The shell reads `/sys/class/backlight/<name>/{brightness,max_brightness}`
//! once to discover the panel and works in whole percentages from 5 % to
//! 100 %. Writes go through systemd-logind's
//! `org.freedesktop.login1.Session.SetBrightness` on `/org/freedesktop/login1/session/auto`,
//! which needs no extra privileges for the `writer` user in
//! `carrel-session.service` (`PAMName=login`).
//!
//! The GTK main loop never waits for D-Bus: one dedicated worker thread owns a
//! single latest-value slot, so rapid key repeats coalesce to the last target
//! without starting a thread per press. Errors are logged quietly to stderr.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

use crate::settings::Settings;

/// The brightness never goes below 5 %: the writer must always be able to see
/// the screen and bring it back with the keys.
pub const MIN_BRIGHTNESS_PERCENT: u8 = 5;
pub const MAX_BRIGHTNESS_PERCENT: u8 = 100;
pub const BRIGHTNESS_STEP_PERCENT: u8 = 5;

const SYSFS_BACKLIGHT: &str = "/sys/class/backlight";
const SHOT_BRIGHTNESS_ENV: &str = "CARREL_SHOT_BRIGHTNESS_PERCENT";

const LOGIND_SERVICE: &str = "org.freedesktop.login1";
const LOGIND_SESSION_PATH: &str = "/org/freedesktop/login1/session/auto";
const LOGIND_SESSION_INTERFACE: &str = "org.freedesktop.login1.Session";

/// The hardware backlight surface the app, keys and Settings talk to.
pub trait Backlight: fmt::Debug {
    /// False on desktops, QEMU and any machine with no usable backlight.
    fn available(&self) -> bool;

    /// The current level in percent, always clamped to 5..=100.
    fn percent(&self) -> u8;

    /// Apply `percent` (clamped to 5..=100). Returns the clamped percentage.
    fn set_percent(&self, percent: u8) -> u8;

    /// Turn the panel backlight fully off (raw 0) for idle screen-off. Only
    /// the idle controller calls this; user brightness controls never do.
    fn blank(&self);

    /// True while [`Backlight::blank`] has turned the panel off.
    fn blanked(&self) -> bool {
        false
    }

    /// True only while the hardware reports raw brightness 0 and needs the
    /// safe floor written back on startup.
    fn is_dark(&self) -> bool {
        false
    }
}

/// Clamp a percentage to the safe screen range, 5 % to 100 %.
pub fn clamp_percent(percent: u8) -> u8 {
    percent.clamp(MIN_BRIGHTNESS_PERCENT, MAX_BRIGHTNESS_PERCENT)
}

/// Move `steps` steps of 5 % from `current`, clamped and never wrapped.
pub fn step_percent(current: u8, steps: i32) -> u8 {
    let delta = i64::from(steps) * i64::from(BRIGHTNESS_STEP_PERCENT);
    let next = i64::from(clamp_percent(current)) + delta;
    next.clamp(
        i64::from(MIN_BRIGHTNESS_PERCENT),
        i64::from(MAX_BRIGHTNESS_PERCENT),
    ) as u8
}

/// Convert a percentage to the panel's raw value. The result is always at
/// least 1, even on small `max_brightness` panels, so the screen never goes
/// fully dark.
pub fn percent_to_raw(percent: u8, max: u64) -> u64 {
    if max == 0 {
        return 0;
    }
    let percent = u128::from(percent.min(MAX_BRIGHTNESS_PERCENT));
    let max = u128::from(max);
    ((percent * max + 50) / 100).clamp(1, max) as u64
}

/// Convert a raw sysfs brightness reading to a safe percentage. Raw 0 clamps
/// up to [`MIN_BRIGHTNESS_PERCENT`].
pub fn raw_to_percent(raw: u64, max: u64) -> u8 {
    if max == 0 {
        return MIN_BRIGHTNESS_PERCENT;
    }
    let rounded = (u128::from(raw) * 100 + u128::from(max) / 2) / u128::from(max);
    (rounded.min(100) as u8).clamp(MIN_BRIGHTNESS_PERCENT, MAX_BRIGHTNESS_PERCENT)
}

/// One usable device found under the backlight class directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredBacklight {
    pub name: String,
    pub device_type: String,
    pub max_brightness: u64,
    pub brightness: u64,
}

fn type_priority(device_type: &str) -> u8 {
    match device_type {
        "raw" => 0,
        "platform" => 1,
        "firmware" => 2,
        _ => 3,
    }
}

fn read_number(path: &Path) -> Option<u64> {
    fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// Find the backlight device to use under `sysfs_dir` (normally
/// `/sys/class/backlight`).
///
/// Linux priority is raw > platform > firmware > unknown, with ties broken
/// alphabetically by directory name. Devices whose `max_brightness` cannot be
/// read or is 0, or whose `brightness` cannot be read, are skipped.
pub fn discover(sysfs_dir: &Path) -> Option<DiscoveredBacklight> {
    let entries = fs::read_dir(sysfs_dir).ok()?;
    let mut candidates = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let Some(max_brightness) = read_number(&path.join("max_brightness")) else {
            continue;
        };
        if max_brightness == 0 {
            continue;
        }
        let Some(brightness) = read_number(&path.join("brightness")) else {
            continue;
        };
        let device_type = fs::read_to_string(path.join("type"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        candidates.push(DiscoveredBacklight {
            name,
            device_type,
            max_brightness,
            brightness,
        });
    }
    candidates.sort_by(|a, b| {
        type_priority(&a.device_type)
            .cmp(&type_priority(&b.device_type))
            .then_with(|| a.name.cmp(&b.name))
    });
    candidates.into_iter().next()
}

/// The screenshot/test override value: `none` removes the backlight; a number
/// selects a fake panel at that percentage. Anything else is ignored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShotBrightness {
    Present(u8),
    Absent,
}

pub fn parse_shot_brightness(value: &str) -> Option<ShotBrightness> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("none") {
        return Some(ShotBrightness::Absent);
    }
    value
        .parse::<u8>()
        .ok()
        .map(|percent| ShotBrightness::Present(clamp_percent(percent)))
}

/// The real panel, unless the screenshot/test override asks for a fake one.
pub fn real_backlight() -> Rc<dyn Backlight> {
    if let Ok(value) = std::env::var(SHOT_BRIGHTNESS_ENV) {
        match parse_shot_brightness(&value) {
            Some(ShotBrightness::Absent) => return Rc::new(FakeBacklight::absent()),
            Some(ShotBrightness::Present(percent)) => {
                return Rc::new(FakeBacklight::new(percent, 100));
            }
            None => {}
        }
    }
    Rc::new(SysBacklight::open(Path::new(SYSFS_BACKLIGHT)))
}

/// Restore the saved brightness on startup, or leave the hardware level alone
/// when nothing is saved (D7: never force full brightness).
///
/// A saved 0 (or any out-of-range value) is clamped to 5..=100 before it is
/// applied, so a hand-edited settings file cannot black out the screen. When
/// no backlight is present, nothing is written and saved settings are left
/// untouched.
pub fn apply_startup_brightness(settings: &mut Settings, backlight: &dyn Backlight) -> Option<u8> {
    if !backlight.available() {
        return None;
    }
    match settings.brightness {
        Some(saved) => {
            let percent = clamp_percent(saved);
            settings.brightness = Some(percent);
            backlight.set_percent(percent);
            Some(percent)
        }
        None => {
            if backlight.is_dark() {
                backlight.set_percent(MIN_BRIGHTNESS_PERCENT);
                Some(MIN_BRIGHTNESS_PERCENT)
            } else {
                Some(backlight.percent())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// The real sysfs + logind backlight.
// ---------------------------------------------------------------------------

struct PendingWrite {
    device: String,
    raw: u64,
    generation: u64,
}

struct WorkerState {
    pending: Option<PendingWrite>,
    generation: u64,
    closed: bool,
}

struct BrightnessWorker {
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    percent: Arc<AtomicU8>,
}

impl fmt::Debug for BrightnessWorker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BrightnessWorker").finish_non_exhaustive()
    }
}

impl BrightnessWorker {
    fn spawn(
        brightness_path: PathBuf,
        max_brightness: u64,
        percent: Arc<AtomicU8>,
        blanked: Arc<AtomicBool>,
    ) -> Option<Self> {
        let shared = Arc::new((
            Mutex::new(WorkerState {
                pending: None,
                generation: 0,
                closed: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let worker_percent = Arc::clone(&percent);
        let worker_blanked = Arc::clone(&blanked);
        let spawned = thread::Builder::new()
            .name("carrel-backlight".to_owned())
            .spawn(move || {
                run_brightness_worker(
                    worker_shared,
                    brightness_path,
                    max_brightness,
                    worker_percent,
                    worker_blanked,
                )
            });
        match spawned {
            Ok(_handle) => Some(Self { shared, percent }),
            Err(error) => {
                eprintln!("carrel: could not start the brightness worker: {error}");
                None
            }
        }
    }

    fn send(&self, device: String, raw: u64, percent: Option<u8>) {
        let (lock, ready) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.generation = state.generation.wrapping_add(1);
        state.pending = Some(PendingWrite {
            device,
            raw,
            generation: state.generation,
        });
        if let Some(percent) = percent {
            self.percent.store(percent, Ordering::Relaxed);
        }
        ready.notify_one();
    }
}

impl Drop for BrightnessWorker {
    fn drop(&mut self) {
        // The worker is detached: it sees `closed` and exits once any
        // in-flight call finishes, so a hung D-Bus call never blocks GTK
        // shutdown. The saved level in settings.json is restored next startup.
        let (lock, ready) = &*self.shared;
        let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        state.closed = true;
        ready.notify_one();
    }
}

/// Re-read sysfs after a failed write, but only if no newer write has been
/// queued since `generation`. Reading happens outside the lock; the generation
/// check and atomic store happen under it, serialized with `send()`.
fn resync_percent_if_latest(
    shared: &(Mutex<WorkerState>, Condvar),
    generation: u64,
    path: &Path,
    max_brightness: u64,
    percent: &AtomicU8,
    blanked: &AtomicBool,
) {
    let Some(actual) = read_number(path) else {
        return;
    };
    let (lock, _) = shared;
    let state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if state.generation == generation && state.pending.is_none() {
        percent.store(raw_to_percent(actual, max_brightness), Ordering::Relaxed);
        blanked.store(actual == 0, Ordering::Relaxed);
    }
}

fn run_brightness_worker(
    shared: Arc<(Mutex<WorkerState>, Condvar)>,
    brightness_path: PathBuf,
    max_brightness: u64,
    percent: Arc<AtomicU8>,
    blanked: Arc<AtomicBool>,
) {
    let (lock, ready) = &*shared;
    let mut connection: Option<zbus::blocking::Connection> = None;
    loop {
        let pending = {
            let mut state = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            loop {
                if let Some(pending) = state.pending.take() {
                    break Some(pending);
                }
                if state.closed {
                    break None;
                }
                state = ready
                    .wait(state)
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
            }
        };
        let Some(pending) = pending else {
            return;
        };
        if connection.is_none() {
            match zbus::blocking::Connection::system() {
                Ok(connected) => connection = Some(connected),
                Err(error) => {
                    eprintln!("carrel: brightness: {error}");
                    resync_percent_if_latest(
                        &shared,
                        pending.generation,
                        &brightness_path,
                        max_brightness,
                        &percent,
                        &blanked,
                    );
                    continue;
                }
            }
        }
        let Some(connected) = connection.as_ref() else {
            continue;
        };
        if let Err(error) = set_logind_brightness(connected, &pending.device, pending.raw) {
            eprintln!("carrel: brightness: {error}");
            connection = None;
            resync_percent_if_latest(
                &shared,
                pending.generation,
                &brightness_path,
                max_brightness,
                &percent,
                &blanked,
            );
        }
    }
}

fn set_logind_brightness(
    connection: &zbus::blocking::Connection,
    device: &str,
    raw: u64,
) -> zbus::Result<()> {
    let proxy = zbus::blocking::Proxy::new(
        connection,
        LOGIND_SERVICE,
        LOGIND_SESSION_PATH.to_owned(),
        LOGIND_SESSION_INTERFACE,
    )?;
    let raw = raw.min(u64::from(u32::MAX)) as u32;
    let _: () = proxy.call("SetBrightness", &("backlight", device, raw))?;
    Ok(())
}

/// The live system backlight over sysfs and logind.
pub struct SysBacklight {
    device: Option<String>,
    max_brightness: u64,
    percent: Arc<AtomicU8>,
    blanked: Arc<AtomicBool>,
    dark: bool,
    worker: Option<BrightnessWorker>,
}

impl fmt::Debug for SysBacklight {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SysBacklight")
            .field("device", &self.device)
            .field("max_brightness", &self.max_brightness)
            .field("percent", &self.percent())
            .field("blanked", &self.blanked())
            .field("dark", &self.dark)
            .finish()
    }
}

impl SysBacklight {
    /// Open the real system backlight, honoring the screenshot/test override.
    pub fn real() -> Rc<dyn Backlight> {
        real_backlight()
    }

    /// Discover and open a backlight under `sysfs_dir`.
    pub fn open(sysfs_dir: &Path) -> Self {
        let Some(found) = discover(sysfs_dir) else {
            return Self {
                device: None,
                max_brightness: 0,
                percent: Arc::new(AtomicU8::new(MAX_BRIGHTNESS_PERCENT)),
                blanked: Arc::new(AtomicBool::new(false)),
                dark: false,
                worker: None,
            };
        };
        let initial = raw_to_percent(found.brightness, found.max_brightness);
        let dark = found.brightness == 0;
        let percent = Arc::new(AtomicU8::new(initial));
        let blanked = Arc::new(AtomicBool::new(dark));
        let brightness_path = sysfs_dir.join(&found.name).join("brightness");
        Self {
            device: Some(found.name),
            max_brightness: found.max_brightness,
            percent: Arc::clone(&percent),
            blanked: Arc::clone(&blanked),
            dark,
            worker: BrightnessWorker::spawn(
                brightness_path,
                found.max_brightness,
                percent,
                blanked,
            ),
        }
    }

    pub fn device_name(&self) -> Option<&str> {
        self.device.as_deref()
    }

    pub fn max_brightness(&self) -> u64 {
        self.max_brightness
    }
}

impl Backlight for SysBacklight {
    fn available(&self) -> bool {
        self.device.is_some()
    }

    fn percent(&self) -> u8 {
        self.percent.load(Ordering::Relaxed)
    }

    fn set_percent(&self, percent: u8) -> u8 {
        let percent = clamp_percent(percent);
        if let (Some(device), Some(worker)) = (self.device.as_ref(), self.worker.as_ref()) {
            let raw = percent_to_raw(percent, self.max_brightness);
            worker.send(device.clone(), raw, Some(percent));
            self.blanked.store(false, Ordering::Relaxed);
        } else {
            self.percent.store(percent, Ordering::Relaxed);
        }
        percent
    }

    fn blank(&self) {
        if let (Some(device), Some(worker)) = (self.device.as_ref(), self.worker.as_ref()) {
            worker.send(device.clone(), 0, None);
            self.blanked.store(true, Ordering::Relaxed);
        }
    }

    fn blanked(&self) -> bool {
        self.blanked.load(Ordering::Relaxed)
    }

    fn is_dark(&self) -> bool {
        self.dark
    }
}

// ---------------------------------------------------------------------------
// The fake backlight for tests and screenshots.
// ---------------------------------------------------------------------------

#[derive(Debug)]
struct FakeState {
    available: bool,
    max_brightness: u64,
    percent: Cell<u8>,
    raw: Cell<u64>,
    blanked: Cell<bool>,
    writes: RefCell<Vec<u64>>,
    set_calls: Cell<usize>,
}

/// An in-memory backlight that records every written raw value and call.
#[derive(Debug, Clone)]
pub struct FakeBacklight {
    state: Rc<FakeState>,
}

impl FakeBacklight {
    /// A present panel starting at `percent` with the given `max_brightness`.
    pub fn new(percent: u8, max_brightness: u64) -> Self {
        let max_brightness = max_brightness.max(1);
        let raw = percent_to_raw(clamp_percent(percent), max_brightness);
        let percent = raw_to_percent(raw, max_brightness);
        Self {
            state: Rc::new(FakeState {
                available: true,
                max_brightness,
                percent: Cell::new(percent),
                raw: Cell::new(raw),
                blanked: Cell::new(false),
                writes: RefCell::new(Vec::new()),
                set_calls: Cell::new(0),
            }),
        }
    }

    /// A present panel starting from an exact raw sysfs reading.
    pub fn from_raw(raw: u64, max_brightness: u64) -> Self {
        let max_brightness = max_brightness.max(1);
        Self {
            state: Rc::new(FakeState {
                available: true,
                max_brightness,
                percent: Cell::new(raw_to_percent(raw, max_brightness)),
                raw: Cell::new(raw),
                blanked: Cell::new(raw == 0),
                writes: RefCell::new(Vec::new()),
                set_calls: Cell::new(0),
            }),
        }
    }

    /// A machine with no backlight at all.
    pub fn absent() -> Self {
        Self {
            state: Rc::new(FakeState {
                available: false,
                max_brightness: 0,
                percent: Cell::new(MAX_BRIGHTNESS_PERCENT),
                raw: Cell::new(0),
                blanked: Cell::new(false),
                writes: RefCell::new(Vec::new()),
                set_calls: Cell::new(0),
            }),
        }
    }

    /// Raw values written since the fake was created, in order.
    pub fn writes(&self) -> Vec<u64> {
        self.state.writes.borrow().clone()
    }

    /// Alias for [`FakeBacklight::writes`].
    pub fn written_raw(&self) -> Vec<u64> {
        self.writes()
    }

    pub fn set_calls(&self) -> usize {
        self.state.set_calls.get()
    }

    pub fn raw(&self) -> u64 {
        self.state.raw.get()
    }

    pub fn max_brightness(&self) -> u64 {
        self.state.max_brightness
    }

    pub fn blanked(&self) -> bool {
        self.state.blanked.get()
    }
}

impl Backlight for FakeBacklight {
    fn available(&self) -> bool {
        self.state.available
    }

    fn percent(&self) -> u8 {
        clamp_percent(self.state.percent.get())
    }

    fn set_percent(&self, percent: u8) -> u8 {
        let percent = clamp_percent(percent);
        if !self.state.available {
            return percent;
        }
        let raw = percent_to_raw(percent, self.state.max_brightness);
        self.state.raw.set(raw);
        self.state.percent.set(percent);
        self.state.blanked.set(false);
        self.state.set_calls.set(self.state.set_calls.get() + 1);
        self.state.writes.borrow_mut().push(raw);
        percent
    }

    fn blank(&self) {
        if !self.state.available {
            return;
        }
        self.state.raw.set(0);
        self.state.blanked.set(true);
        self.state.set_calls.set(self.state.set_calls.get() + 1);
        self.state.writes.borrow_mut().push(0);
    }

    fn blanked(&self) -> bool {
        self.state.blanked.get()
    }

    fn is_dark(&self) -> bool {
        self.state.available && self.state.raw.get() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Settings;
    use std::fs;
    use tempfile::tempdir;

    fn write_device(
        sysfs: &Path,
        name: &str,
        kind: Option<&str>,
        max: Option<u64>,
        raw: Option<u64>,
    ) {
        let dir = sysfs.join(name);
        fs::create_dir_all(&dir).unwrap();
        if let Some(kind) = kind {
            fs::write(dir.join("type"), format!("{kind}\n")).unwrap();
        }
        if let Some(max) = max {
            fs::write(dir.join("max_brightness"), format!("{max}\n")).unwrap();
        }
        if let Some(raw) = raw {
            fs::write(dir.join("brightness"), format!("{raw}\n")).unwrap();
        }
    }

    #[test]
    fn missing_or_empty_directory_has_no_backlight() {
        let dir = tempdir().unwrap();
        assert_eq!(discover(&dir.path().join("missing")), None);
        let empty = dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        assert_eq!(discover(&empty), None);
    }

    #[test]
    fn discovery_prefers_raw_then_platform_then_firmware_and_breaks_ties_by_name() {
        let dir = tempdir().unwrap();
        let sysfs = dir.path();
        write_device(sysfs, "zzz_raw", Some("raw"), Some(1000), Some(400));
        write_device(
            sysfs,
            "bbb_platform",
            Some("platform"),
            Some(500),
            Some(250),
        );
        write_device(
            sysfs,
            "aaa_platform",
            Some("platform"),
            Some(500),
            Some(100),
        );
        write_device(sysfs, "mmm_firmware", Some("firmware"), Some(200), Some(60));
        write_device(sysfs, "ccc_unknown", Some("vendor"), Some(100), Some(50));

        let found = discover(sysfs).unwrap();
        assert_eq!(found.name, "zzz_raw");
        assert_eq!(found.device_type, "raw");
        assert_eq!(found.max_brightness, 1000);
        assert_eq!(found.brightness, 400);

        fs::remove_dir_all(sysfs.join("zzz_raw")).unwrap();
        assert_eq!(discover(sysfs).unwrap().name, "aaa_platform");

        fs::remove_dir_all(sysfs.join("aaa_platform")).unwrap();
        assert_eq!(discover(sysfs).unwrap().name, "bbb_platform");

        fs::remove_dir_all(sysfs.join("bbb_platform")).unwrap();
        assert_eq!(discover(sysfs).unwrap().name, "mmm_firmware");

        fs::remove_dir_all(sysfs.join("mmm_firmware")).unwrap();
        let unknown = discover(sysfs).unwrap();
        assert_eq!(unknown.name, "ccc_unknown");
        assert_eq!(unknown.device_type, "vendor");
    }

    #[test]
    fn discovery_follows_symlinked_class_entries() {
        use std::os::unix::fs::symlink;
        let dir = tempdir().unwrap();
        let devices = dir.path().join("devices");
        let real = devices.join("intel_backlight");
        fs::create_dir_all(&real).unwrap();
        fs::write(real.join("type"), "raw\n").unwrap();
        fs::write(real.join("max_brightness"), "1000\n").unwrap();
        fs::write(real.join("brightness"), "600\n").unwrap();
        let sysfs = dir.path().join("class");
        fs::create_dir_all(&sysfs).unwrap();
        symlink(&real, sysfs.join("intel_backlight")).unwrap();

        let found = discover(&sysfs).unwrap();
        assert_eq!(found.name, "intel_backlight");
        assert_eq!(found.max_brightness, 1000);
        assert_eq!(found.brightness, 600);
        assert_eq!(found.device_type, "raw");
    }

    #[test]
    fn discovery_skips_zero_max_and_unreadable_files() {
        let dir = tempdir().unwrap();
        let sysfs = dir.path();
        write_device(sysfs, "zero_max", Some("raw"), Some(0), Some(10));
        write_device(sysfs, "missing_max", Some("raw"), None, Some(10));
        write_device(sysfs, "missing_brightness", Some("raw"), Some(100), None);
        assert_eq!(discover(sysfs), None);

        write_device(sysfs, "good", Some("platform"), Some(100), Some(50));
        assert_eq!(discover(sysfs).unwrap().name, "good");
    }

    #[test]
    fn percent_and_raw_round_safely_on_small_and_large_panels() {
        assert_eq!(percent_to_raw(5, 10), 1);
        assert_eq!(percent_to_raw(0, 10), 1);
        assert_eq!(percent_to_raw(100, 10), 10);
        assert_eq!(percent_to_raw(100, 96000), 96000);
        assert_eq!(percent_to_raw(60, 96000), 57600);
        assert_eq!(percent_to_raw(5, 96000), 4800);
        assert_eq!(percent_to_raw(50, 3), 2);
        assert_eq!(percent_to_raw(5, 1), 1);
        assert_eq!(percent_to_raw(60, 0), 0);
        assert_eq!(percent_to_raw(100, u64::MAX), u64::MAX);
        assert_eq!(percent_to_raw(0, u64::MAX), 1);
        let expected_half =
            ((u128::from(u64::MAX) * 50 + 50) / 100).min(u128::from(u64::MAX)) as u64;
        assert_eq!(percent_to_raw(50, u64::MAX), expected_half);
        for percent in 0..=100u8 {
            assert!(percent_to_raw(percent, 10) >= 1);
            assert!(percent_to_raw(percent, 96000) >= 1);
            assert!(percent_to_raw(percent, 1) == 1);
        }

        assert_eq!(raw_to_percent(0, 1000), 5);
        assert_eq!(raw_to_percent(0, 96000), 5);
        assert_eq!(raw_to_percent(1, 10), 10);
        assert_eq!(raw_to_percent(500, 1000), 50);
        assert_eq!(raw_to_percent(1000, 1000), 100);
        assert_eq!(raw_to_percent(48000, 96000), 50);
        assert_eq!(raw_to_percent(2500, 96000), 5);
        assert_eq!(raw_to_percent(999, 1000), 100);
        assert_eq!(raw_to_percent(5000, 1000), 100);
        assert_eq!(raw_to_percent(u64::MAX, u64::MAX), 100);
        assert_eq!(raw_to_percent(0, 0), 5);
        assert_eq!(raw_to_percent(u64::MAX, 0), 5);
    }

    #[test]
    fn step_never_wraps_and_never_reaches_zero() {
        assert_eq!(step_percent(60, 1), 65);
        assert_eq!(step_percent(60, -1), 55);
        assert_eq!(step_percent(100, 1), 100);
        assert_eq!(step_percent(5, -1), 5);
        assert_eq!(step_percent(0, 1), 10);
        assert_eq!(step_percent(0, -1), 5);
        assert_eq!(step_percent(60, -20), 5);
        assert_eq!(step_percent(60, 20), 100);
    }

    #[test]
    fn blank_sends_raw_zero_but_set_percent_never_goes_below_the_floor() {
        let fake = FakeBacklight::new(60, 1000);
        fake.blank();
        assert!(fake.blanked());
        assert_eq!(fake.raw(), 0);
        assert_eq!(fake.writes(), vec![0]);
        // `percent()` stays a valid 5..=100 reading while the panel is off.
        assert_eq!(fake.percent(), 60);

        let restored = fake.set_percent(0);
        assert_eq!(restored, MIN_BRIGHTNESS_PERCENT);
        assert!(!fake.blanked());
        assert_eq!(fake.raw(), 50);
        assert_eq!(fake.writes(), vec![0, 50]);
        for percent in 0..=100u8 {
            let fake = FakeBacklight::new(60, 1000);
            fake.blank();
            fake.set_percent(percent);
            assert!(
                fake.raw() >= 1,
                "set_percent({percent}) must never send raw 0"
            );
            assert_eq!(fake.raw(), percent_to_raw(percent.clamp(5, 100), 1000));
        }
    }

    #[test]
    fn fake_backlight_records_writes_and_clamps() {
        let fake = FakeBacklight::new(60, 1000);
        assert!(fake.available());
        assert_eq!(fake.percent(), 60);
        assert_eq!(fake.set_percent(65), 65);
        assert_eq!(fake.writes(), vec![650]);
        assert_eq!(fake.set_calls(), 1);
        assert_eq!(fake.raw(), 650);

        assert_eq!(fake.set_percent(0), 5);
        assert_eq!(fake.percent(), 5);
        assert_eq!(fake.raw(), 50);
        assert_eq!(fake.set_percent(200), 100);
        assert_eq!(fake.percent(), 100);
        assert_eq!(fake.raw(), 1000);

        let small = FakeBacklight::new(5, 10);
        assert!(small.raw() >= 1);
        assert_eq!(small.set_percent(5), 5);
        assert!(small.raw() >= 1);
        assert_eq!(small.writes(), vec![1]);

        let tiny = FakeBacklight::new(5, 7);
        assert!(tiny.raw() >= 1, "a small panel never starts at raw 0");
        assert!(tiny.percent() >= 5);
        assert_eq!(tiny.set_percent(5), 5);
        assert!(tiny.raw() >= 1);
        assert_eq!(tiny.writes(), vec![1]);

        let large = FakeBacklight::new(60, 96000);
        assert_eq!(large.set_percent(60), 60);
        assert_eq!(large.writes(), vec![57600]);

        let absent = FakeBacklight::absent();
        assert!(!absent.available());
        assert_eq!(absent.set_percent(50), 50);
        assert!(absent.writes().is_empty());
        assert_eq!(absent.set_calls(), 0);
    }

    #[test]
    fn startup_restores_saved_brightness_and_clamps_zero() {
        let mut settings = Settings {
            brightness: Some(60),
            ..Settings::default()
        };
        let fake = FakeBacklight::new(30, 1000);
        assert_eq!(apply_startup_brightness(&mut settings, &fake), Some(60));
        assert_eq!(settings.brightness, Some(60));
        assert_eq!(fake.percent(), 60);
        assert_eq!(fake.writes(), vec![600]);

        let mut zero = Settings {
            brightness: Some(0),
            ..Settings::default()
        };
        let fake = FakeBacklight::new(30, 1000);
        assert_eq!(apply_startup_brightness(&mut zero, &fake), Some(5));
        assert_eq!(zero.brightness, Some(5));
        assert_eq!(fake.percent(), 5);
        assert_eq!(fake.writes(), vec![50]);

        let mut too_high = Settings {
            brightness: Some(200),
            ..Settings::default()
        };
        let fake = FakeBacklight::new(30, 1000);
        assert_eq!(apply_startup_brightness(&mut too_high, &fake), Some(100));
        assert_eq!(fake.percent(), 100);
    }

    #[test]
    fn startup_keeps_hardware_level_when_nothing_is_saved_and_lifts_dark_panels() {
        let mut settings = Settings::default();
        let fake = FakeBacklight::new(40, 1000);
        assert_eq!(apply_startup_brightness(&mut settings, &fake), Some(40));
        assert_eq!(settings.brightness, None);
        assert_eq!(fake.percent(), 40);
        assert!(fake.writes().is_empty(), "no forced 100 % brightness");
        assert_eq!(fake.set_calls(), 0);

        let dark = FakeBacklight::from_raw(0, 1000);
        let mut settings = Settings::default();
        assert_eq!(apply_startup_brightness(&mut settings, &dark), Some(5));
        assert_eq!(dark.percent(), 5);
        assert_eq!(dark.writes(), vec![50]);
        assert_eq!(settings.brightness, None);
    }

    #[test]
    fn startup_without_backlight_does_nothing_and_keeps_saved_brightness() {
        let mut settings = Settings {
            brightness: Some(60),
            ..Settings::default()
        };
        let absent = FakeBacklight::absent();
        assert_eq!(apply_startup_brightness(&mut settings, &absent), None);
        assert_eq!(settings.brightness, Some(60));
        assert!(absent.writes().is_empty());
    }

    #[test]
    fn settings_persist_brightness_and_omit_it_when_unset() {
        let dir = tempdir().unwrap();
        fs::create_dir_all(dir.path().join(".carrel")).unwrap();
        let settings = Settings {
            brightness: Some(60),
            ..Settings::default()
        };
        settings.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).brightness, Some(60));
        let saved = fs::read_to_string(crate::settings::settings_path(dir.path())).unwrap();
        assert!(saved.contains("\"brightness\": 60"), "{saved}");

        let none = Settings::default();
        none.save(dir.path()).unwrap();
        assert_eq!(Settings::load(dir.path()).brightness, None);
        let saved = fs::read_to_string(crate::settings::settings_path(dir.path())).unwrap();
        assert!(!saved.contains("brightness"), "{saved}");

        fs::write(
            crate::settings::settings_path(dir.path()),
            br#"{"brightness": 0}"#,
        )
        .unwrap();
        assert_eq!(Settings::load(dir.path()).brightness, Some(5));
    }

    #[test]
    fn shot_override_parses_percent_and_none() {
        assert_eq!(
            parse_shot_brightness("60"),
            Some(ShotBrightness::Present(60))
        );
        assert_eq!(
            parse_shot_brightness(" 0 "),
            Some(ShotBrightness::Present(5))
        );
        assert_eq!(parse_shot_brightness("none"), Some(ShotBrightness::Absent));
        assert_eq!(parse_shot_brightness("NONE"), Some(ShotBrightness::Absent));
        assert_eq!(parse_shot_brightness("bogus"), None);
    }

    #[test]
    fn sys_backlight_reads_sysfs_and_skips_absent() {
        let dir = tempdir().unwrap();
        let sysfs = dir.path();
        write_device(sysfs, "panel", Some("platform"), Some(1000), Some(600));
        let real = SysBacklight::open(sysfs);
        assert!(real.available());
        assert_eq!(real.device_name(), Some("panel"));
        assert_eq!(real.max_brightness(), 1000);
        assert_eq!(real.percent(), 60);
        assert!(!real.is_dark());

        let dark_dir = tempdir().unwrap();
        write_device(
            dark_dir.path(),
            "panel",
            Some("platform"),
            Some(1000),
            Some(0),
        );
        let dark = SysBacklight::open(dark_dir.path());
        assert!(dark.available());
        assert_eq!(dark.percent(), 5);
        assert!(dark.is_dark());

        let none = SysBacklight::open(&dir.path().join("missing"));
        assert!(!none.available());
        assert_eq!(none.percent(), 100);
    }

    #[test]
    fn resync_skips_stale_generation_when_newer_write_is_queued() {
        let dir = tempdir().unwrap();
        let brightness_path = dir.path().join("brightness");
        fs::write(&brightness_path, "400\n").unwrap();

        let shared = (
            Mutex::new(WorkerState {
                pending: None,
                generation: 1,
                closed: false,
            }),
            Condvar::new(),
        );
        let percent = AtomicU8::new(45);
        let blanked = AtomicBool::new(false);

        // When generation 1 is still the latest and nothing newer is pending,
        // a failed write resyncs cached percent back to the sysfs reading (40%).
        resync_percent_if_latest(&shared, 1, &brightness_path, 1000, &percent, &blanked);
        assert_eq!(percent.load(Ordering::Relaxed), 40);
        assert!(!blanked.load(Ordering::Relaxed));

        // If a newer write (generation 2, 50%) is queued before generation 1's
        // failure finishes resyncing, the stale resync must NOT overwrite 50%.
        {
            let mut state = shared.0.lock().unwrap();
            state.generation = 2;
            state.pending = Some(PendingWrite {
                device: "panel".to_owned(),
                raw: 500,
                generation: 2,
            });
            percent.store(50, Ordering::Relaxed);
        }
        resync_percent_if_latest(&shared, 1, &brightness_path, 1000, &percent, &blanked);
        assert_eq!(percent.load(Ordering::Relaxed), 50);
    }
}
