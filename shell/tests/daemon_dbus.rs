//! End-to-end test: the shell's zbus client talks to a real `carreld` on a
//! private bus.
//!
//! The helper test at the bottom of this file is the daemon process. The main
//! test re-executes this test binary with `CARREL_TEST_DAEMON_HELPER=1` so the
//! child runs only that test, which calls the daemon's `run()` and stays
//! alive; this is how a test can start the real service without a second
//! binary. `dbus-daemon --session` acts as the system bus, exactly as in
//! `carreld/tests/daemon_dbus.rs`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use carrel_protocol::{LibraryBook, LibraryItem, LibraryItemKind, LibraryPage};
use carrel_shell::daemon::{DaemonClient, ZbusDaemon};
use carrel_shell::export::{ExportEffect, ExportPrefs, ExportState};
use carreld::library::LibraryCache;

struct KillOnDrop(Child);

impl Drop for KillOnDrop {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

const BUS_CONFIG: &str = r#"<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:tmpdir=/tmp</listen>
  <auth>ANONYMOUS</auth>
  <allow_anonymous/>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow eavesdrop="true"/>
    <allow own="*"/>
  </policy>
</busconfig>
"#;

fn start_bus(dir: &Path) -> (KillOnDrop, String) {
    let config = dir.join("bus.conf");
    std::fs::write(&config, BUS_CONFIG).expect("write the private bus configuration");
    let mut child = Command::new("dbus-daemon")
        .arg(format!("--config-file={}", config.display()))
        .args(["--nofork", "--print-address=1"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn dbus-daemon (the dev container installs the dbus package)");
    let stdout = child.stdout.take().expect("dbus-daemon stdout");
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read the private bus address");
    let address = line.trim().to_string();
    assert!(
        address.starts_with("unix:"),
        "dbus-daemon printed an unexpected address {address:?}"
    );
    (KillOnDrop(child), address)
}

fn start_daemon(
    writing: &Path,
    state: &Path,
    rfkill: &Path,
    usb: &Path,
    address: &str,
) -> KillOnDrop {
    let exe = std::env::current_exe().expect("the test binary");
    let child = Command::new(exe)
        .args(["--exact", "daemon_helper", "--nocapture"])
        .env("CARREL_TEST_DAEMON_HELPER", "1")
        .env("CARREL_WRITING_DIR", writing)
        .env("CARREL_STATE_DIR", state)
        .env("CARREL_DBUS_ADDRESS", address)
        .env("CARREL_DBUS_ANONYMOUS", "1")
        // No /sys in the test: an empty rfkill directory means "no radio".
        .env("CARREL_RFKILL_DIR", rfkill)
        // One fake USB drive backed by a folder, in place of udisks2.
        .env(carreld::export::FAKE_DRIVES_ENV, usb)
        .env("RUST_LOG", "carreld=warn")
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("start the helper test as carreld");
    KillOnDrop(child)
}

#[test]
fn the_shell_client_commits_and_reads_history_through_the_real_daemon() {
    let dir = tempfile::tempdir().expect("tempdir");
    let writing = dir.path().join("writing");
    let state = dir.path().join("state");
    let rfkill = dir.path().join("rfkill");
    std::fs::create_dir_all(&writing).unwrap();
    std::fs::create_dir_all(&state).unwrap();
    let usb = dir.path().join("usb");
    std::fs::create_dir_all(&usb).unwrap();
    std::fs::create_dir_all(rfkill.join("rfkill0")).unwrap();
    std::fs::write(rfkill.join("rfkill0/type"), "wlan\n").unwrap();
    std::fs::write(rfkill.join("rfkill0/soft"), "1").unwrap();

    // A paired account with one synced quote, so the shell's client can read
    // the library through the real D-Bus interface.
    carreld::SyncConfig {
        server_url: "https://nostos.example/v1".into(),
        token: "token".into(),
        cert_sha256: None,
        server_name: Some("Nostos".into()),
        device_pubkey: String::new(),
    }
    .save(&state)
    .unwrap();
    {
        let mut cache = LibraryCache::from_state_dir(&state).unwrap();
        cache
            .apply_page(
                &LibraryPage {
                    books: vec![LibraryBook {
                        id: "b1".into(),
                        title: "The Quiet Hours".into(),
                        author: "Mara Ellison".into(),
                        topics: vec!["writing".into()],
                    }],
                    items: vec![LibraryItem {
                        id: "q1".into(),
                        kind: LibraryItemKind::Highlight,
                        book_id: "b1".into(),
                        text: "A sentence is a small room.".into(),
                        note: String::new(),
                        location: "p. 41".into(),
                        topics: vec!["writing".into()],
                        citation: None,
                    }],
                    deleted: Vec::new(),
                    cursor: "5".into(),
                },
                "5",
            )
            .unwrap();
    }

    let (_bus, address) = start_bus(dir.path());
    let _daemon = start_daemon(&writing, &state, &rfkill, &usb, &address);

    std::fs::write(writing.join("note.md"), "first version").unwrap();

    let daemon = ZbusDaemon::with_address(&address, true);
    // The daemon takes the bus name asynchronously; retry the first commit.
    let mut committed = false;
    for _ in 0..200 {
        if daemon.commit().is_ok() {
            committed = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        committed,
        "carreld never accepted Commit on the private bus"
    );

    let versions = daemon.history("note.md").expect("History over D-Bus");
    assert_eq!(versions.len(), 1, "{versions:?}");
    assert_eq!(versions[0].words, 2);
    assert_eq!(versions[0].delta, 2);

    std::fs::write(writing.join("note.md"), "first version with more words").unwrap();
    daemon.commit().unwrap();
    let versions = daemon.history("note.md").expect("History over D-Bus");
    assert_eq!(versions.len(), 2, "{versions:?}");
    assert!(versions[0].words > versions[1].words);

    // The read-only Restore preview and the SyncInfo property also come back
    // through the shell's client with the daemon's exact shapes.
    let old = daemon
        .restore("note.md", &versions[1].rev)
        .expect("Restore preview over D-Bus");
    assert_eq!(old, "first version");
    assert_eq!(
        std::fs::read_to_string(writing.join("note.md")).unwrap(),
        "first version with more words",
        "Restore must stay read-only"
    );
    let info = daemon.sync_info().expect("SyncInfo property");
    assert_eq!(info.state, "idle");
    assert_eq!(info.last_sync, 0);
    assert_eq!(
        daemon.update_status().expect("UpdateStatus over D-Bus"),
        "none"
    );

    // The Quotes palette's two calls round-trip through the shell client.
    let hits = daemon
        .search_library("sentence", HashMap::new())
        .expect("SearchLibrary over D-Bus");
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert_eq!(hits[0].id, "q1");
    assert_eq!(hits[0].book_title, "The Quiet Hours");
    assert_eq!(hits[0].author, "Mara Ellison");
    assert_eq!(hits[0].location, "p. 41");
    assert!(hits[0].text.contains("small room"));
    assert!(hits[0].citation_markdown.is_empty(), "no citation was sent");

    let mut filters = HashMap::new();
    filters.insert("author".to_string(), "Mara Ellison".to_string());
    let hits = daemon
        .search_library("", filters)
        .expect("filtered SearchLibrary over D-Bus");
    assert_eq!(hits.len(), 1, "{hits:?}");

    let options = daemon.library_filters().expect("LibraryFilters over D-Bus");
    assert_eq!(options.books.len(), 1);
    assert_eq!(options.books[0].title, "The Quiet Hours");
    assert_eq!(options.authors, vec!["Mara Ellison"]);
    assert_eq!(options.topics, vec!["writing"]);

    // The Export screen lists the plugged-in drive and exports to it.
    let drives = daemon.list_drives().expect("ListDrives over D-Bus");
    assert_eq!(drives.len(), 1, "{drives:?}");
    assert_eq!(drives[0].id, carreld::export::FAKE_DRIVE_ID);
    assert_eq!(drives[0].label, carreld::export::FAKE_DRIVE_NAME);
    assert!(drives[0].size_bytes > 0);
    // The request is the one the Export screen makes for the open file.
    let mut screen = ExportState::default();
    screen.open(&ExportPrefs::default(), Some("note.md".into()), Vec::new());
    screen.on_drives(drives.clone());
    let Some(ExportEffect::Export { request, .. }) = screen.choose() else {
        panic!("the Export screen did not offer an export");
    };
    let destination = daemon
        .export(request.selection, request.format, request.drive_id)
        .expect("Export over D-Bus");
    let exported = std::fs::read_dir(&destination)
        .unwrap_or_else(|error| panic!("read {destination}: {error}"))
        .map(|entry| entry.unwrap().path())
        .collect::<Vec<_>>();
    assert!(
        exported
            .iter()
            .any(|path| std::fs::read_to_string(path).ok().as_deref()
                == Some("first version with more words")),
        "the note is not on the drive: {exported:?}"
    );
}

/// Runs only in the child process started by the test above.
#[test]
fn daemon_helper() {
    if std::env::var_os("CARREL_TEST_DAEMON_HELPER").is_none() {
        return;
    }
    let writing = std::env::var("CARREL_WRITING_DIR").expect("CARREL_WRITING_DIR");
    let state = std::env::var("CARREL_STATE_DIR").expect("CARREL_STATE_DIR");
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    runtime
        .block_on(async {
            carreld::dbus::run(carreld::dbus::RunConfig {
                writing_dir: writing.into(),
                state_dir: state.into(),
            })
            .await
        })
        .expect("run carreld");
}
