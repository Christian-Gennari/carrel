//! Idle screen dim and screen off on battery (issue #117).
//!
//! The pure [`IdleMachine`] decides when an inactive laptop on battery dims
//! the backlight and then turns the screen off. [`IdleController`] binds that
//! machine to GTK, the backlight, the battery reading and the editor flush.
//!
//! Only on battery (`present && !charging`) does the screen dim or turn off.
//! Dimming never changes `settings.brightness`: the writer's chosen level is
//! remembered in memory and restored on the next input.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use gtk::glib;
use gtk::prelude::*;

use crate::backlight::{clamp_percent, Backlight};
use crate::battery::Battery;
use crate::settings::Settings;

/// Idle brightness cap: dimming never goes brighter than this, and never
/// below the safe 5 % floor.
pub const DIM_PERCENT: u8 = 15;

/// Default delay without input before the screen dims, on battery.
pub const DEFAULT_DIM_AFTER: Duration = Duration::from_secs(3 * 60);
/// Default delay without input before the screen turns off, on battery.
pub const DEFAULT_OFF_AFTER: Duration = Duration::from_secs(5 * 60);

/// Which idle phase the screen is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdlePhase {
    Active,
    Dimmed,
    Off,
}

/// Timings for the idle screen transitions. Tests use short values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IdleConfig {
    pub dim_after: Duration,
    pub off_after: Duration,
}

impl Default for IdleConfig {
    fn default() -> Self {
        Self {
            dim_after: DEFAULT_DIM_AFTER,
            off_after: DEFAULT_OFF_AFTER,
        }
    }
}

/// What happened when the writer provided input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleActivity {
    /// Already active: only the timer restarted; the key passes through.
    StayedActive,
    /// The screen was dimmed: restore brightness; the key passes through.
    WokeFromDim { restore_percent: u8 },
    /// The screen was off: restore brightness and hide the veil; the key is
    /// consumed so it cannot type, delete or trigger an action.
    WokeFromOff { restore_percent: u8 },
}

impl IdleActivity {
    pub fn consume_key(self) -> bool {
        matches!(self, Self::WokeFromOff { .. })
    }

    pub fn restore_percent(self) -> Option<u8> {
        match self {
            Self::StayedActive => None,
            Self::WokeFromDim { restore_percent } | Self::WokeFromOff { restore_percent } => {
                Some(restore_percent)
            }
        }
    }

    pub fn from_off(self) -> bool {
        matches!(self, Self::WokeFromOff { .. })
    }
}

/// What happened on an idle timer tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleTick {
    StayActive,
    /// Lower the backlight to `dim_percent`; remember `restore_percent`.
    Dim {
        restore_percent: u8,
        dim_percent: u8,
    },
    /// Flush the editor, blank the panel and show the black veil.
    TurnOff,
}

/// What changed when the battery/charger state was observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleBatteryChange {
    /// Still on the same side (battery or mains): leave the timer alone.
    Unchanged,
    /// Moved to mains or no battery while active: the idle timer is disarmed.
    Disarmed,
    /// Moved from mains to battery while active: start a fresh idle delay.
    Armed,
    /// Plugging in or removing the battery woke the screen.
    Woke {
        restore_percent: Option<u8>,
        from_off: bool,
    },
}

/// The pure idle state machine. No GTK, no hardware, no clock of its own.
#[derive(Debug, Clone)]
pub struct IdleMachine {
    config: IdleConfig,
    phase: IdlePhase,
    on_battery: bool,
    last_activity: Instant,
    /// The writer's brightness before dimming, kept across Dimmed and Off.
    restore_percent: Option<u8>,
}

impl IdleMachine {
    pub fn new(config: IdleConfig) -> Self {
        let now = Instant::now();
        Self {
            config,
            phase: IdlePhase::Active,
            on_battery: false,
            last_activity: now,
            restore_percent: None,
        }
    }

    pub fn config(&self) -> IdleConfig {
        self.config
    }

    pub fn set_config(&mut self, config: IdleConfig) {
        self.config = config;
    }

    pub fn phase(&self) -> IdlePhase {
        self.phase
    }

    pub fn on_battery(&self) -> bool {
        self.on_battery
    }

