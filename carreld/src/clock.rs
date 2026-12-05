//! Correct the device clock at the start of a sync.
//!
//! Carrel has no NTP: the radio is off except during a sync, and an old
//! laptop's clock drifts or resets (no RTC battery). A clock that is minutes
//! slow already breaks TLS when a server renews its certificate, as Nostos's
//! Cloudflare edge does every few months: "certificate not valid yet".
//!
//! Before the backends run, `carreld` asks a server it is about to contact
//! anyway (the sync server, or the update URL) for its `Date` header over a
//! `ClockProbe` TLS connection: the full web PKI chain and host name check,
//! at the time the chain is valid. The `Date` must fall inside that validity
//! window and after [`MIN_TIME`]. When it differs from the device clock by
//! [`THRESHOLD_SECS`] or more, `systemd-timedated` moves the system clock and
//! the RTC by the difference.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use zbus::Connection;

use crate::config::SyncConfig;
use crate::http::HttpClient;
use crate::tls::{TimeWindow, TlsMode};

/// No server date before this is believed (2026-12-01, before this code was
/// written): a replayed old certificate cannot move the clock further back.
pub const MIN_TIME: i64 = 1_796_083_200;
/// Smaller differences are left alone: `Date` has one-second resolution and
/// the request takes time.
pub const THRESHOLD_SECS: i64 = 30;
/// The longest one server may take to send its `Date`.
const PROBE_TIMEOUT: Duration = Duration::from_secs(8);

/// The correction to apply, in seconds, or `None` to leave the clock alone.
pub fn correction(local: i64, server: i64, window: TimeWindow) -> Option<i64> {
    if server < MIN_TIME {
        return None;
    }
    if window
        .not_before
        .is_some_and(|not_before| server < not_before)
    {
        return None;
    }
    if window.not_after.is_some_and(|not_after| server > not_after) {
        return None;
    }
    let delta = server - local;
    (delta.abs() >= THRESHOLD_SECS).then_some(delta)
}

/// Servers whose `Date` may set the clock: the sync server when it uses the
/// public web PKI (a pinned self-hosted certificate proves no time), then the
/// update URL. No other host is contacted.
pub fn sources(state_dir: &Path, update_url: Option<&str>) -> Vec<String> {
    let mut sources = Vec::new();
    if let Ok(config) = SyncConfig::load(state_dir) {
        if matches!(config.tls_mode(), TlsMode::SystemRoots) {
            sources.push(config.server_url);
        }
    }
    sources.extend(update_url.map(str::to_owned));
    sources
}

/// Read the time from the first source that answers and correct the clock.
/// Returns the applied correction in seconds. Every failure is logged and
/// ignored: the sync itself reports a TLS error if the clock is still wrong.
pub async fn correct_from(sources: &[String]) -> Option<i64> {
    for source in sources {
        match probe(source).await {
            Ok((server, window)) => {
                let local = chrono::Utc::now().timestamp();
                let Some(delta) = correction(local, server, window) else {
                    tracing::debug!(source, server, local, "clock is correct");
                    return None;
                };
                return match shift_clock(delta).await {
                    Ok(()) => {
                        tracing::info!(source, delta, "corrected the system clock");
                        Some(delta)
                    }
                    Err(error) => {
                        tracing::warn!(%error, delta, "could not correct the system clock");
                        None
                    }
                };
            }
            Err(error) => tracing::debug!(%error, source, "no time from this server"),
        }
    }
    None
}

async fn probe(url: &str) -> Result<(i64, TimeWindow)> {
    let client = HttpClient::new(url, TlsMode::ClockProbe)?;
    // A server that does not answer must not hold up the sync: the sync
    // reports it with its own, longer timeout.
    let server = tokio::time::timeout(PROBE_TIMEOUT, client.server_date())
        .await
        .context("the server did not answer in time")??;
    let window = client.observed_cert_window().unwrap_or_default();
    Ok((server, window))
}

/// `org.freedesktop.timedate1.SetTime(usec, relative = true, interactive =
/// false)`: timedated moves the system clock and writes the RTC.
pub async fn shift_clock(delta_secs: i64) -> Result<()> {
    let connection = Connection::system()
        .await
        .context("connect to the system bus")?;
    connection
        .call_method(
            Some("org.freedesktop.timedate1"),
            "/org/freedesktop/timedate1",
            Some("org.freedesktop.timedate1"),
            "SetTime",
            &(delta_secs.saturating_mul(1_000_000), true, false),
        )
        .await
        .context("timedate1.SetTime")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_796_484_083;

    #[test]
    fn a_slow_clock_is_moved_forward() {
        assert_eq!(correction(NOW - 843, NOW, TimeWindow::default()), Some(843));
    }

    #[test]
    fn a_fast_clock_is_moved_back() {
        assert_eq!(
            correction(NOW + 600, NOW, TimeWindow::default()),
            Some(-600)
        );
    }

    #[test]
    fn small_differences_are_left_alone() {
        assert_eq!(correction(NOW - 29, NOW, TimeWindow::default()), None);
        assert_eq!(correction(NOW, NOW, TimeWindow::default()), None);
    }

    #[test]
    fn a_date_outside_the_certificate_window_is_refused() {
        let window = TimeWindow {
            not_before: Some(NOW + 10),
            not_after: None,
        };
        assert_eq!(correction(NOW - 900, NOW, window), None);
        let window = TimeWindow {
            not_before: None,
            not_after: Some(NOW - 10),
        };
        assert_eq!(correction(NOW + 900, NOW, window), None);
        let window = TimeWindow {
            not_before: Some(NOW - 10),
            not_after: Some(NOW + 10),
        };
        assert_eq!(correction(NOW - 900, NOW, window), Some(900));
    }

    /// `cargo test -p carreld -- --ignored live_server_date`
    #[tokio::test]
    #[ignore = "needs the network"]
    async fn live_server_date() {
        for url in [
            "https://app.nostos.page/carrel/v1",
            "https://github.com/Christian-Gennari/carrel/releases/latest/download/",
        ] {
            let (server, window) = probe(url).await.unwrap();
            let local = chrono::Utc::now().timestamp();
            assert!((server - local).abs() < 30, "{url}: {server} vs {local}");
            assert_eq!(window, TimeWindow::default(), "{url}");
        }
    }

    #[test]
    fn a_date_before_this_code_is_refused() {
        assert_eq!(correction(NOW, MIN_TIME - 1, TimeWindow::default()), None);
    }
}
