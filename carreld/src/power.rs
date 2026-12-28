//! Battery (UPower) and sleep (logind).
//!
//! The daemon watches the battery, reports changes to the shell and suspends at
//! 3 % when the charger is not connected — after committing history. logind
//! delay inhibitors give the daemon time to commit before the system sleeps,
//! and to sync once more before it powers off.

use std::os::fd::OwnedFd;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Mutex};
use zbus::proxy::SignalStream;
use zbus::Connection;

/// Suspend threshold from `spec/03-ui.md`.
pub const LOW_BATTERY_PERCENT: u8 = 3;

const UPOWER: &str = "org.freedesktop.UPower";
const UPOWER_PATH: &str = "/org/freedesktop/UPower";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_PATH: &str = "/org/freedesktop/login1";

const UPOWER_DEVICE_BATTERY: u32 = 2;
const UPOWER_STATE_CHARGING: u32 = 1;
const UPOWER_STATE_FULLY_CHARGED: u32 = 4;
const UPOWER_STATE_PENDING_CHARGE: u32 = 5;

/// The battery as the bottom line and the Battery screen show it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, zbus::zvariant::Type)]
pub struct BatteryStatus {
    /// False on a desktop without a battery.
    pub present: bool,
    /// 0-100.
    pub percent: u8,
    /// True while the charger is connected and the battery is filling.
    pub charging: bool,
}

impl BatteryStatus {
    pub const UNKNOWN: Self = Self {
        present: false,
        percent: 0,
        charging: false,
    };
}

/// Battery readings, abstracted so the 3 % policy is testable with a fake.
#[async_trait]
pub trait Power: Send + Sync {
    async fn battery(&self) -> Result<BatteryStatus>;

    /// Keep watching the battery. Once the subscription is active, send `()`
    /// on `events` (the caller then reads the battery immediately, closing
    /// any gap between a read and the subscription), and send `()` again
    /// after every change. Returns `Err` when the service is unavailable or
    /// its signal stream ended (the daemon then falls back to a slow poll).
    async fn watch_changes(&self, events: mpsc::Sender<()>) -> Result<()> {
        let _ = events;
        bail!("battery change notifications are unavailable")
    }
}

/// A persistent connection slot: reuse one bus connection until it closes,
/// and reconnect cleanly when the service restarts or a call fails.
#[derive(Debug)]
struct ConnectionCache<T> {
    slot: Mutex<Option<T>>,
}

impl<T> Default for ConnectionCache<T> {
    fn default() -> Self {
        Self {
            slot: Mutex::new(None),
        }
    }
}

impl<T: Clone> ConnectionCache<T> {
    async fn get_or_connect<F, Fut>(&self, is_closed: impl Fn(&T) -> bool, connect: F) -> Result<T>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<T>>,
    {
        let mut slot = self.slot.lock().await;
        if let Some(existing) = slot.as_ref() {
            if !is_closed(existing) {
                return Ok(existing.clone());
            }
        }
        let fresh = connect().await?;
        *slot = Some(fresh.clone());
        Ok(fresh)
    }

    async fn clear(&self) {
        *self.slot.lock().await = None;
    }
}

/// UPower over the system bus, with one cached connection (issue #117).
pub struct UPowerPower {
    connection: ConnectionCache<Connection>,
}

impl Default for UPowerPower {
    fn default() -> Self {
        Self::new()
    }
}

impl UPowerPower {
    pub fn new() -> Self {
        Self {
            connection: ConnectionCache::default(),
        }
    }

    async fn connection(&self) -> Result<Connection> {
        self.connection
            .get_or_connect(
                |connection| connection.is_closed(),
                || async {
                    Connection::system()
                        .await
                        .context("connect to the system bus to reach UPower")
                },
            )
            .await
    }

    async fn forget_connection(&self) {
        self.connection.clear().await;
    }
}