    pub fn last_activity(&self) -> Instant {
        self.last_activity
    }

    pub fn restore_percent(&self) -> Option<u8> {
        self.restore_percent
    }

    /// Input from the writer (key, pointer, wake signal).
    pub fn activity(&mut self, now: Instant) -> IdleActivity {
        let phase = self.phase;
        self.last_activity = now;
        self.phase = IdlePhase::Active;
        match phase {
            IdlePhase::Active => {
                self.restore_percent = None;
                IdleActivity::StayedActive
            }
            IdlePhase::Dimmed => {
                let restore_percent = self
                    .restore_percent
                    .take()
                    .unwrap_or(crate::backlight::MIN_BRIGHTNESS_PERCENT);
                IdleActivity::WokeFromDim { restore_percent }
            }
            IdlePhase::Off => {
                let restore_percent = self
                    .restore_percent
                    .take()
                    .unwrap_or(crate::backlight::MIN_BRIGHTNESS_PERCENT);
                IdleActivity::WokeFromOff { restore_percent }
            }
        }
    }

    /// Observe the battery/charger state. Only transitions matter; a percent
    /// update while still on battery does not restart the timer.
    pub fn set_on_battery(&mut self, on_battery: bool, now: Instant) -> IdleBatteryChange {
        if on_battery == self.on_battery {
            return IdleBatteryChange::Unchanged;
        }
        self.on_battery = on_battery;
        self.last_activity = now;
        if !on_battery {
            let was = self.phase;
            let restore_percent = self.restore_percent.take();
            self.phase = IdlePhase::Active;
            return match was {
                IdlePhase::Active => IdleBatteryChange::Disarmed,
                IdlePhase::Dimmed | IdlePhase::Off => IdleBatteryChange::Woke {
                    restore_percent,
                    from_off: was == IdlePhase::Off,
                },
            };
        }
        // Back on battery: the writer gets a full delay before dimming.
        if self.phase != IdlePhase::Active {
            self.phase = IdlePhase::Active;
            self.restore_percent = None;
        }
        IdleBatteryChange::Armed
    }

    /// The writer changed brightness (Settings row or hardware key). The
    /// dimmed/off state resets and `restore_percent` is dropped because the new
    /// value is now the level to restore on a future dim.
    pub fn brightness_changed(&mut self, _percent: u8, now: Instant) -> bool {
        let was_off = self.phase == IdlePhase::Off;
        self.phase = IdlePhase::Active;
        self.restore_percent = None;
        self.last_activity = now;
        was_off
    }

    /// Advance the state machine at `now`. `current_percent` is the writer's
    /// current brightness (`settings.brightness` or the hardware level).
    pub fn tick(&mut self, now: Instant, current_percent: u8) -> IdleTick {
        if !self.on_battery || self.phase == IdlePhase::Off {
            return IdleTick::StayActive;
        }
        let elapsed = now.saturating_duration_since(self.last_activity);
        match self.phase {
            IdlePhase::Active => {
                if elapsed < self.config.dim_after {
                    return IdleTick::StayActive;
                }
                let restore_percent = clamp_percent(current_percent);
                self.restore_percent = Some(restore_percent);
                if elapsed >= self.config.off_after {
                    self.phase = IdlePhase::Off;
                    return IdleTick::TurnOff;
                }
                self.phase = IdlePhase::Dimmed;
                let dim_percent = clamp_percent(restore_percent.min(DIM_PERCENT));
                IdleTick::Dim {
                    restore_percent,
                    dim_percent,
                }
            }
            IdlePhase::Dimmed => {
                if elapsed >= self.config.off_after {
                    self.phase = IdlePhase::Off;
                    IdleTick::TurnOff
                } else {
                    IdleTick::StayActive
                }
            }
            IdlePhase::Off => IdleTick::StayActive,
        }
    }
}

/// GTK/backlight/editor binding for [`IdleMachine`].
pub struct IdleController {
    machine: RefCell<IdleMachine>,
    backlight: Rc<dyn Backlight>,
    battery: Rc<dyn Battery>,
    settings: Rc<RefCell<Settings>>,
    /// Fullscreen pure-black layer over the window while the screen is off.
    veil: gtk::DrawingArea,
    timer: Cell<Option<glib::SourceId>>,
    generation: Cell<u64>,
    flush: RefCell<Option<Rc<dyn Fn()>>>,
    on_blank: RefCell<Option<Rc<dyn Fn()>>>,
}

