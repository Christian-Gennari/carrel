//! Opt-in log of GTK main-loop stalls, for measuring typing on real hardware
//! and on the QEMU image (`tests/boot/run.py`, `typing-slow-disk`).
//!
//! Off unless `<writing>/.carrel/stall-log` exists or `CARREL_STALL_LOG=1`.
//! A timer asks to run every [`TICK`]; when it runs more than [`LIMIT`] late,
//! something held the main loop for that long and a line goes to the journal.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gtk::glib;

/// The longest a key may wait behind other main-loop work.
pub const LIMIT: Duration = Duration::from_millis(50);
const TICK: Duration = Duration::from_millis(5);

thread_local! {
    static WATCHING: Cell<bool> = const { Cell::new(false) };
    static TYPED: Cell<bool> = const { Cell::new(false) };
}

/// Start the log when it was asked for.
pub fn install(root: &Path) {
    let wanted = std::env::var("CARREL_STALL_LOG").as_deref() == Ok("1")
        || root.join(".carrel").join("stall-log").exists();
    if !wanted {
        return;
    }
    eprintln!("carrel-stall: watching");
    WATCHING.set(true);
    explain();
    watch(|late| eprintln!("carrel-stall: {} ms", late.as_millis()));
}

/// Sample the main thread from a second one, and log what it waits for while
/// it is held: the kernel function it sleeps in, and its page faults that
/// read the disk since the last beat.
fn explain() {
    let beat = Arc::new(AtomicU64::new(0));
    let ours = Arc::clone(&beat);
    glib::timeout_add_local(TICK, move || {
        ours.fetch_add(1, Ordering::Relaxed);
        glib::ControlFlow::Continue
    });
    let Ok(task) = std::fs::read_link("/proc/thread-self") else {
        return;
    };
    let task = Path::new("/proc").join(task);
    std::thread::spawn(move || {
        let read = |name: &str| std::fs::read_to_string(task.join(name)).unwrap_or_default();
        let faults = || {
            let stat = read("stat");
            let after = stat.rsplit(") ").next().unwrap_or_default().to_owned();
            let field = |n: usize| after.split(' ').nth(n).unwrap_or("?").to_owned();
            (field(0), field(9))
        };
        let mut said = String::new();
        let (mut last, mut before) = (0, faults().1);
        loop {
            std::thread::sleep(LIMIT / 2);
            let now = beat.load(Ordering::Relaxed);
            let (state, reads) = faults();
            if now == last {
                let held = format!(
                    "state {state}, in {}, syscall {}, disk faults {before} to {reads}",
                    read("wchan"),
                    read("syscall").split(' ').next().unwrap_or_default().trim(),
                );
                if held != said {
                    eprintln!("carrel-stall: held: {held}");
                    said = held;
                }
            }
            (last, before) = (now, reads);
        }
    });
}

/// Note the first edit, so start-up work can be told apart from typing.
pub fn edited() {
    if WATCHING.get() && !TYPED.replace(true) {
        eprintln!("carrel-stall: typing");
    }
}

/// Put `text` in the log, to tell the stalls of one phase from another.
pub fn note(text: &str) {
    if WATCHING.get() {
        eprintln!("carrel-stall: {text}");
    }
}

/// Call `report` with the lateness of every tick that is over [`LIMIT`], for
/// as long as the returned handle is not set.
pub fn watch(report: impl Fn(Duration) + 'static) -> Rc<Cell<bool>> {
    let stop = Rc::new(Cell::new(false));
    let stopped = Rc::clone(&stop);
    let last = Cell::new(Instant::now());
    glib::timeout_add_local(TICK, move || {
        let now = Instant::now();
        let late = now.duration_since(last.replace(now)).saturating_sub(TICK);
        if late > LIMIT {
            report(late);
        }
        if stopped.get() {
            glib::ControlFlow::Break
        } else {
            glib::ControlFlow::Continue
        }
    });
    stop
}
