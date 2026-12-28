//! Signed online updates.
//!
//! `systemd-sysupdate` downloads a release (root, verity hash, verity
//! signature, boot entry, and the kernel and initrds for a kernel change)
//! from the URL baked into the image.  The manifest `SHA256SUMS` is verified
//! against the public keyring installed in the image
//! (`/usr/lib/systemd/import-pubring.gpg`).  The kernel files are versioned
//! by the kernel version, so they are a second sysupdate pass.
//!
//! Network access is never opened here: the daemon calls
//! [`Updater::check_and_stage`] from inside an existing sync session's radio
//! guard, and the manual `carreld update` command opens the same kind of
//! window.  `ApplyUpdate` only moves the already verified payload into place
//! and starts `carrel-update.service`, which applies it and reboots.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Where mkosi.build writes the release URL configured at build time.
pub const UPDATE_URL_FILE: &str = "/usr/lib/carrel/update-url";
/// systemd's updater (not in $PATH on Debian).
pub const SYSUPDATE: &str = "/usr/lib/systemd/systemd-sysupdate";
const STATUS_FILE: &str = "status.json";
const READY_FILE: &str = "ready";

/// Spare space kept free besides the downloaded payload for metadata, the
/// status file, and a few drafts saved while the download runs.
pub const UPDATE_SPACE_MARGIN: u64 = 64 * 1024 * 1024;
/// Conservative free-space floor when a server does not report a size.
pub const MIN_UNKNOWN_PAYLOAD_SPACE: u64 = 512 * 1024 * 1024;
/// Per-request timeout and overall deadline for the pre-flight HTTP requests.
const UPDATE_HTTP_REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const UPDATE_HTTP_DEADLINE: Duration = Duration::from_secs(30);

/// The update state as `UpdateStatus()` returns it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateState {
    /// `none`, `available`, `downloading`, `ready` or `error`.
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl Default for UpdateState {
    fn default() -> Self {
        Self::none()
    }
}

impl UpdateState {
    pub fn none() -> Self {
        Self {
            state: "none".into(),
            version: None,
            percent: None,
            message: None,
        }
    }

    pub fn available(version: impl Into<String>) -> Self {
        Self {
            state: "available".into(),
            version: Some(version.into()),
            percent: None,
            message: None,
        }
    }

    pub fn downloading(percent: u8) -> Self {
        Self {
            state: "downloading".into(),
            version: None,
            percent: Some(percent.min(100)),
            message: None,
        }
    }

    pub fn ready(version: impl Into<String>) -> Self {
        Self {
            state: "ready".into(),
            version: Some(version.into()),
            percent: None,
            message: None,
        }
    }

    pub fn error(message: impl Into<String>) -> Self {
        Self {
            state: "error".into(),
            version: None,
            percent: None,
            message: Some(message.into()),
        }
    }

    /// The one-line string the shell's update row shows.
    pub fn wire(&self) -> String {
        match self.state.as_str() {
            "available" => format!("available {}", self.version.as_deref().unwrap_or("")),
            "downloading" => format!("downloading {}", self.percent.unwrap_or(0)),
            "ready" => format!("ready {}", self.version.as_deref().unwrap_or("")),
            "error" => format!("error {}", self.message.as_deref().unwrap_or("")),
            _ => "none".to_owned(),
        }
        .trim_end()
        .to_owned()
    }
}

/// Paths and settings for the updater, kept together so tests can point it at
/// a temporary directory and a local release server.
#[derive(Debug, Clone)]
pub struct Updater {
    dir: PathBuf,
    url: Option<String>,
    sysupdate: PathBuf,
    systemctl: PathBuf,
    slot: Option<char>,
    /// The running release (`IMAGE_VERSION` in os-release). A release that is
    /// not newer is never offered.
    running: Option<String>,
    #[cfg(test)]
    manifest_sizes: Option<Vec<(String, u64)>>,
    #[cfg(test)]
    free_space: Option<u64>,
}

/// One blocking HTTP client and one deadline for every pre-flight request of
/// one update check, so a slow server cannot hold the radio window open for
/// minutes.
struct HttpFetch {
    client: reqwest::blocking::Client,
    deadline: Instant,
}

impl HttpFetch {
    fn new() -> Result<Self> {
        let client = reqwest::blocking::Client::builder()
            .timeout(UPDATE_HTTP_REQUEST_TIMEOUT)
            .user_agent(format!("carreld/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .context("build the update HTTP client")?;
        Ok(Self {
            client,
            deadline: Instant::now() + UPDATE_HTTP_DEADLINE,
        })
    }

    fn timeout(&self, what: &str) -> Result<Duration> {
        let remaining = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|remaining| !remaining.is_zero())
            .ok_or_else(|| anyhow::anyhow!("timed out checking the update ({what})"))?;
        Ok(remaining.min(UPDATE_HTTP_REQUEST_TIMEOUT))
    }

    fn fetch_manifest(&self, url: &str) -> Result<Vec<u8>> {
        let manifest_url = format!("{}/SHA256SUMS", url.trim_end_matches('/'));
        let response = self
            .client
            .get(&manifest_url)
            .timeout(self.timeout("SHA256SUMS")?)
            .send()
            .with_context(|| format!("fetch {manifest_url}"))?;
        if !response.status().is_success() {
            bail!("fetch {manifest_url}: HTTP {}", response.status().as_u16());
        }
        Ok(response.bytes().context("read SHA256SUMS")?.to_vec())
    }

    /// Ask one file's size: HEAD Content-Length first, then a one-byte Range
    /// GET with Content-Range, and `None` when a 2xx server reports neither.
    fn content_length(&self, url: &str, name: &str) -> Result<Option<u64>> {
        let target = format!("{}/{}", url.trim_end_matches('/'), name);
        let response = self
            .client
            .head(&target)
            .timeout(self.timeout(&format!("size of {name}"))?)
            .send()
            .with_context(|| format!("ask the size of {name}"))?;
        let status = response.status();
        if status == reqwest::StatusCode::METHOD_NOT_ALLOWED
            || status == reqwest::StatusCode::NOT_IMPLEMENTED
        {
            return self.range_length(&target, name);
        }
        if !status.is_success() {
            bail!("ask the size of {name}: HTTP {}", status.as_u16());
        }
        if let Some(length) = header_u64(response.headers(), reqwest::header::CONTENT_LENGTH) {
            return Ok(Some(length));
        }
        self.range_length(&target, name)
    }

    fn range_length(&self, target: &str, name: &str) -> Result<Option<u64>> {
        let response = self
            .client
            .get(target)
            .header(reqwest::header::RANGE, "bytes=0-0")
            .timeout(self.timeout(&format!("size of {name}"))?)
            .send()
            .with_context(|| format!("ask the size of {name}"))?;
        let status = response.status();
        if status == reqwest::StatusCode::METHOD_NOT_ALLOWED
            || status == reqwest::StatusCode::NOT_IMPLEMENTED
        {
            return Ok(None);
        }
        if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
            let total = response
                .headers()
                .get(reqwest::header::CONTENT_RANGE)
                .and_then(|value| value.to_str().ok())
                .and_then(content_range_total);
            if total == Some(0) {
                return Ok(Some(0));
            }
            bail!("ask the size of {name}: HTTP {}", status.as_u16());
        }
        if !status.is_success() {
            bail!("ask the size of {name}: HTTP {}", status.as_u16());
        }
        if let Some(total) = response
            .headers()
            .get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(content_range_total)
        {
            return Ok(Some(total));
        }
        if status == reqwest::StatusCode::OK {
            if let Some(total) = header_u64(response.headers(), reqwest::header::CONTENT_LENGTH) {
                return Ok(Some(total));
            }
        }
        Ok(None)
    }
}

