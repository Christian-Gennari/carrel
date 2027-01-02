# Architecture

## Overview

```
┌──────────────── laptop ────────────────┐
│ Cage (kiosk Wayland compositor)        │
│   └─ carrel-shell (Rust, GTK4)         │
│        editor · files · settings ·     │
│        history · sync screens         │
│              │ D-Bus (system bus)      │
│ carreld (Rust, root, systemd service)  │
│   history (libgit2) · sync client ·    │
│   radio on/off · tailscale on/off ·    │
│   library cache (SQLite FTS5) · update │
│ NetworkManager (radio blocked) ·       │
│ logind (lid → suspend) · sysupdate     │
└────────────────────────────────────────┘
          │ HTTPS (only during sync)
   ┌──────┴───────────┐
   │ Nostos Cloud     │   or   carrel-server (LAN / Tailscale)
   └──────────────────┘
```

## Base system

- Debian 13 (trixie), amd64, with `non-free-firmware`.
- Built with **mkosi** from `image/`. Output: a raw disk image for USB sticks
  (`carrel-<version>.img`) plus sysupdate payloads.
- Partitions (GPT, created by `systemd-repart` at first boot / install):
  - ESP (512 MB, systemd-boot, UKIs).
  - `root-a`, `root-b` (2 GB each, erofs or squashfs, read-only, dm-verity
    signed).
  - `data` (rest of disk, ext4, mounted at `/data`, unencrypted).
- `/etc` overlay and `/var` on `data`. User files at `/data/writing/`.
- Updates: **systemd-sysupdate** downloads signed payloads into the inactive
  root slot. **systemd-boot boot counting** (`+3` tries) falls back to the
  previous slot if the new one does not reach `boot-complete.target`.
- Boot: legacy BIOS laptops are common in tier 1 (X230/T430). Ship both a UEFI
  path (systemd-boot) and a BIOS path (GRUB in a BIOS boot partition) on the
  same image.

## Session

- `getty@tty1` is masked. A systemd service `carrel-session.service` runs
  `cage -- carrel-shell` as user `writer` on seat0 (via `systemd --user`
  lingering or a PAM-less `User=` service with `PAMName=login`).
- VT switching disabled (run `cage` WITHOUT `-s`, which would allow it; also `kernel.sysrq=0`).
- If `carrel-shell` exits, systemd restarts it at once.
- `HandleLidSwitch=suspend`. `carreld` holds logind delay inhibitors for sleep
  and shutdown. `carrel-shell` flushes the journal and file on
  `PrepareForSleep(true)` and `PrepareForShutdown(true)`; `carreld` waits 1 s
  for that before it reads the writing folder, and up to 4 s more while a
  journal still holds words that are not in the file. `InhibitDelayMaxSec=20`.

## carrel-shell (Rust + GTK4 + GtkSourceView 5)

- Single process. Screens: Editor (default, with the Quotes palette at the
  caret), Files, History, Settings, Sync, First run.
- Markdown editing with GtkSourceView: inline styling (bold looks bold, heading
  markers are dimmed), no split preview.
- Talks to `carreld` over D-Bus (`page.nostos.Carrel.Daemon1`) using `zbus`.
- Never touches the network.

## Durability (inside carrel-shell)

1. Every edit is appended to a per-file journal
   `/data/writing/.carrel/journal/<file-id>.log` (operation log: offset,
   delete-length, inserted text, timestamp). `fdatasync` at most 1 s after
   the last write.
   Carrel may run from a slow USB stick, where one `write` can take seconds, so
   the GTK main loop never touches the disk while the writer types: a key only
   changes memory, a store thread writes its journal record at once, and
   saves, renames and settings happen on background threads.
2. After 5 s idle (and before suspend, file switch and exit) the full text is
   written atomically: write `name.md.tmp` → `fsync` → `rename` → `fsync` the
   directory. Then the journal is truncated.
3. On start, any journal newer than its file is replayed.
4. `carreld` commits `/data/writing` to a local Git repo
   (`/data/writing/.carrel/history.git`, libgit2) after 5 min idle, before
   suspend and before each sync. The History screen lists commits per file by
   time; restoring writes the old text as a new edit (never rewrites history).

## Data at rest (issue #120)

`/data` is not encrypted. It is plain ext4. Anyone with physical access to the
laptop or its drive can read drafts (`/data/writing`), version history,
settings, sync tokens, the library cache and saved Wi-Fi profiles.

We decided not to offer LUKS2 encryption:

- **Passphrase at boot.** This conflicts with Rule 5 (no login, under 10 s to
  the cursor) and Rule 4 (any computer can read the files). It also adds
  keyboard-layout risk before unlock for non-US layouts, complicates USB and
  recovery workflows, and requires reinstalling existing devices because
  `/data` cannot be converted in place.
- **TPM2 auto-unlock.** This does not protect a stolen laptop: the thief has
  the TPM, and auto-unlock opens the no-login editor. It cannot attest boot
  integrity while the initrd and `roothash=` on the ESP remain unsigned. It is
  also unavailable on tier 1 hardware with TPM 1.2 (X230, T430, E7450) and on
  Intel Macs.
- **Encrypting `/data/writing` only.** This still breaks Rules 4 and 5 and
  leaves sync tokens, Google refresh tokens, library notes and highlights, and
  Wi-Fi credentials in plaintext, which gives a false sense of protection.

Keep the laptop physically secure, and use sync or USB export for backups. If
encryption is revisited later, the only honest path is full `/data` LUKS2 with
a boot passphrase, with Rules 4 and 5 explicitly revised, paired with a signed
or measured UKI.

We keep `systemd-cryptsetup` and `cryptsetup-bin` in the image because dm-verity
uses them.

## carreld (Rust, tokio, zbus)

- D-Bus API: `Commit()`, `History(path)`, `Restore(path, rev)`, `Sync()`,
  `SyncStatus` signal, `Pair(backend, …)`, `Unpair()`, `WifiScan()`,
  `WifiConnect(…)`, `SearchLibrary(query, filters)`, `UpdateStatus()`,
  `ApplyUpdate()`, `ShutDown()`, `Restart()`, `Suspend()`.
- `ShutDown()`, `Restart()` and `Suspend()` ask logind (`PowerOff`, `Reboot`,
  `Suspend`). The shell saves the open file before it calls them. `carreld`
  makes the call because it runs as root: the `writer` user gets no polkit
  rights and the image needs no polkit.
- Sync at shutdown: on `PrepareForShutdown(true)` (shut down or restart), when
  the setting is on and a backend is paired, one last sync (no update check)
  before the inhibitor is released. 12 s for everything, of which at most 7 s
  waiting for a saved Wi-Fi network; skipped at once when offline with no saved
  network.
- Radio control: `rfkill block wifi` by default; unblock only during sync,
  pairing or Wi-Fi setup; block again after, even on error.
- Tailscale: `tailscaled` is installed but disabled. During a sync with a
  Tailscale backend: start `tailscaled`, `tailscale up --auth-key=… ` (first
  time) or just start (later), sync, stop.
- Library cache: `/data/.carrel/library.sqlite` with FTS5 over highlights,
  notes, passages; book table for filters.

## Export and import

Writing must always be able to leave the device, with or without a network.

- **USB drive** (always available, no network): `carreld` mounts removable
  drives only while the Export screen is open (udisks2, `noexec,nosuid,nodev`),
  and unmounts + powers them off when the export finishes.
- **Formats**: Markdown and plain text are copied directly. `.docx`, `.odt`,
  HTML and EPUB are made with **pandoc**; PDF with pandoc + **typst** (small,
  no LaTeX). Both are in the image. A Lua filter turns `nostos:cite/` links
  into footnotes (text from the cached library, or the link label).
- **Sync** (Nostos or self-hosted) is the other export route: the files appear
  as Studio drafts or as plain `.md` files on the user's server.
- **Raw access**: `/data/writing` is plain Markdown on ext4, so
  any Linux live USB can read it in an emergency. The recovery menu also has
  "Copy all writing to USB drive".
- D-Bus: `ListDrives()`, `Export(selection, format, drive_id)`,
  `Import(drive_id, paths)`, `ExportProgress` signal.

## Sync

See [02-sync-protocol.md](02-sync-protocol.md).

## Server

`carrel-server` (Rust, axum, single static binary + Docker image) implements
the protocol and stores files as plain Markdown in a folder. Pairing approval
via a minimal web page on the server. Announces itself with mDNS
(`_carrel._tcp`).

## Dev environment

No host packages are required. `dev/Dockerfile` is a Debian 13 image with
Rust (rustup stable), GTK4 + GtkSourceView 5 dev packages, mkosi, QEMU, OVMF,
and test tools. `dev/run.sh <cmd>` runs a command in it with the repo mounted,
`--device /dev/kvm` when present, and cargo caches in a named volume. All
build/test commands in docs and CI go through `dev/run.sh`.