impl IdleController {
    pub fn new(
        backlight: Rc<dyn Backlight>,
        battery: Rc<dyn Battery>,
        settings: Rc<RefCell<Settings>>,
    ) -> Rc<Self> {
        let veil = gtk::DrawingArea::new();
        veil.set_hexpand(true);
        veil.set_vexpand(true);
        veil.set_halign(gtk::Align::Fill);
        veil.set_valign(gtk::Align::Fill);
        veil.set_can_target(true);
        veil.set_focusable(false);
        veil.set_visible(false);
        veil.add_css_class("idle-blank");
        veil.set_draw_func(|_, context, width, height| {
            context.set_source_rgb(0.0, 0.0, 0.0);
            context.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
            let _ = context.fill();
        });

        let mut machine = IdleMachine::new(IdleConfig::default());
        let on_battery = battery.present() && !battery.charging();
        if on_battery {
            let _ = machine.set_on_battery(true, Instant::now());
        }
        let controller = Rc::new(Self {
            machine: RefCell::new(machine),
            backlight,
            battery,
            settings,
            veil,
            timer: Cell::new(None),
            generation: Cell::new(0),
            flush: RefCell::new(None),
            on_blank: RefCell::new(None),
        });
        controller.rearm();
        controller
    }

    /// The fullscreen black layer; add it to the window overlay on top of
    /// every screen and palette.
    pub fn overlay(&self) -> &gtk::DrawingArea {
        &self.veil
    }

    pub fn phase(&self) -> IdlePhase {
        self.machine.borrow().phase()
    }

    pub fn restore_percent(&self) -> Option<u8> {
        self.machine.borrow().restore_percent()
    }

    pub fn on_battery(&self) -> bool {
        self.machine.borrow().on_battery()
    }

    pub fn veil_visible(&self) -> bool {
        self.veil.is_visible()
    }

    pub fn set_config(self: &Rc<Self>, config: IdleConfig) {
        self.machine.borrow_mut().set_config(config);
        self.rearm();
    }

    /// Give the controller a way to flush the open document before the screen
    /// turns off (Rule 3: nothing is lost).
    pub fn set_flush(&self, flush: impl Fn() + 'static) {
        *self.flush.borrow_mut() = Some(Rc::new(flush));
    }

    /// Give the controller a way to dismiss surfaces that live in separate
    /// native windows (such as the Quotes popover) before the screen blanks.
    pub fn set_on_blank(&self, on_blank: impl Fn() + 'static) {
        *self.on_blank.borrow_mut() = Some(Rc::new(on_blank));
    }

    fn rearm(self: &Rc<Self>) {
        if let Some(id) = self.timer.take() {
            id.remove();
        }
        let generation = self.generation.get().wrapping_add(1);
        self.generation.set(generation);
        let (on_battery, phase, last_activity, config) = {
            let machine = self.machine.borrow();
            (
                machine.on_battery(),
                machine.phase(),
                machine.last_activity(),
                machine.config(),
            )
        };
        if !on_battery || phase == IdlePhase::Off {
            return;
        }
        let interval = match phase {
            IdlePhase::Active => config.dim_after,
            IdlePhase::Dimmed => config.off_after,
            IdlePhase::Off => return,
        };
        let elapsed = Instant::now().saturating_duration_since(last_activity);
        let delay = interval.saturating_sub(elapsed);
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(delay, move || {
            let Some(controller) = weak.upgrade() else {
                return;
            };
            if controller.generation.get() != generation {
                return;
            }
            controller.timer.set(None);
            controller.on_timer();
        });
        self.timer.set(Some(id));
    }

    fn current_percent(&self) -> u8 {
        let settings = self.settings.borrow();
        clamp_percent(
            settings
                .brightness
                .unwrap_or_else(|| self.backlight.percent()),
        )
    }