async fn battery_with(connection: &Connection) -> Result<BatteryStatus> {
    let upower = zbus::Proxy::new(connection, UPOWER, UPOWER_PATH, UPOWER).await?;

    // Prefer the display device: UPower aggregates several batteries there.
    if let Ok(path) = upower
        .get_property::<zbus::zvariant::OwnedObjectPath>("DisplayDevice")
        .await
    {
        if let Ok(status) = read_device(connection, path.as_str()).await {
            return Ok(status);
        }
    }

    let reply = upower.call_method("EnumerateDevices", &()).await?;
    let devices: Vec<zbus::zvariant::OwnedObjectPath> = reply.body().deserialize()?;
    let mut best: Option<BatteryStatus> = None;
    for path in devices {
        let Ok(status) = read_battery(connection, path.as_str()).await else {
            continue;
        };
        if !status.present {
            continue;
        }
        best = Some(match best {
            Some(current) if current.percent <= status.percent => BatteryStatus {
                present: true,
                // Charging wins: the laptop is on the charger.
                charging: current.charging || status.charging,
                ..current
            },
            _ => status,
        });
    }
    Ok(best.unwrap_or(BatteryStatus::UNKNOWN))
}

async fn watch_upower_changes(connection: &Connection, events: &mpsc::Sender<()>) -> Result<()> {
    let upower = zbus::Proxy::new(connection, UPOWER, UPOWER_PATH, UPOWER).await?;
    // Reading the display device path also proves UPower is actually on the
    // bus; an absent service returns an error and the daemon falls back to a
    // slow poll instead of waiting forever on match rules.
    let display: zbus::zvariant::OwnedObjectPath = upower
        .get_property("DisplayDevice")
        .await
        .context("read UPower DisplayDevice")?;
    let properties = zbus::Proxy::new(
        connection,
        UPOWER,
        display.as_str(),
        "org.freedesktop.DBus.Properties",
    )
    .await?;
    let changed = properties.receive_signal("PropertiesChanged").await?;
    let added = upower.receive_signal("DeviceAdded").await?;
    let removed = upower.receive_signal("DeviceRemoved").await?;
    let mut events_stream =
        futures_util::stream::select(changed, futures_util::stream::select(added, removed));
    // The match rules are now installed. Tell the watcher to read the
    // battery once so a change between its previous read and this
    // subscription cannot be missed.
    let _ = events.try_send(());
    loop {
        match events_stream.next().await {
            Some(_) => {
                let _ = events.try_send(());
            }
            None => bail!("the UPower signal stream ended"),
        }
    }
}

#[async_trait]
impl Power for UPowerPower {
    async fn battery(&self) -> Result<BatteryStatus> {
        let connection = self.connection().await?;
        match battery_with(&connection).await {
            Ok(status) => Ok(status),
            Err(error) => {
                self.forget_connection().await;
                Err(error)
            }
        }
    }

    async fn watch_changes(&self, events: mpsc::Sender<()>) -> Result<()> {
        let connection = self.connection().await?;
        match watch_upower_changes(&connection, &events).await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.forget_connection().await;
                Err(error)
            }
        }
    }
}

async fn device_proxy<'a>(connection: &'a Connection, path: &'a str) -> Result<zbus::Proxy<'a>> {
    Ok(zbus::Proxy::new(connection, UPOWER, path, "org.freedesktop.UPower.Device").await?)
}

async fn read_device(connection: &Connection, path: &str) -> Result<BatteryStatus> {
    let proxy = device_proxy(connection, path).await?;
    let present: bool = proxy.get_property("IsPresent").await.unwrap_or(false);
    if !present {
        return Ok(BatteryStatus::UNKNOWN);
    }
    let percentage: f64 = proxy.get_property("Percentage").await.unwrap_or(0.0);
    let state: u32 = proxy.get_property("State").await.unwrap_or(0);
    Ok(BatteryStatus {
        present: true,
        percent: percentage.clamp(0.0, 100.0).round() as u8,
        charging: is_charging(state),
    })
}

async fn read_battery(connection: &Connection, path: &str) -> Result<BatteryStatus> {
    let proxy = device_proxy(connection, path).await?;
    let kind: u32 = proxy.get_property("Type").await.unwrap_or(0);
    if kind != UPOWER_DEVICE_BATTERY {
        bail!("not a battery");
    }
    read_device(connection, path).await
}

fn is_charging(state: u32) -> bool {
    matches!(
        state,
        UPOWER_STATE_CHARGING | UPOWER_STATE_FULLY_CHARGED | UPOWER_STATE_PENDING_CHARGE
    )
}