fn header_u64(
    headers: &reqwest::header::HeaderMap,
    name: reqwest::header::HeaderName,
) -> Option<u64> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

fn content_range_total(value: &str) -> Option<u64> {
    let rest = value.strip_prefix("bytes ")?;
    let (_, total) = rest.rsplit_once('/')?;
    total.trim().parse::<u64>().ok()
}

/// Sum of the files whose sizes were reported, plus whether any required file
/// had an unknown size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PayloadSizes {
    known: u64,
    any_unknown: bool,
}

/// Space needed before starting the download: known bytes plus the margin.
/// When some file's size is unknown, never fall below the conservative floor,
/// but do not discard sizes that were reported.
fn needed_space(payload: PayloadSizes) -> u64 {
    let with_margin = payload.known.saturating_add(UPDATE_SPACE_MARGIN);
    if payload.any_unknown {
        with_margin.max(MIN_UNKNOWN_PAYLOAD_SPACE)
    } else {
        with_margin
    }
}

impl Updater {
    /// Build the updater for a daemon state directory (usually
    /// `/data/.carrel`).  Environment variables make it testable.
    pub fn new(state_dir: &Path) -> Self {
        let dir = std::env::var_os("CARREL_UPDATE_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| state_dir.join("update"));
        let url = std::env::var("CARREL_UPDATE_URL")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(read_update_url);
        let sysupdate = std::env::var_os("CARREL_SYSUPDATE_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(SYSUPDATE));
        let systemctl = std::env::var_os("CARREL_SYSTEMCTL_BIN")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("/usr/bin/systemctl"));
        let slot = std::env::var("CARREL_SLOT")
            .ok()
            .and_then(|value| value.chars().next())
            .or_else(current_slot);
        let running = std::env::var("CARREL_RUNNING_VERSION")
            .ok()
            .filter(|value| !value.trim().is_empty())
            .or_else(running_version);
        Self {
            dir,
            url,
            sysupdate,
            systemctl,
            slot,
            running,
            #[cfg(test)]
            manifest_sizes: None,
            #[cfg(test)]
            free_space: None,
        }
    }

    /// Override the build-time release URL (manual checks and tests).
    pub fn with_url(mut self, url: Option<String>) -> Self {
        if let Some(url) = url.filter(|value| !value.trim().is_empty()) {
            self.url = Some(url);
        }
        self
    }

    /// The release URL, when the image has one.
    pub fn url(&self) -> Option<&str> {
        self.url.as_deref()
    }

    pub fn status(&self) -> UpdateState {
        let state: UpdateState = fs::read_to_string(self.dir.join(STATUS_FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        // A release staged before this one was installed (or before a newer
        // release replaced the one that was staged) is not an update.
        match &state.version {
            Some(version) if !self.is_newer(version) => UpdateState::none(),
            _ => state,
        }
    }

    /// True when `version` is newer than the running release, or when the
    /// running release is not known.
    fn is_newer(&self, version: &str) -> bool {
        self.running
            .as_deref()
            .is_none_or(|running| compare_versions(version, running).is_gt())
    }

    fn write_status(&self, state: &UpdateState) -> Result<()> {
        fs::create_dir_all(&self.dir)
            .with_context(|| format!("create update directory {}", self.dir.display()))?;
        let path = self.dir.join(STATUS_FILE);
        let text = serde_json::to_vec(state)?;
        crate::disk::write_atomic(&path, &text)
            .with_context(|| format!("write update status {}", path.display()))
    }

    fn fetch_manifest(&self, http: &HttpFetch, url: &str) -> Result<Vec<u8>> {
        #[cfg(test)]
        if let Some(sizes) = &self.manifest_sizes {
            let body: String = sizes
                .iter()
                .map(|(name, _)| format!("{:064x}  {}\n", 0, name))
                .collect();
            return Ok(body.into_bytes());
        }
        http.fetch_manifest(url)
    }

    fn content_length(&self, http: &HttpFetch, url: &str, name: &str) -> Result<Option<u64>> {
        #[cfg(test)]
        if let Some(sizes) = &self.manifest_sizes {
            if let Some((_, size)) = sizes.iter().find(|(file, _)| file == name) {
                return Ok(Some(*size));
            }
        }
        http.content_length(url, name)
    }

    fn available_space(&self, path: &Path) -> Result<u64> {
        #[cfg(test)]
        if let Some(bytes) = self.free_space {
            return Ok(bytes);
        }
        crate::disk::free_bytes(path)
            .with_context(|| format!("check free space on {}", path.display()))
    }

    /// Total bytes the release files will take in the staging directory. Files
    /// with a known size are summed even when another file's size is unknown.
    fn update_payload_bytes(
        &self,
        http: &HttpFetch,
        url: &str,
        version: &str,
        other_slot: char,
    ) -> Result<PayloadSizes> {
        let manifest = self.fetch_manifest(http, url)?;
        let names = manifest_names(&manifest)?;
        let required = required_payload_files(&names, version, other_slot)?;
        let mut sizes = PayloadSizes::default();
        for name in &required {
            match self.content_length(http, url, name)? {
                Some(size) => sizes.known = sizes.known.saturating_add(size),
                None => sizes.any_unknown = true,
            }
        }
        Ok(sizes)
    }

    /// Check the release URL and download the newest release into the staging
    /// directory.  This performs network I/O and must only be called while the
    /// radio is on for a sync (or the manual `carreld update` command).
    pub fn check_and_stage(&self) -> Result<UpdateState> {
        let Some(url) = self.url.clone() else {
            return Ok(self.status());
        };
        let slot = self.slot.context("cannot determine the running slot")?;
        let other = if slot == 'a' { 'b' } else { 'a' };
        let staged = self.dir.join("staged");
        fs::create_dir_all(&staged)
            .with_context(|| format!("create staging directory {}", staged.display()))?;
        let definitions = self.write_definitions(&url, &staged, other)?;

        let check = Command::new(&self.sysupdate)
            .arg(format!("--definitions={}", definitions.display()))
            .arg("check-new")
            .output()
            .with_context(|| format!("run {}", self.sysupdate.display()))?;
        if !check.status.success() {
            let message = stderr_tail(&check.stderr);
            if check.status.code() == Some(1) && !looks_like_update_error(&message) {
                // No newer version.  Keep a previously staged update ready.
                let current = self.status();
                if current.state == "ready" {
                    return Ok(current);
                }
                let none = UpdateState::none();
                self.write_status(&none)?;
                return Ok(none);
            }
            let state = UpdateState::error(message.clone());
            self.write_status(&state)?;
            bail!("checking for updates failed: {message}");
        }
        let version = String::from_utf8_lossy(&check.stdout)
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
            .to_owned();
        if version.is_empty() || !self.is_newer(&version) {
            // sysupdate compares with the staging directory, not with the
            // running release, so it offers the newest release even when this
            // device already runs it. Drop what was staged for an older one.
            fs::remove_dir_all(&staged).with_context(|| format!("remove {}", staged.display()))?;
            let _ = fs::remove_file(self.dir.join(READY_FILE));
            let none = UpdateState::none();
            self.write_status(&none)?;
            return Ok(none);
        }

        let available = UpdateState::available(&version);
        self.write_status(&available)?;

        // Remove files from an older staged version so the progress count and
        // the eventual payload only contain this release.
        remove_staged_files(&staged, &version)?;

        // Refuse a download that cannot fit before systemd-sysupdate starts,
        // so the last free bytes are not consumed by a partial payload.
        let payload_bytes = match (|| -> Result<PayloadSizes> {
            let http = HttpFetch::new()?;
            self.update_payload_bytes(&http, &url, &version, other)
        })() {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = fs::remove_dir_all(&staged);
                let _ = fs::remove_file(self.dir.join(READY_FILE));
                let message = format!("could not read the release sizes: {error:#}");
                let state = UpdateState::error(&message);
                let _ = self.write_status(&state);
                bail!("{message}");
            }
        };
        let needed = needed_space(payload_bytes);
        // systemd-sysupdate writes regular files directly into `staged`, so
        // the free space that matters is the staging filesystem's.
        let available_bytes = match self.available_space(&staged) {
            Ok(bytes) => bytes,
            Err(error) => {
                let _ = fs::remove_dir_all(&staged);
                let _ = fs::remove_file(self.dir.join(READY_FILE));
                let message = format!("could not check free space for the update: {error:#}");
                let state = UpdateState::error(&message);
                let _ = self.write_status(&state);
                bail!("{message}");
            }
        };
        if available_bytes < needed {
            let _ = fs::remove_dir_all(&staged);
            let _ = fs::remove_file(self.dir.join(READY_FILE));
            let message = format!(
                "not enough free space for update {version}: need {}, only {} available",
                crate::disk::format_bytes(needed),
                crate::disk::format_bytes(available_bytes),
            );
            let state = UpdateState::error(&message);
            let _ = self.write_status(&state);
            bail!("{message}");
        }

        let result = (|| -> Result<()> {
            self.run_update(&definitions, &staged, 4, "sysupdate.log")?;

            // The kernel and initrds are versioned by the kernel, not the
            // release, so they are a second sysupdate pass. A release without
            // them (up to 0.2.2) makes this a no-op.
            let kernel_definitions = self.write_kernel_definitions(&url, &staged)?;
            self.run_update(&kernel_definitions, &staged, 5, "sysupdate-kernel.log")?;

            let ready = UpdateState::ready(&version);
            crate::disk::write_atomic(
                &self.dir.join(READY_FILE),
                format!("{version}\n").as_bytes(),
            )?;
            self.write_status(&ready)?;
            Ok(())
        })();
        match result {
            Ok(()) => Ok(UpdateState::ready(&version)),
            Err(error) => {
                // A failed download (ENOSPC or any sysupdate error) must not
                // leave partial files eating the last free space.
                let _ = fs::remove_dir_all(&staged);
                let _ = fs::remove_file(self.dir.join(READY_FILE));
                let message = format!("{error:#}");
                let state = UpdateState::error(&message);
                let _ = self.write_status(&state);
                Err(error)
            }
        }
    }

    /// Run one sysupdate pass and report the staged-file percentage until it
    /// exits.  `expected` is the number of files the pass can leave in the
    /// staging directory (four release files plus the kernel archive).
    fn run_update(
        &self,
        definitions: &Path,
        staged: &Path,
        expected: u8,
        log_name: &str,
    ) -> Result<()> {
        let log_path = self.dir.join(log_name);
        let log = fs::File::create(&log_path)?;
        let mut child = Command::new(&self.sysupdate)
            .arg(format!("--definitions={}", definitions.display()))
            .arg("update")
            .stdout(Stdio::from(log.try_clone()?))
            .stderr(Stdio::from(log))
            .spawn()
            .with_context(|| format!("run {}", self.sysupdate.display()))?;

        let mut percent = 0;
        loop {
            if let Some(status) = child.try_wait()? {
                if !status.success() {
                    let message = read_tail(&log_path, 400);
                    bail!("downloading update failed: {message}");
                }
                break;
            }
            let now = staged_percent(staged, expected);
            if now != percent {
                percent = now;
                self.write_status(&UpdateState::downloading(percent))?;
            }
            sleep(Duration::from_millis(500));
        }
        Ok(())
    }

    fn write_definitions(&self, url: &str, staged: &Path, slot: char) -> Result<PathBuf> {
        let definitions = self.dir.join("online.d");
        fs::create_dir_all(&definitions)?;
        let url = url.trim_end_matches('/');
        for (name, pattern) in [
            ("10-root", "carrel-root-@v.raw".to_owned()),
            ("20-verity", "carrel-verity-@v.raw".to_owned()),
            ("30-sig", "carrel-verity-sig-@v.sig".to_owned()),
            ("40-entry", format!("carrel-{slot}-@v.conf")),
        ] {
            let text = format!(
                "[Transfer]\n\
                 InstancesMax=1\n\n\
                 [Source]\n\
                 Type=url-file\n\
                 Path={url}\n\
                 MatchPattern={pattern}\n\n\
                 [Target]\n\
                 Type=regular-file\n\
                 Path={}\n\
                 MatchPattern={pattern}\n",
                staged.display(),
            );
            fs::write(definitions.join(format!("{name}.transfer")), text)?;
        }
        Ok(definitions)
    }

    /// The kernel and initrds are versioned by the kernel version, not the
    /// release version, so they need their own sysupdate pass (all transfers
    /// in one directory must offer the same @v).  They travel as one tar
    /// archive so the ESP gets a single /carrel/<kernel-version>/ directory.
    fn write_kernel_definitions(&self, url: &str, staged: &Path) -> Result<PathBuf> {
        let definitions = self.dir.join("online-kernel.d");
        fs::create_dir_all(&definitions)?;
        let url = url.trim_end_matches('/');
        let pattern = "carrel-kernel-@v.tar";
        let text = format!(
            "[Transfer]\n\
             InstancesMax=1\n\n\
             [Source]\n\
             Type=url-file\n\
             Path={url}\n\
             MatchPattern={pattern}\n\n\
             [Target]\n\
             Type=regular-file\n\
             Path={}\n\
             MatchPattern={pattern}\n",
            staged.display(),
        );
        fs::write(definitions.join("10-kernel.transfer"), text)?;
        Ok(definitions)
    }

    /// Move a fully verified staged release to the payload directory and let
    /// the existing `carrel-update.service` apply it and reboot.
    pub fn apply(&self) -> Result<()> {
        let state = self.status();
        if state.state != "ready" || !self.dir.join(READY_FILE).is_file() {
            bail!("no update is ready; start a sync to check for updates");
        }
        let staged = self.dir.join("staged");
        let payload = self.dir.join("payload");
        if !staged.is_dir() {
            bail!("the staged update is missing; start a sync to download it again");
        }
        if payload.exists() {
            fs::remove_dir_all(&payload)
                .with_context(|| format!("remove old payload {}", payload.display()))?;
        }
        fs::rename(&staged, &payload)
            .with_context(|| format!("stage the update at {}", payload.display()))?;
        let status = Command::new(&self.systemctl)
            .args(["start", "--no-block", "carrel-update.service"])
            .status()
            .with_context(|| {
                format!(
                    "start carrel-update.service with {}",
                    self.systemctl.display()
                )
            })?;
        if !status.success() {
            bail!("carrel-update.service could not be started");
        }
        Ok(())
    }
}

fn read_update_url() -> Option<String> {
    fs::read_to_string(UPDATE_URL_FILE)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

/// `IMAGE_VERSION` from os-release (mkosi writes it from `ImageVersion=`,
/// and `make release` from the release version).
fn running_version() -> Option<String> {
    let text = fs::read_to_string("/usr/lib/os-release").ok()?;
    text.lines().find_map(|line| {
        let value = line.strip_prefix("IMAGE_VERSION=")?;
        let value = value.trim().trim_matches('"').trim_matches('\'');
        (!value.is_empty()).then(|| value.to_owned())
    })
}

/// Compare release versions the way systemd-sysupdate orders them for
/// Carrel's `0.2.7`-style versions: numeric parts as numbers, other parts as
/// text, a missing part sorts first.
pub fn compare_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let split = |value: &str| -> Vec<String> {
        value
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect()
    };
    let (left, right) = (split(left), split(right));
    for index in 0..left.len().max(right.len()) {
        let order = match (left.get(index), right.get(index)) {
            (Some(a), Some(b)) => match (a.parse::<u64>(), b.parse::<u64>()) {
                (Ok(a), Ok(b)) => a.cmp(&b),
                _ => a.cmp(b),
            },
            (Some(_), None) => std::cmp::Ordering::Greater,
            (None, Some(_)) => std::cmp::Ordering::Less,
            (None, None) => std::cmp::Ordering::Equal,
        };
        if order.is_ne() {
            return order;
        }
    }
    std::cmp::Ordering::Equal
}

fn current_slot() -> Option<char> {
    let cmdline = fs::read_to_string("/proc/cmdline").ok()?;
    cmdline
        .split_whitespace()
        .find_map(|word| word.strip_prefix("carrel.slot="))
        .and_then(|value| value.chars().next())
}

/// Names in a `SHA256SUMS` manifest, ignoring the hashes.
fn manifest_names(manifest: &[u8]) -> Result<Vec<String>> {
    let text = std::str::from_utf8(manifest).context("SHA256SUMS is not UTF-8")?;
    let mut names = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Some(name) = line.split_whitespace().nth(1) else {
            bail!("malformed SHA256SUMS line: {line}");
        };
        names.push(name.trim_start_matches('*').to_owned());
    }
    if names.is_empty() {
        bail!("SHA256SUMS has no files");
    }
    Ok(names)
}

/// The files systemd-sysupdate will download for `version` into the other
/// slot, from the manifest names. The kernel archive (when the release has
/// one) carries the kernel version, not the release version.
fn required_payload_files(
    names: &[String],
    version: &str,
    other_slot: char,
) -> Result<Vec<String>> {
    let present: BTreeMap<&str, ()> = names.iter().map(|name| (name.as_str(), ())).collect();
    let mut required = Vec::new();
    for name in [
        format!("carrel-root-{version}.raw"),
        format!("carrel-verity-{version}.raw"),
        format!("carrel-verity-sig-{version}.sig"),
        format!("carrel-{other_slot}-{version}.conf"),
    ] {
        if !present.contains_key(name.as_str()) {
            bail!("SHA256SUMS is missing {name}");
        }
        required.push(name);
    }
    for name in names
        .iter()
        .filter(|name| name.starts_with("carrel-kernel-") && name.ends_with(".tar"))
    {
        required.push(name.clone());
    }
    Ok(required)
}

fn remove_staged_files(staged: &Path, version: &str) -> Result<()> {
    for entry in fs::read_dir(staged)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with(".#") || name == "sysupdate.log" {
            continue;
        }
        if !name.contains(version) {
            if entry.path().is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
    }
    Ok(())
}

fn staged_percent(staged: &Path, expected: u8) -> u8 {
    let mut files = 0u8;
    if let Ok(entries) = fs::read_dir(staged) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.starts_with(".#") {
                files = files.saturating_add(1);
            }
        }
    }
    if expected == 0 {
        return 0;
    }
    files.min(expected) * 100 / expected
}