    fn on_timer(self: &Rc<Self>) {
        let tick = self
            .machine
            .borrow_mut()
            .tick(Instant::now(), self.current_percent());
        match tick {
            IdleTick::StayActive => {}
            IdleTick::Dim { dim_percent, .. } => {
                self.backlight.set_percent(dim_percent);
            }
            IdleTick::TurnOff => {
                // Dismiss separate native surfaces first: closing the Quotes
                // popover can take back a shortcut-typed `@`, and that edit
                // must be included in the flush below.
                let on_blank = self.on_blank.borrow().clone();
                if let Some(on_blank) = on_blank {
                    on_blank();
                }
                let flush = self.flush.borrow().clone();
                if let Some(flush) = flush {
                    flush();
                }
                self.backlight.blank();
                self.veil.set_visible(true);
            }
        }
        self.rearm();
    }

    fn apply_activity(&self, activity: IdleActivity) {
        match activity {
            IdleActivity::StayedActive => {}
            IdleActivity::WokeFromDim { restore_percent } => {
                self.backlight.set_percent(restore_percent);
            }
            IdleActivity::WokeFromOff { restore_percent } => {
                self.backlight.set_percent(restore_percent);
                self.veil.set_visible(false);
            }
        }
    }

    /// Any key or pointer event. Returns true only when the screen was off and
    /// the key must be consumed (wake only).
    pub fn on_activity(self: &Rc<Self>) -> bool {
        let activity = self.machine.borrow_mut().activity(Instant::now());
        self.apply_activity(activity);
        self.rearm();
        activity.consume_key()
    }

    /// logind resumed from suspend: wake and restart the idle delay.
    pub fn on_wake(self: &Rc<Self>) {
        let activity = self.machine.borrow_mut().activity(Instant::now());
        self.apply_activity(activity);
        self.rearm();
    }

    /// Re-read the battery trait after a daemon battery event.
    pub fn on_battery_event(self: &Rc<Self>) {
        let on_battery = self.battery.present() && !self.battery.charging();
        let change = self
            .machine
            .borrow_mut()
            .set_on_battery(on_battery, Instant::now());
        if let IdleBatteryChange::Woke {
            restore_percent,
            from_off,
        } = change
        {
            if let Some(percent) = restore_percent {
                self.backlight.set_percent(percent);
            }
            if from_off {
                self.veil.set_visible(false);
            }
        }
        self.rearm();
    }

    /// Settings or a brightness key changed the writer's level.
    pub fn on_brightness_changed(self: &Rc<Self>, percent: u8) {
        let was_off = self
            .machine
            .borrow_mut()
            .brightness_changed(percent, Instant::now());
        if was_off {
            self.veil.set_visible(false);
        }
        self.rearm();
    }

    /// Notify on pointer motion, clicks and scrolling anywhere in the window.
    pub fn attach_pointer_activity<W: IsA<gtk::Widget>>(self: &Rc<Self>, window: &W) {
        let weak = Rc::downgrade(self);
        let motion = gtk::EventControllerMotion::new();
        motion.set_propagation_phase(gtk::PropagationPhase::Capture);
        motion.connect_motion(move |_, _, _| {
            if let Some(controller) = weak.upgrade() {
                let _ = controller.on_activity();
            }
        });
        window.add_controller(motion);

        let weak = Rc::downgrade(self);
        let click = gtk::GestureClick::new();
        click.set_propagation_phase(gtk::PropagationPhase::Capture);
        click.connect_pressed(move |_, _, _, _| {
            if let Some(controller) = weak.upgrade() {
                let _ = controller.on_activity();
            }
        });
        window.add_controller(click);

        let weak = Rc::downgrade(self);
        let scroll = gtk::EventControllerScroll::new(gtk::EventControllerScrollFlags::BOTH_AXES);
        scroll.set_propagation_phase(gtk::PropagationPhase::Capture);
        scroll.connect_scroll(move |_, _, _| {
            if let Some(controller) = weak.upgrade() {
                let _ = controller.on_activity();
            }
            glib::Propagation::Proceed
        });
        window.add_controller(scroll);
    }
}