/// A held logind delay inhibitor. Dropping it lets the system go on to sleep
/// or power off; that is the acknowledgement logind waits for.
#[async_trait]
pub trait DelayGuard: Send {
    /// Resolve when logind announces what this guard delays.
    async fn wait_pending(&mut self) -> Result<()>;
}

/// logind, abstracted so the sleep and shutdown paths are testable.
#[async_trait]
pub trait Session: Send + Sync {
    /// Ask logind to suspend now (low battery, or the Command palette).
    async fn suspend(&self) -> Result<()>;
    /// Ask logind to shut the computer down.
    async fn shut_down(&self) -> Result<()>;
    /// Ask logind to restart the computer.
    async fn restart(&self) -> Result<()>;
    /// Take a delay inhibitor for the next suspend.
    async fn inhibit_sleep(&self) -> Result<Box<dyn DelayGuard>>;
    /// Take a delay inhibitor for the next power off or reboot.
    async fn inhibit_shutdown(&self) -> Result<Box<dyn DelayGuard>>;
    /// Resolve after the system resumed from a suspend.
    async fn wait_resume(&self) -> Result<()>;
}

/// logind over the system bus.
#[derive(Default)]
pub struct LogindSession {
    connection: Mutex<Option<Connection>>,
    resume: Mutex<Option<SignalStream<'static>>>,
}

impl LogindSession {
    async fn inhibit(
        &self,
        what: &str,
        why: &str,
        signal: &'static str,
    ) -> Result<Box<dyn DelayGuard>> {
        let manager = self.manager().await?;
        // Subscribe first, so a signal cannot slip between the two calls.
        let pending = manager
            .receive_signal(signal)
            .await
            .with_context(|| format!("watch logind {signal}"))?;
        let reply = manager
            .call_method("Inhibit", &(what, "carreld", why, "delay"))
            .await
            .with_context(|| format!("take a logind {what} delay inhibitor"))?;
        let fd: zbus::zvariant::OwnedFd = reply.body().deserialize()?;
        Ok(Box::new(LogindInhibitor {
            _fd: fd.into(),
            pending,
        }))
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Call `Suspend`, `PowerOff` or `Reboot` without a polkit prompt.
    /// carreld runs as root, so logind needs no polkit rule for it.
    async fn ask(&self, method: &'static str) -> Result<()> {
        let manager = self.manager().await?;
        manager
            .call_method(method, &(false,))
            .await
            .with_context(|| format!("ask logind to {method}"))?;
        Ok(())
    }

    async fn connection(&self) -> Result<Connection> {
        let mut slot = self.connection.lock().await;
        if let Some(connection) = slot.as_ref() {
            if !connection.is_closed() {
                return Ok(connection.clone());
            }
        }
        let connection = Connection::system()
            .await
            .context("connect to the system bus to reach logind")?;
        *slot = Some(connection.clone());
        Ok(connection)
    }

    async fn manager(&self) -> Result<zbus::Proxy<'static>> {
        let connection = self.connection().await?;
        Ok(zbus::Proxy::new_owned(
            connection,
            LOGIND,
            LOGIND_PATH,
            "org.freedesktop.login1.Manager",
        )
        .await?)
    }
}

#[async_trait]
impl Session for LogindSession {
    async fn suspend(&self) -> Result<()> {
        self.ask("Suspend").await
    }

    async fn shut_down(&self) -> Result<()> {
        self.ask("PowerOff").await
    }

    async fn restart(&self) -> Result<()> {
        self.ask("Reboot").await
    }

    async fn inhibit_sleep(&self) -> Result<Box<dyn DelayGuard>> {
        self.inhibit("sleep", "Save writing before suspend", "PrepareForSleep")
            .await
    }

    async fn inhibit_shutdown(&self) -> Result<Box<dyn DelayGuard>> {
        self.inhibit(
            "shutdown",
            "Sync writing before power off",
            "PrepareForShutdown",
        )
        .await
    }