fn looks_like_update_error(text: &str) -> bool {
    let lower = text.to_lowercase();
    [
        "failed",
        "error",
        "bad signature",
        "cannot verify",
        "not found",
        "404",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

fn stderr_tail(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let lines: Vec<&str> = text
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    lines[lines.len().saturating_sub(3)..].join(" ")
}

fn read_tail(path: &Path, max: usize) -> String {
    let text = fs::read_to_string(path).unwrap_or_default();
    let text = text.trim();
    if text.len() <= max {
        return text.to_owned();
    }
    text[text.len() - max..].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tempfile::TempDir;

    struct TestResponse {
        status: u16,
        headers: Vec<(String, String)>,
        body: Vec<u8>,
        omit_length: bool,
    }

    impl TestResponse {
        fn new(status: u16) -> Self {
            Self {
                status,
                headers: Vec::new(),
                body: Vec::new(),
                omit_length: false,
            }
        }

        fn header(mut self, name: &str, value: impl Into<String>) -> Self {
            self.headers.push((name.to_owned(), value.into()));
            self
        }

        fn body(mut self, body: impl Into<Vec<u8>>) -> Self {
            self.body = body.into();
            self
        }

        fn without_length(mut self) -> Self {
            self.omit_length = true;
            self
        }
    }

    struct TestServer {
        addr: SocketAddr,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl TestServer {
        fn start<F>(handler: F) -> Self
        where
            F: Fn(&str, &str, &BTreeMap<String, String>) -> TestResponse + Send + 'static,
        {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let addr = listener.local_addr().unwrap();
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
            let handle = std::thread::spawn(move || {
                while !stop_thread.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let _ = handle_test_connection(stream, &handler);
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                addr,
                stop,
                handle: Some(handle),
            }
        }

        fn url(&self) -> String {
            format!("http://{}/", self.addr)
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect(self.addr);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn handle_test_connection<F>(mut stream: TcpStream, handler: &F) -> std::io::Result<()>
    where
        F: Fn(&str, &str, &BTreeMap<String, String>) -> TestResponse,
    {
        stream.set_read_timeout(Some(Duration::from_secs(2))).ok();
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = stream.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            buffer.extend_from_slice(&chunk[..read]);
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let text = String::from_utf8_lossy(&buffer);
        let mut lines = text.split("\r\n");
        let mut request = lines.next().unwrap_or("").split_whitespace();
        let method = request.next().unwrap_or("");
        let path = request.next().unwrap_or("");
        let mut headers = BTreeMap::new();
        for line in lines {
            if line.is_empty() {
                break;
            }
            if let Some((name, value)) = line.split_once(':') {
                headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
            }
        }
        let response = handler(method, path, &headers);
        let reason = match response.status {
            200 => "OK",
            206 => "Partial Content",
            302 => "Found",
            400 => "Bad Request",
            404 => "Not Found",
            405 => "Method Not Allowed",
            501 => "Not Implemented",
            _ => "Status",
        };
        let mut out = format!(
            "HTTP/1.1 {} {}\r\nConnection: close\r\n",
            response.status, reason
        );
        let mut has_length = false;
        for (name, value) in &response.headers {
            if name.eq_ignore_ascii_case("content-length") {
                has_length = true;
            }
            out.push_str(&format!("{name}: {value}\r\n"));
        }
        if !response.omit_length && !has_length {
            out.push_str(&format!("Content-Length: {}\r\n", response.body.len()));
        }
        out.push_str("\r\n");
        stream.write_all(out.as_bytes())?;
        if method != "HEAD" {
            stream.write_all(&response.body)?;
        }
        stream.flush()
    }

    const TEST_MANIFEST: &str = "aaaa  carrel-root-0.3.0.raw\n\
bbbb  carrel-verity-0.3.0.raw\n\
cccc  carrel-verity-sig-0.3.0.sig\n\
dddd  carrel-a-0.3.0.conf\n\
eeee  carrel-b-0.3.0.conf\n\
ffff  carrel-kernel-6.12.116+deb13-amd64.tar\n";

    #[test]
    fn wire_format_matches_the_shell_contract() {
        assert_eq!(UpdateState::none().wire(), "none");
        assert_eq!(UpdateState::available("0.2.0").wire(), "available 0.2.0");
        assert_eq!(UpdateState::downloading(42).wire(), "downloading 42");
        assert_eq!(UpdateState::ready("0.2.0").wire(), "ready 0.2.0");
        assert_eq!(
            UpdateState::error("bad signature").wire(),
            "error bad signature"
        );
    }

    #[test]
    fn status_survives_a_restart() {
        let temp = TempDir::new().unwrap();
        let updater = Updater {
            dir: temp.path().join("update"),
            url: None,
            sysupdate: PathBuf::from("/bin/false"),
            systemctl: PathBuf::from("/bin/false"),
            slot: Some('a'),
            running: None,
            manifest_sizes: None,
            free_space: None,
        };
        updater.write_status(&UpdateState::ready("0.2.0")).unwrap();
        assert_eq!(updater.status(), UpdateState::ready("0.2.0"));
    }

    fn updater_running(temp: &TempDir, running: &str) -> Updater {
        Updater {
            dir: temp.path().join("update"),
            url: None,
            sysupdate: PathBuf::from("/bin/false"),
            systemctl: PathBuf::from("/bin/false"),
            slot: Some('a'),
            running: Some(running.into()),
            manifest_sizes: None,
            free_space: None,
        }
    }

    #[test]
    fn versions_compare_by_number() {
        use std::cmp::Ordering::*;
        assert_eq!(compare_versions("0.2.7", "0.2.6"), Greater);
        assert_eq!(compare_versions("0.2.6", "0.2.7"), Less);
        assert_eq!(compare_versions("0.2.7", "0.2.7"), Equal);
        assert_eq!(compare_versions("0.2.10", "0.2.9"), Greater);
        assert_eq!(compare_versions("0.3.0", "0.2.99"), Greater);
        assert_eq!(compare_versions("0.2.7.1", "0.2.7"), Greater);
    }

    #[test]
    fn a_staged_release_that_is_not_newer_is_not_offered() {
        let temp = TempDir::new().unwrap();
        let updater = updater_running(&temp, "0.2.7");
        for version in ["0.2.6", "0.2.7"] {
            updater.write_status(&UpdateState::ready(version)).unwrap();
            assert_eq!(updater.status(), UpdateState::none(), "{version}");
            updater
                .write_status(&UpdateState::available(version))
                .unwrap();
            assert_eq!(updater.status(), UpdateState::none(), "{version}");
        }
        updater.write_status(&UpdateState::ready("0.2.8")).unwrap();
        assert_eq!(updater.status(), UpdateState::ready("0.2.8"));
        updater.write_status(&UpdateState::downloading(40)).unwrap();
        assert_eq!(updater.status(), UpdateState::downloading(40));
    }

    #[test]
    fn apply_refuses_a_release_that_is_not_newer() {
        let temp = TempDir::new().unwrap();
        let updater = updater_running(&temp, "0.2.7");
        let dir = temp.path().join("update");
        fs::create_dir_all(dir.join("staged")).unwrap();
        fs::write(dir.join(READY_FILE), "0.2.6\n").unwrap();
        updater.write_status(&UpdateState::ready("0.2.6")).unwrap();
        let error = updater.apply().unwrap_err().to_string();
        assert!(error.contains("no update is ready"), "{error}");
        assert!(!dir.join("payload").exists());
    }

    #[test]
    fn the_running_release_is_not_staged_again() {
        let temp = TempDir::new().unwrap();
        let check = temp.path().join("sysupdate");
        fs::write(&check, "#!/bin/sh\necho 0.2.7\nexit 0\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&check, fs::Permissions::from_mode(0o755)).unwrap();
        let mut updater = updater_running(&temp, "0.2.7");
        updater.url = Some("https://example.invalid/".into());
        updater.sysupdate = check;
        let dir = temp.path().join("update");
        let staged = dir.join("staged");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("carrel-root-0.2.6.raw"), b"old").unwrap();
        fs::write(dir.join(READY_FILE), "0.2.6\n").unwrap();
        updater.write_status(&UpdateState::ready("0.2.6")).unwrap();

        assert_eq!(updater.check_and_stage().unwrap(), UpdateState::none());
        assert!(!staged.exists());
        assert!(!dir.join(READY_FILE).exists());
        assert_eq!(updater.status(), UpdateState::none());
    }

    #[test]
    fn apply_refuses_when_nothing_is_ready() {
        let temp = TempDir::new().unwrap();
        let updater = Updater {
            dir: temp.path().join("update"),
            url: None,
            sysupdate: PathBuf::from("/bin/false"),
            systemctl: PathBuf::from("/bin/false"),
            slot: Some('a'),
            running: None,
            manifest_sizes: None,
            free_space: None,
        };
        let error = updater.apply().unwrap_err().to_string();
        assert!(error.contains("no update is ready"), "{error}");
    }

    #[test]
    fn apply_moves_the_staged_payload_and_starts_the_service() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("update");
        let staged = dir.join("staged");
        fs::create_dir_all(&staged).unwrap();
        fs::write(staged.join("carrel-root-b-0.2.0.raw"), b"root").unwrap();
        fs::write(dir.join(READY_FILE), "0.2.0\n").unwrap();
        let marker = temp.path().join("systemctl-called");
        let script = temp.path().join("systemctl");
        fs::write(
            &script,
            format!("#!/bin/sh\ntouch '{}'\nexit 0\n", marker.display()),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = fs::metadata(&script).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&script, permissions).unwrap();
        let updater = Updater {
            dir: dir.clone(),
            url: None,
            sysupdate: PathBuf::from("/bin/false"),
            systemctl: script,
            slot: Some('a'),
            running: None,
            manifest_sizes: None,
            free_space: None,
        };
        updater.write_status(&UpdateState::ready("0.2.0")).unwrap();
        updater.apply().unwrap();
        assert!(dir.join("payload/carrel-root-b-0.2.0.raw").is_file());
        assert!(!staged.exists());
        assert!(marker.is_file());
    }

    #[test]
    fn needed_space_keeps_known_sizes_above_the_unknown_floor() {
        assert_eq!(
            needed_space(PayloadSizes {
                known: 100 * 1024 * 1024,
                any_unknown: false,
            }),
            164 * 1024 * 1024
        );
        assert_eq!(
            needed_space(PayloadSizes {
                known: 0,
                any_unknown: true,
            }),
            MIN_UNKNOWN_PAYLOAD_SPACE
        );
        assert_eq!(MIN_UNKNOWN_PAYLOAD_SPACE, 512 * 1024 * 1024);
        let known = 700 * 1024 * 1024;
        assert_eq!(
            needed_space(PayloadSizes {
                known,
                any_unknown: true,
            }),
            known + UPDATE_SPACE_MARGIN,
            "a known 700 MB file is not reduced to the 512 MB floor"
        );
        assert!(
            needed_space(PayloadSizes {
                known,
                any_unknown: true
            }) > MIN_UNKNOWN_PAYLOAD_SPACE
        );
    }

    #[test]
    fn local_http_head_content_length_is_read() {
        let server = TestServer::start(|method, path, _| {
            if method == "HEAD" && path == "/carrel-root-0.3.0.raw" {
                TestResponse::new(200).header("Content-Length", "12345")
            } else {
                TestResponse::new(404)
            }
        });
        let http = HttpFetch::new().unwrap();
        assert_eq!(
            http.content_length(&server.url(), "carrel-root-0.3.0.raw")
                .unwrap(),
            Some(12345)
        );
    }

    #[test]
    fn local_http_302_redirect_is_followed_for_the_manifest() {
        let server = TestServer::start(|method, path, _| match (method, path) {
            ("GET", "/SHA256SUMS") => {
                TestResponse::new(302).header("Location", "/signed/SHA256SUMS")
            }
            ("GET", "/signed/SHA256SUMS") => TestResponse::new(200).body(TEST_MANIFEST),
            _ => TestResponse::new(404),
        });
        let http = HttpFetch::new().unwrap();
        let manifest = http.fetch_manifest(&server.url()).unwrap();
        assert_eq!(
            manifest_names(&manifest).unwrap()[0],
            "carrel-root-0.3.0.raw"
        );
    }

    #[test]
    fn local_http_405_head_falls_back_to_range_bytes_0_0() {
        let saw_range = Arc::new(AtomicBool::new(false));
        let saw_range_thread = Arc::clone(&saw_range);
        let server = TestServer::start(move |method, _path, headers| match method {
            "HEAD" => TestResponse::new(405),
            "GET" => {
                let range = headers.get("range").map(String::as_str);
                if range == Some("bytes=0-0") {
                    saw_range_thread.store(true, Ordering::SeqCst);
                    TestResponse::new(206)
                        .header("Content-Range", "bytes 0-0/98765")
                        .header("Content-Length", "1")
                        .body("x")
                } else {
                    TestResponse::new(400)
                }
            }
            _ => TestResponse::new(400),
        });
        let http = HttpFetch::new().unwrap();
        assert_eq!(
            http.content_length(&server.url(), "asset.raw").unwrap(),
            Some(98765)
        );
        assert!(saw_range.load(Ordering::SeqCst), "the GET carried Range");
    }

    #[test]
    fn local_http_missing_content_length_falls_back_to_range() {
        let saw_range = Arc::new(AtomicBool::new(false));
        let saw_range_thread = Arc::clone(&saw_range);
        let server = TestServer::start(move |method, _path, headers| match method {
            "HEAD" => TestResponse::new(200).without_length(),
            "GET" => {
                if headers.get("range").map(String::as_str) == Some("bytes=0-0") {
                    saw_range_thread.store(true, Ordering::SeqCst);
                    TestResponse::new(206)
                        .header("Content-Range", "bytes 0-0/424242")
                        .header("Content-Length", "1")
                        .body("x")
                } else {
                    TestResponse::new(400)
                }
            }
            _ => TestResponse::new(400),
        });
        let http = HttpFetch::new().unwrap();
        assert_eq!(
            http.content_length(&server.url(), "asset.raw").unwrap(),
            Some(424242)
        );
        assert!(saw_range.load(Ordering::SeqCst));
    }

    #[test]
    fn local_http_missing_both_size_headers_reports_unknown() {
        let server = TestServer::start(|method, _path, _| match method {
            "HEAD" => TestResponse::new(200).without_length(),
            "GET" => TestResponse::new(200).without_length(),
            _ => TestResponse::new(400),
        });
        let http = HttpFetch::new().unwrap();
        assert_eq!(
            http.content_length(&server.url(), "asset.raw").unwrap(),
            None
        );
        assert_eq!(
            needed_space(PayloadSizes {
                known: 0,
                any_unknown: true,
            }),
            MIN_UNKNOWN_PAYLOAD_SPACE
        );
    }

    #[test]
    fn an_update_with_unknown_sizes_uses_the_512_mb_floor() {
        let manifest = TEST_MANIFEST.to_owned();
        let server = TestServer::start(move |method, path, _| match (method, path) {
            ("GET", "/SHA256SUMS") => TestResponse::new(200).body(manifest.clone()),
            ("HEAD", path) if path.starts_with("/carrel-") => {
                TestResponse::new(200).without_length()
            }
            ("GET", path) if path.starts_with("/carrel-") => {
                TestResponse::new(200).without_length()
            }
            _ => TestResponse::new(404),
        });
        let temp = TempDir::new().unwrap();
        let script = temp.path().join("sysupdate");
        shell_script(
            &script,
            "for arg in \"$@\"; do last=$arg; done\n\
             if [ \"$last\" = check-new ]; then echo 0.3.0; fi\n\
             exit 0\n",
        );
        let mut updater = Updater {
            dir: temp.path().join("update"),
            url: Some(server.url()),
            sysupdate: script,
            systemctl: PathBuf::from("/bin/false"),
            slot: Some('a'),
            running: Some("0.2.10".into()),
            manifest_sizes: None,
            free_space: Some(450 * 1024 * 1024),
        };
        let error = updater.check_and_stage().unwrap_err().to_string();
        assert!(
            error.contains("not enough free space for update 0.3.0"),
            "{error}"
        );
        assert!(error.contains("512 MB"), "{error}");
        assert!(error.contains("450 MB"), "{error}");
        assert!(!updater.dir.join("staged").exists());

        // With ample free space the unknown payload size is allowed through.
        updater.free_space = Some(1024 * 1024 * 1024);
        let state = updater.check_and_stage().unwrap();
        assert_eq!(state.state, "ready");
    }

    #[test]
    fn local_http_known_root_size_is_kept_when_another_file_is_unknown() {
        let manifest = TEST_MANIFEST.to_owned();
        let server = TestServer::start(move |method, path, _| match (method, path) {
            ("GET", "/SHA256SUMS") => TestResponse::new(200).body(manifest.clone()),
            ("HEAD", "/carrel-root-0.3.0.raw") => {
                TestResponse::new(200).header("Content-Length", (700 * 1024 * 1024).to_string())
            }
            ("HEAD", "/carrel-verity-0.3.0.raw") => TestResponse::new(200).without_length(),
            ("HEAD", _) => TestResponse::new(200).header("Content-Length", "10"),
            ("GET", "/carrel-verity-0.3.0.raw") => TestResponse::new(200).without_length(),
            _ => TestResponse::new(404),
        });
        let temp = TempDir::new().unwrap();
        let updater = Updater {
            dir: temp.path().join("update"),
            url: Some(server.url()),
            sysupdate: PathBuf::from("/bin/false"),
            systemctl: PathBuf::from("/bin/false"),
            slot: Some('a'),
            running: Some("0.2.10".into()),
            manifest_sizes: None,
            free_space: None,
        };
        let http = HttpFetch::new().unwrap();
        let payload = updater
            .update_payload_bytes(&http, &server.url(), "0.3.0", 'b')
            .unwrap();
        assert!(payload.any_unknown);
        assert!(payload.known >= 700 * 1024 * 1024);
        let needed = needed_space(payload);
        assert!(
            needed >= 700 * 1024 * 1024 + UPDATE_SPACE_MARGIN,
            "known 700 MB root must not drop to the 512 MB floor: {needed}"
        );
    }

    #[test]
    fn local_http_preflight_uses_one_client_for_manifest_and_sizes() {
        let manifest = TEST_MANIFEST.to_owned();
        let server = TestServer::start(move |method, path, _| match (method, path) {
            ("GET", "/SHA256SUMS") => TestResponse::new(200).body(manifest.clone()),
            ("HEAD", "/carrel-root-0.3.0.raw") => {
                TestResponse::new(200).header("Content-Length", "1000")
            }
            ("HEAD", "/carrel-verity-0.3.0.raw") => {
                TestResponse::new(200).header("Content-Length", "2000")
            }
            ("HEAD", "/carrel-verity-sig-0.3.0.sig") => {
                TestResponse::new(200).header("Content-Length", "30")
            }
            ("HEAD", "/carrel-b-0.3.0.conf") => {
                TestResponse::new(200).header("Content-Length", "40")
            }
            ("HEAD", "/carrel-kernel-6.12.116+deb13-amd64.tar") => {
                TestResponse::new(200).header("Content-Length", "3000")
            }
            _ => TestResponse::new(404),
        });
        let temp = TempDir::new().unwrap();
        let updater = Updater {
            dir: temp.path().join("update"),
            url: Some(server.url()),
            sysupdate: PathBuf::from("/bin/false"),
            systemctl: PathBuf::from("/bin/false"),
            slot: Some('a'),
            running: Some("0.2.10".into()),
            manifest_sizes: None,
            free_space: None,
        };
        let http = HttpFetch::new().unwrap();
        let payload = updater
            .update_payload_bytes(&http, &server.url(), "0.3.0", 'b')
            .unwrap();
        assert_eq!(
            payload,
            PayloadSizes {
                known: 6070,
                any_unknown: false,
            }
        );
    }

    #[test]
    fn manifest_names_and_required_files_cover_this_release_and_slot() {
        let manifest = b"aaaa  carrel-root-0.3.0.raw\nbbbb  carrel-verity-0.3.0.raw\ncccc  carrel-verity-sig-0.3.0.sig\ndddd  carrel-a-0.3.0.conf\neeee  carrel-b-0.3.0.conf\nffff  carrel-kernel-6.12.116+deb13-amd64.tar\n";
        let names = manifest_names(manifest).unwrap();
        let required = required_payload_files(&names, "0.3.0", 'b').unwrap();
        assert_eq!(
            required,
            vec![
                "carrel-root-0.3.0.raw",
                "carrel-verity-0.3.0.raw",
                "carrel-verity-sig-0.3.0.sig",
                "carrel-b-0.3.0.conf",
                "carrel-kernel-6.12.116+deb13-amd64.tar",
            ]
        );
        assert!(required_payload_files(&names, "0.3.1", 'b').is_err());
        // Releases before the kernel archive are still accepted.
        let old = manifest_names(
            b"aaaa  carrel-root-0.2.1.raw\n\
              bbbb  carrel-verity-0.2.1.raw\n\
              cccc  carrel-verity-sig-0.2.1.sig\n\
              dddd  carrel-b-0.2.1.conf\n",
        )
        .unwrap();
        assert_eq!(required_payload_files(&old, "0.2.1", 'b').unwrap().len(), 4);
    }

    fn shell_script(path: &Path, body: &str) {
        use std::os::unix::fs::PermissionsExt;
        fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
        let mut permissions = fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).unwrap();
    }

    fn staging_updater(temp: &TempDir, script: &Path) -> Updater {
        Updater {
            dir: temp.path().join("update"),
            url: Some("https://example.invalid/".into()),
            sysupdate: script.to_path_buf(),
            systemctl: PathBuf::from("/bin/false"),
            slot: Some('a'),
            running: Some("0.2.10".into()),
            manifest_sizes: Some(vec![
                ("carrel-root-0.3.0.raw".into(), 200 * 1024 * 1024),
                ("carrel-verity-0.3.0.raw".into(), 50 * 1024 * 1024),
                ("carrel-verity-sig-0.3.0.sig".into(), 4 * 1024),
                ("carrel-b-0.3.0.conf".into(), 1024),
                (
                    "carrel-kernel-6.12.116+deb13-amd64.tar".into(),
                    30 * 1024 * 1024,
                ),
            ]),
            free_space: None,
        }
    }

    #[test]
    fn an_update_that_does_not_fit_is_refused_before_downloading() {
        let temp = TempDir::new().unwrap();
        let marker = temp.path().join("update-called");
        let script = temp.path().join("sysupdate");
        shell_script(
            &script,
            &format!(
                "for arg in \"$@\"; do last=$arg; done\n\
                 if [ \"$last\" = check-new ]; then echo 0.3.0; exit 0; fi\n\
                 touch '{}'\n\
                 exit 0\n",
                marker.display()
            ),
        );
        let mut updater = staging_updater(&temp, &script);
        updater.free_space = Some(300 * 1024 * 1024);
        let error = updater.check_and_stage().unwrap_err().to_string();
        assert!(
            error.contains("not enough free space for update 0.3.0"),
            "{error}"
        );
        assert!(error.contains("need"), "{error}");
        assert!(error.contains("available"), "{error}");
        assert!(
            error.contains("300 MB"),
            "the message names available space: {error}"
        );
        assert!(!marker.exists(), "sysupdate update must not start");
        assert!(!updater.dir.join("staged").exists(), "no partial staging");
        assert!(!updater.dir.join(READY_FILE).exists());
        let state = updater.status();
        assert_eq!(state.state, "error");
        assert!(state
            .message
            .unwrap_or_default()
            .contains("not enough free space"));
    }

    #[test]
    fn a_failed_download_cleans_partial_staging_files() {
        let temp = TempDir::new().unwrap();
        let dir = temp.path().join("update");
        let staged = dir.join("staged");
        let script = temp.path().join("sysupdate");
        shell_script(
            &script,
            &format!(
                "for arg in \"$@\"; do last=$arg; done\n\
                 if [ \"$last\" = check-new ]; then echo 0.3.0; exit 0; fi\n\
                 mkdir -p '{}'\n\
                 echo partial > '{}/carrel-root-0.3.0.raw'\n\
                 echo failed >&2\n\
                 exit 1\n",
                staged.display(),
                staged.display()
            ),
        );
        let mut updater = staging_updater(&temp, &script);
        updater.free_space = Some(4 * 1024 * 1024 * 1024);
        assert!(updater.check_and_stage().is_err());
        assert!(!staged.exists(), "partial staging files are removed");
        assert!(!updater.dir.join(READY_FILE).exists());
        let state = updater.status();
        assert_eq!(state.state, "error");
        assert!(state
            .message
            .unwrap_or_default()
            .contains("downloading update failed"));
    }

    #[tokio::test]
    async fn the_blocking_update_client_builds_inside_spawn_blocking() {
        // The daemon calls check_and_stage from spawn_blocking; reqwest's
        // blocking client must not panic in that context.
        let result = tokio::task::spawn_blocking(|| {
            reqwest::blocking::Client::builder()
                .user_agent("carreld-test")
                .build()
                .map(|_| ())
        })
        .await
        .expect("blocking task");
        assert!(result.is_ok(), "{result:?}");
    }

    #[test]
    fn an_update_that_fits_downloads_and_becomes_ready() {
        let temp = TempDir::new().unwrap();
        let script = temp.path().join("sysupdate");
        shell_script(
            &script,
            "for arg in \"$@\"; do last=$arg; done\n\
             if [ \"$last\" = check-new ]; then echo 0.3.0; fi\n\
             exit 0\n",
        );
        let mut updater = staging_updater(&temp, &script);
        updater.free_space = Some(4 * 1024 * 1024 * 1024);
        let state = updater.check_and_stage().unwrap();
        assert_eq!(state.state, "ready");
        assert_eq!(state.version.as_deref(), Some("0.3.0"));
        assert!(updater.dir.join(READY_FILE).is_file());
        assert_eq!(updater.status().state, "ready");
    }
}