impl Drop for IdleController {
    fn drop(&mut self) {
        if let Some(id) = self.timer.take() {
            id.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(base: Instant, millis: u64) -> Instant {
        base + Duration::from_millis(millis)
    }

    fn config(dim_ms: u64, off_ms: u64) -> IdleConfig {
        IdleConfig {
            dim_after: Duration::from_millis(dim_ms),
            off_after: Duration::from_millis(off_ms),
        }
    }

    #[test]
    fn defaults_are_three_minutes_to_dim_and_five_minutes_to_off() {
        let config = IdleConfig::default();
        assert_eq!(config.dim_after, Duration::from_secs(180));
        assert_eq!(config.off_after, Duration::from_secs(300));
        let machine = IdleMachine::new(config);
        assert_eq!(machine.phase(), IdlePhase::Active);
        assert!(!machine.on_battery());
        assert_eq!(machine.restore_percent(), None);
    }

    #[test]
    fn on_battery_dims_at_the_cap_and_turns_off_after_five_minutes() {
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(180_000, 300_000));
        assert_eq!(machine.set_on_battery(true, base), IdleBatteryChange::Armed);
        assert_eq!(machine.tick(at(base, 179_999), 60), IdleTick::StayActive);
        assert_eq!(
            machine.tick(at(base, 180_000), 60),
            IdleTick::Dim {
                restore_percent: 60,
                dim_percent: 15
            }
        );
        assert_eq!(machine.phase(), IdlePhase::Dimmed);
        assert_eq!(machine.restore_percent(), Some(60));
        assert_eq!(machine.tick(at(base, 299_999), 15), IdleTick::StayActive);
        assert_eq!(machine.tick(at(base, 300_000), 15), IdleTick::TurnOff);
        assert_eq!(machine.phase(), IdlePhase::Off);
        assert_eq!(machine.restore_percent(), Some(60));
    }

    #[test]
    fn a_low_brightness_stays_at_its_current_level_when_dimming() {
        for percent in [5, 8, 10, 15] {
            let base = Instant::now();
            let mut machine = IdleMachine::new(config(10, 20));
            machine.set_on_battery(true, base);
            assert_eq!(
                machine.tick(at(base, 10), percent),
                IdleTick::Dim {
                    restore_percent: percent,
                    dim_percent: percent
                },
                "brightness {percent} must not change when dimming"
            );
        }
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 20));
        machine.set_on_battery(true, base);
        assert_eq!(
            machine.tick(at(base, 10), 40),
            IdleTick::Dim {
                restore_percent: 40,
                dim_percent: 15
            }
        );
    }

    #[test]
    fn plugged_in_or_no_battery_never_dims_or_turns_off() {
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 20));
        let _ = machine.set_on_battery(false, base);
        assert_eq!(machine.tick(at(base, 1_000_000), 80), IdleTick::StayActive);
        assert_eq!(machine.phase(), IdlePhase::Active);
        let mut machine = IdleMachine::new(config(10, 20));
        assert_eq!(
            machine.set_on_battery(false, base),
            IdleBatteryChange::Unchanged
        );
        assert_eq!(machine.tick(at(base, 1_000_000), 80), IdleTick::StayActive);
    }

    #[test]
    fn dim_and_off_keep_the_restore_percent_and_never_touch_settings_brightness() {
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 20));
        machine.set_on_battery(true, base);
        assert_eq!(
            machine.tick(at(base, 10), 60),
            IdleTick::Dim {
                restore_percent: 60,
                dim_percent: 15
            }
        );
        // Activity from the dimmed state restores the exact pre-dim level.
        assert_eq!(
            machine.activity(at(base, 15)),
            IdleActivity::WokeFromDim {
                restore_percent: 60
            }
        );
        assert!(!IdleActivity::WokeFromDim {
            restore_percent: 60
        }
        .consume_key());

        // Dim -> Off -> wake restores the same pre-dim level.
        assert_eq!(
            machine.tick(at(base, 25), 60),
            IdleTick::Dim {
                restore_percent: 60,
                dim_percent: 15
            }
        );
        assert_eq!(machine.tick(at(base, 35), 15), IdleTick::TurnOff);
        let woke = machine.activity(at(base, 36));
        assert_eq!(
            woke,
            IdleActivity::WokeFromOff {
                restore_percent: 60
            }
        );
        assert!(woke.consume_key());
        assert_eq!(machine.phase(), IdlePhase::Active);
        assert_eq!(machine.restore_percent(), None);
    }

    #[test]
    fn a_dimmed_wake_passes_the_key_through_and_an_off_wake_consumes_it() {
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 30));
        machine.set_on_battery(true, base);
        machine.tick(at(base, 10), 50);
        let dim = machine.activity(at(base, 12));
        assert!(!dim.consume_key());
        machine.tick(at(base, 32), 50);
        assert_eq!(machine.phase(), IdlePhase::Dimmed);
        assert_eq!(machine.tick(at(base, 52), 15), IdleTick::TurnOff);
        let off = machine.activity(at(base, 53));
        assert!(off.consume_key());
    }

    #[test]
    fn charger_plugged_wakes_from_dim_or_off_and_disarms() {
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 20));
        machine.set_on_battery(true, base);
        machine.tick(at(base, 10), 70);
        assert_eq!(
            machine.set_on_battery(false, at(base, 15)),
            IdleBatteryChange::Woke {
                restore_percent: Some(70),
                from_off: false
            }
        );
        assert_eq!(machine.phase(), IdlePhase::Active);

        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 20));
        machine.set_on_battery(true, base);
        machine.tick(at(base, 10), 70);
        machine.tick(at(base, 20), 15);
        assert_eq!(machine.phase(), IdlePhase::Off);
        assert_eq!(
            machine.set_on_battery(false, at(base, 25)),
            IdleBatteryChange::Woke {
                restore_percent: Some(70),
                from_off: true
            }
        );
        assert_eq!(machine.phase(), IdlePhase::Active);
        assert_eq!(machine.tick(at(base, 100_000), 70), IdleTick::StayActive);
    }

    #[test]
    fn unplugging_starts_a_fresh_delay_and_battery_percent_updates_do_not_reset_it() {
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 20));
        assert_eq!(machine.set_on_battery(true, base), IdleBatteryChange::Armed);
        assert_eq!(
            machine.set_on_battery(true, at(base, 8)),
            IdleBatteryChange::Unchanged
        );
        assert_eq!(
            machine.tick(at(base, 10), 50),
            IdleTick::Dim {
                restore_percent: 50,
                dim_percent: 15
            }
        );
        assert_eq!(
            machine.set_on_battery(false, at(base, 12)),
            IdleBatteryChange::Woke {
                restore_percent: Some(50),
                from_off: false
            }
        );
        assert_eq!(
            machine.set_on_battery(true, at(base, 20)),
            IdleBatteryChange::Armed
        );
        assert_eq!(machine.tick(at(base, 25), 50), IdleTick::StayActive);
        assert_eq!(
            machine.tick(at(base, 30), 50),
            IdleTick::Dim {
                restore_percent: 50,
                dim_percent: 15
            }
        );
    }

    #[test]
    fn changing_brightness_while_dimmed_or_off_resets_the_state_and_restore() {
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 20));
        machine.set_on_battery(true, base);
        machine.tick(at(base, 10), 60);
        assert!(!machine.brightness_changed(75, at(base, 12)));
        assert_eq!(machine.phase(), IdlePhase::Active);
        assert_eq!(machine.restore_percent(), None);
        assert_eq!(
            machine.tick(at(base, 22), 75),
            IdleTick::Dim {
                restore_percent: 75,
                dim_percent: 15
            }
        );
        machine.tick(at(base, 32), 15);
        assert_eq!(machine.phase(), IdlePhase::Off);
        assert!(machine.brightness_changed(40, at(base, 33)));
        assert_eq!(machine.phase(), IdlePhase::Active);
        assert_eq!(machine.restore_percent(), None);
    }

    #[test]
    fn a_tick_that_jumps_past_off_goes_straight_to_off() {
        let base = Instant::now();
        let mut machine = IdleMachine::new(config(10, 20));
        machine.set_on_battery(true, base);
        assert_eq!(machine.tick(at(base, 25), 80), IdleTick::TurnOff);
        assert_eq!(machine.phase(), IdlePhase::Off);
        assert_eq!(machine.restore_percent(), Some(80));
    }
}