    async fn wait_resume(&self) -> Result<()> {
        let mut slot = self.resume.lock().await;
        if slot.is_none() {
            let manager = self.manager().await?;
            *slot = Some(manager.receive_signal("PrepareForSleep").await?);
        }
        let resumed = {
            let stream = slot.as_mut().expect("resume stream just created");
            let wait = async {
                while let Some(message) = stream.next().await {
                    if let Ok(sleeping) = message.body().deserialize::<bool>() {
                        if !sleeping {
                            return true;
                        }
                    }
                }
                false
            };
            tokio::time::timeout(Duration::from_secs(3600), wait).await
        };
        match resumed {
            Ok(true) => Ok(()),
            // The stream ended (logind restarted). Drop it so the next call
            // subscribes again instead of returning immediately forever.
            Ok(false) => {
                *slot = None;
                Ok(())
            }
            // Never resume silently for a whole hour: re-arm the watcher so a
            // missed signal cannot stop history commits before the next sleep.
            Err(_) => Ok(()),
        }
    }
}

struct LogindInhibitor {
    /// logind waits until this descriptor is closed.
    _fd: OwnedFd,
    pending: SignalStream<'static>,
}

#[async_trait]
impl DelayGuard for LogindInhibitor {
    async fn wait_pending(&mut self) -> Result<()> {
        // The inhibitor descriptor never says anything: logind announces a
        // suspend or shutdown only with its `PrepareFor…(true)` signal.
        while let Some(message) = self.pending.next().await {
            if message.body().deserialize::<bool>().unwrap_or(false) {
                return Ok(());
            }
        }
        bail!("the logind signal stream ended")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    #[derive(Clone)]
    struct FakeConnection {
        id: u32,
        closed: Arc<AtomicBool>,
    }

    #[tokio::test]
    async fn the_upower_connection_is_reused_and_reconnects_after_close_or_clear() {
        let cache: ConnectionCache<FakeConnection> = ConnectionCache::default();
        let attempts = AtomicUsize::new(0);
        let closed = Arc::new(AtomicBool::new(false));
        let connect = || async {
            let id = attempts.fetch_add(1, Ordering::SeqCst) as u32 + 1;
            Ok(FakeConnection {
                id,
                closed: Arc::clone(&closed),
            })
        };

        let first = cache
            .get_or_connect(|c| c.closed.load(Ordering::SeqCst), connect)
            .await
            .unwrap();
        let second = cache
            .get_or_connect(|c| c.closed.load(Ordering::SeqCst), connect)
            .await
            .unwrap();
        assert_eq!(first.id, 1);
        assert_eq!(second.id, 1);
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "reuse one connection");

        closed.store(true, Ordering::SeqCst);
        let third = cache
            .get_or_connect(|c| c.closed.load(Ordering::SeqCst), connect)
            .await
            .unwrap();
        assert_eq!(third.id, 2);
        assert_eq!(attempts.load(Ordering::SeqCst), 2, "reconnect after close");

        cache.clear().await;
        let fourth = cache
            .get_or_connect(|c| c.closed.load(Ordering::SeqCst), connect)
            .await
            .unwrap();
        assert_eq!(fourth.id, 3);
        assert_eq!(attempts.load(Ordering::SeqCst), 3, "reconnect after error");
    }

    #[tokio::test]
    async fn a_failed_reconnect_returns_an_error_and_does_not_poison_the_cache() {
        let cache: ConnectionCache<FakeConnection> = ConnectionCache::default();
        let failed: Result<FakeConnection> = cache
            .get_or_connect(|_| false, || async { bail!("UPower is absent") })
            .await;
        assert!(failed.is_err());

        let attempts = AtomicUsize::new(0);
        let closed = Arc::new(AtomicBool::new(false));
        let connected = cache
            .get_or_connect(
                |c| c.closed.load(Ordering::SeqCst),
                || async {
                    attempts.fetch_add(1, Ordering::SeqCst);
                    Ok(FakeConnection {
                        id: 1,
                        closed: Arc::clone(&closed),
                    })
                },
            )
            .await
            .unwrap();
        assert_eq!(connected.id, 1);
        assert_eq!(attempts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn charging_states_include_charging_full_and_pending_charge() {
        assert!(is_charging(UPOWER_STATE_CHARGING));
        assert!(is_charging(UPOWER_STATE_FULLY_CHARGED));
        assert!(is_charging(UPOWER_STATE_PENDING_CHARGE));
        assert!(!is_charging(2)); // discharging
        assert!(!is_charging(0));
    }
}
