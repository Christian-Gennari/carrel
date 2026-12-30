# Power baseline (issue #116)

This document defines a repeatable way to measure battery drain of Carrel on
real tier 1 hardware, compare it with a stock Debian 13 desktop on the same
laptop, and record the CPU, C-state, storage and PCIe power settings and the
top wakeup sources. QEMU cannot measure laptop power use, so only real laptop
numbers count as a baseline.

The measurement tooling is in `dev/power/` and the release-cleanliness proof
is `dev/power/check-image`. **No laptop has been measured yet**, so the tables
below are empty and Carrel makes no claim about hours of battery life. What was
done instead is a survey of every timer in the code, and the removal of all
repeating ones that ran while nobody was typing. Anyone with a laptop can send
measurements by opening an issue.

## Conditions for every run

`power-measure` checks these conditions automatically. It refuses to start
or marks the run invalid (`valid: no`) when one fails:

- **Fixed brightness.** Set the display brightness to the same value (for
  example 50 % of the backlight maximum) on both systems and do not touch it
  during a run. `power-measure` requires readable brightness and maximum
  values, records them at the start and end, and fails the run if a value
  changes or a backlight device appears or disappears.
- **On battery.** Unplug the charger. At least one present battery must report
  `Discharging`, no battery may report `Charging`, and AC must be offline.
  `power-measure` sums `energy_now` (or charge times voltage) across all
  present batteries, so dual-battery ThinkPads work. It fails if any present
  battery has no energy reading or if AC `online` is unreadable.
- **Wi-Fi blocked.** Run `rfkill block wifi` (or `sudo rfkill block wifi`).
  If a wlan radio exists, the script fails when it is not blocked. If
  `/sys/class/rfkill` has no wlan radio, the script treats Wi-Fi as inactive
  and records a note instead of failing.
- **At least 15 minutes per run.** The script enforces 15 minutes (900 s) for
  `idle` and `typing`, and at least 15 minutes of actual suspend time for
  `suspend`. Longer runs (for example overnight suspend) are fine.
- **No stall-log timer.** If `/data/writing/.carrel/stall-log` exists (or
  existed at boot), `carrel-shell` runs a 5 ms timer. Remove the file. Because
  `carrel-shell` reads the marker only at startup, also run
  `systemctl restart carrel-session.service` (or reboot) when the marker
  existed at boot. Removing the file alone does not stop an already-running
  timer.

The operator must do these conditions manually. The script records the
settings but cannot enforce them:

- Use the same laptop, brightness value, document size/type and theme or
  desktop appearance on both systems.
- Wait at least 2 minutes after boot or login before starting.
- Unplug unnecessary peripherals (apart from the boot device) and keep them
  unplugged.
- On stock Debian, disable **Screen Blank**, **Automatic Suspend** and
  **Automatic Brightness** in Settings during idle and typing runs.
- Disable automatic brightness or ambient light control if the desktop offers
  it.
- Prefer measuring both systems from the internal disk. If Carrel runs from a
  USB stick, record that in the notes because the stick changes the
  comparison.

The three cases are:

1. **Idle in the editor** — the editor shows an open document and the writer
   does not touch keyboard, mouse or touchpad.
2. **Steady typing** — the writer types continuously in the editor at a
   steady pace (about 2–3 characters per second, same pace on both systems)
   for the whole run. Open a named document first so file naming is not part
   of the run.
3. **Suspended** — the laptop suspends and stays suspended for at least 15
   minutes (an overnight suspend is useful), then resumes.

## Development measurement image (never shipped)

The measurement image is built by a separate Makefile target and written to a
separate directory:

```sh
dev/run.sh --root make image-power-dev
# output: out/power-dev/image/carrel.img.raw
```

It requires the same existing development keys as `make image`. Do not run
`make keys` or `make release` here. The development image is **not** a release
image and must never be published, signed or flashed for users. It is built
only by `_image-power-dev`, which passes a private extra tree
(`dev/power/dev-rootfs`) and extra packages to mkosi:

- packages `powertop`, `pciutils`, `usbutils`, `nvme-cli`, `hdparm`,
  `linux-cpupower` and `python3`;
- `/usr/lib/carrel/power-measure` (the same script as `dev/power/power-measure`);
- `/usr/lib/carrel/power-dev-console` and `carrel-power-dev.service`: a root
  console on tty2 for running measurements;
- a drop-in on `carrel-session.service` that passes `cage -s` so Ctrl+Alt+F2
  reaches that console (Ctrl+Alt+F1 returns to the editor);
- `/usr/lib/carrel/power-dev`, a marker file.

`make image` and `make release` do not read `out/power-dev/` and do not use the
extra tree or the extra packages. The extra tree is staged under
`out/power-dev/rootfs` only for the duration of that build and removed again.

Prove that the default output is clean and that the development output has
the intended pieces:

```sh
dev/run.sh --root make image
dev/run.sh --root python3 dev/power/check-image out/image/carrel.img.raw
dev/run.sh --root python3 dev/power/check-image \
    out/power-dev/image/carrel.img.raw --expect-dev
```

`check-image` extracts both root slots. For a release/default image it checks
for the listed dev packages (`powertop`, `python3`, `pciutils`, `usbutils`,
`nvme-cli`, `hdparm`, `linux-cpupower`), the named dev paths, and filenames
containing `power-measure`, `power_measure`, `power-dev`, `powertop` or
`check-image`. It also checks that no session drop-in exists in `/etc`, `/usr/lib`
or `/lib`, that every `ExecStart=` line avoids `-s` and the final effective
`ExecStart=` is the release command, and that `getty@.service` is masked.
The `--expect-dev` check confirms the dev files, packages, `cage -s` drop-in
and symlink targets (`carrel-power-dev.service` and `power-measure`).

Flash the raw development image to a USB stick (check the device name first):

```sh
lsblk
sudo dd if=out/power-dev/image/carrel.img.raw of=/dev/sdX bs=4M \
    status=progress conv=fsync
```

## Running the measurements on Carrel (development image)

1. Boot the development image on the tier 1 laptop. Complete first run if
   needed and open a named document in the editor. Wait 2 minutes.
2. Fix the brightness (for example 50 % of the backlight maximum), unplug the
   charger, and check the conditions above.
3. Press **Ctrl+Alt+F2** to open the development console on tty2. The console
   prints the commands. Run:

   ```sh
   rm -f /data/writing/.carrel/stall-log
   # only if the stall-log marker existed at boot:
   systemctl restart carrel-session.service
   rfkill block wifi
   power-measure snapshot --label carrel-dev
   ```

   The snapshot records the active CPU scaling driver and governor, available
   governors, C-states, SATA ALPM policy, NVMe APST parameters, PCIe ASPM
   policy, battery/AC state, brightness, rfkill state, power supplies and
   wakeup devices. Inspect `/data/power-logs/snapshot-*/snapshot.txt`.
   `power-measure` mounts debugfs temporarily when it needs
   `/sys/kernel/debug/wakeup_sources`.
4. **Idle:** run

   ```sh
   power-measure run idle --minutes 15 --settle-seconds 10 --label carrel-dev
   ```

   Switch back to the editor with **Ctrl+Alt+F1** during the 10 s settle
   period (the measured interval starts after that settle) and do not touch
   keyboard, mouse or touchpad until it finishes. Switch to tty2 with
   Ctrl+Alt+F2 at the end and read the summary.
5. **Steady typing:** with the same document open, run

   ```sh
   power-measure run typing --minutes 15 --settle-seconds 10 --label carrel-dev
   ```

   Switch to tty1 during the 10 s settle period and type steadily in the
   editor for the run (a phone timer for 15 minutes is useful). Do not pause
   until the run is over.
6. **Suspended:** run

   ```sh
   power-measure run suspend --minutes 15 --label carrel-dev
   ```

   The script calls `systemctl suspend`. Close the lid or wait for sleep; wake
   the laptop after at least 15 minutes (or the next morning). After resume
   the script waits 2 seconds and finishes the summary by itself.
7. Results are written to `/data/power-logs/<timestamp>-<scenario>-<label>/`
   with `summary.txt`, `run.json`, `powertop.csv` (idle/typing), wakeup and
   interrupt start/end captures, and `lspci-vv.txt` / `nvme-apst.txt` where
   the tools are available. `/data/power-logs/index.tsv` has one row per run
   (including `valid` and the `notes` that explain any invalid run).
   For idle and typing, the 15-minute drain window closes before a separate
   `powertop` capture (default 30 s, `--powertop-seconds 0` skips it). That
   post-window capture collects wakeup breakdown without changing battery or
   C-state numbers; a `powertop` failure is recorded in `run.json` and
   `summary.txt`. Suspend runs do not run `powertop` and report C-state
   residency as `n/a (suspend)`.

### Reading the logs back

From the development console (tty2), use `cat /data/power-logs/index.tsv` or
`less /data/power-logs/.../summary.txt`. To retrieve the files from outside,
shut the laptop down, remove the disk/USB stick, start any Linux PC, and mount
the data partition read-only by label:

```sh
lsblk -o NAME,LABEL,FSTYPE,SIZE
sudo mkdir -p /mnt/carrel-data
sudo mount -o ro LABEL=carrel-data /mnt/carrel-data
cp -r /mnt/carrel-data/power-logs ~/carrel-power-logs
sudo umount /mnt/carrel-data
```

`/data/power-logs` is on ext4, so read it from Linux (not Windows/macOS
without an ext4 driver). The directory and files are created 0755/0644 and
can be read as root on the Linux PC.

## Running the measurements on stock Debian 13 desktop

Use the same laptop, the same conditions, and the same script. On stock
Debian 13, install the optional tools first (Python 3 is already present):

```sh
sudo apt install powertop pciutils usbutils nvme-cli hdparm linux-cpupower
```

Copy `dev/power/power-measure` from the repository to the Debian laptop (for
example to `/usr/local/bin/power-measure` and `chmod 0755`). Boot Debian 13,
log in, open a text editor (GNOME Text Editor or gedit) with a named document,
disable Screen Blank / Automatic Suspend / Automatic Brightness, set the same
fixed brightness, wait 2 minutes, then in a terminal run as root:

```sh
sudo rfkill block wifi
OUT="$HOME/power-logs"
sudo power-measure snapshot --out "$OUT" --label debian-stock
sudo power-measure run idle --minutes 15 --settle-seconds 10 --out "$OUT" --label debian-stock
sudo power-measure run typing --minutes 15 --settle-seconds 10 --out "$OUT" --label debian-stock
sudo power-measure run suspend --minutes 15 --out "$OUT" --label debian-stock
```

The same preflight checks apply. On stock Debian, `power-measure` calls
`systemctl suspend` for the suspended case, just like on Carrel. Keep the
same editor window open and in focus for idle and typing as on Carrel. The
script's default output without `--out` is `/data/power-logs` if it exists,
otherwise `$HOME/power-logs`. After running, copy the output folder to the
maintainer or read the `index.tsv` rows.

## Baseline results (real hardware)

Status: **not measured** — QEMU numbers do not count. To add a laptop, fill these
tables from `index.tsv` / `run.json` after running the steps above on at least one
tier 1 laptop (for example ThinkPad X230, T430, X250, T450, T480, T14 Gen 1 or
Dell Latitude E7450) with Carrel's development image and a stock Debian 13
desktop on the same machine.

### Power drain

| Machine / OS | Scenario | Run min | Battery drain (mWh) | Avg power (mW) | Deepest C-state residency | Top wakeup / interrupt | Notes |
|---|---|---:|---:|---:|---|---|---|
| `<tier 1 model>` — Carrel dev image | idle in editor | | | | | | |
| `<tier 1 model>` — Carrel dev image | steady typing | | | | | | |
| `<tier 1 model>` — Carrel dev image | suspended | | | | | | |
| `<tier 1 model>` — Debian 13 desktop | idle in editor | | | | | | |
| `<tier 1 model>` — Debian 13 desktop | steady typing | | | | | | |
| `<tier 1 model>` — Debian 13 desktop | suspended | | | | | | |

### System power state recorded at the time

| Machine / OS | Kernel | CPU scaling driver / governor | C-states available | SATA ALPM | NVMe APST | PCIe ASPM policy | Brightness (raw/max) | Wi-Fi blocked |
|---|---|---|---|---|---|---|---|---|
| `<tier 1 model>` — Carrel dev image | | | | | | | | |
| `<tier 1 model>` — Debian 13 desktop | | | | | | | | |

The raw per-run records (`snapshot-*/snapshot.txt`, `run.json`,
`wakeup-sources.*.txt`, `interrupts.*.txt`, `powertop.csv` from the separate
post-window capture, `lspci-vv.txt`, `nvme-apst.txt`) are the source for every
cell. Keep them with the results.

### Before/after issue #117 (real hardware)

Status: **not measured** — QEMU numbers do not count and no measurements are
assumed here. Compare 0.2.10 or older (before) with a newer version (after).

| Machine / OS | Scenario | Before #117 avg power (mW) | After #117 avg power (mW) | Before / after top wakeup | Notes |
|---|---|---:|---:|---|---|
| `<tier 1 model>` — Carrel (before #117) | idle in editor | | | | |
| `<tier 1 model>` — Carrel (#117) | idle in editor | | | | |
| `<tier 1 model>` — Carrel (before #117) | steady typing | | | | |
| `<tier 1 model>` — Carrel (#117) | steady typing | | | | |
| `<tier 1 model>` — Carrel (before #117) | suspended | | | | |
| `<tier 1 model>` — Carrel (#117) | suspended | | | | |

## Wakeup and timer audit (code survey, issue #116)

This is the audit of `carrel-shell`, `carreld` and the related image settings
for avoidable wakeups. Line numbers are from the original survey commit. The
software fixes from issue #117 are now implemented and marked **Resolved in
#117** below; real-hardware wakeup and drain confirmation still needs a
physical laptop (the tables above and the before/after table below stay empty
until then).

### `carrel-shell`

| Source (file:line) | Interval / trigger | State when idle | Assessment / initial rank |
|---|---|---|---|
| `shell/src/editor.rs:546` | Repeating 1 s GLib timer (`timeout_add_seconds_local(1)`) calling `check_disk()`, `show_external()`, `maybe_name_untitled(false)` | Always installed, every screen (callbacks return early) | **Resolved in #117** — the 1 s timer is removed. Document worker failures, rename errors and external changes notify one coalesced `glib::idle_add_once` check; naming is one one-shot 1500 ms timer after an edit in an untitled file. |
| `shell/src/export.rs:723` | Repeating 2 s GLib timer; its callback checks `page.widget.is_mapped()` and calls `load_drives()` only when Export is mapped and the step is Configure | Always installed and firing every 2 s even when hidden (`app.rs:201` constructs it at startup); hidden ticks still wake the main loop and skip `load_drives()` | **Resolved in #117** — the 2 s drive poll starts only while Export is mapped and on Configure, stops on unmap or any other step, and restarts on `reopen()`. |
| `shell/src/editor.rs:535` | Repeating 20 s timer refreshing bottom line (clock and battery label) | Always active | **Resolved in #117** — removed. Battery signals refresh the bottom line; storage probes on map and save/flush error changes; the clock uses one one-shot timer aimed at the next wall-clock minute only when enabled and mapped (none by default). |
| `shell/src/app.rs:160` | Repeating 60 s timer checking `theme::active_theme` for Automatic day/night switching | Always active | **Resolved in #117** — removed. Automatic schedules one one-shot timer for 07:00:00 or 19:00:00 in the configured time zone plus 1 s, and reschedules on restyle; fixed themes have no timer. |
| `shell/src/editor.rs:694` (`TYPING_DIM` at `:42`) | One-shot 1.4 s timer per edit to un-dim chrome | Only while typing; overlapping timers during steady typing | **P4 low** — not an idle wakeup; steady typing creates one timer per key (about 3–5/s) plus the timers below. Worth coalescing when #117 touches typing power. |
| `shell/src/editor.rs:708`, `:721`, `:997` | One-shot 30 ms restyle, 140 ms status, 250 ms spacing-dictionary load per edit/settings | Only during typing or settings changes | **P4 low** — bounded by user input; not idle, but per-key timer churn is part of the typing-case overhead. |
| `shell/src/editor.rs:522`, `:1443`, `:2156`, `:2182`; `shell/src/app.rs:388`, `:400` | One-shot timers: 40/450 ms at map, 2–30 s note flash, 50 ms after bottom-line toggle, idle one-shot on style reapply; the app.rs ones exist only for `CARREL_SHOT_QUOTE_TEXT`/`CARREL_SHOT_KEYS` screenshots | Startup or user action only | **P4 low** — no idle periodicity; the 30 s shutdown-sync note only while shutting down (`app.rs:282`). |
| `shell/src/files.rs:1406`, `shell/src/quotes.rs:715`, `shell/src/sync.rs:1024`, `shell/src/settings_page.rs:773` | One-shot 4 s flash, 120 ms search debounce, 2 s pairing beat, 5 s status clear | Only on the screen/action that schedules them | **P4 low** — transient user-facing timers, not idle wakeups. |
| `shell/src/stall.rs:56` (`TICK` at `:17`) | Repeating 5 ms timer when `<writing>/.carrel/stall-log` exists or `CARREL_STALL_LOG=1`; the marker is read only at shell startup (`app.rs:342`, `stall.rs:25-30`) | Off by default; opt-in test/real-hardware hook | **Conditional, keep off** — not changed in #117 because it is an explicit diagnostic that does not run on a clean device. Removing the marker after boot does not stop a running timer: remove it and restart `carrel-session.service` (or reboot). |
| `shell/src/store/document.rs:33-34`, `:425-465`, `:660-760`; `shell/src/store/stats.rs:110-119`; `shell/src/store/fsutil.rs:23-44` | Condvar waits; 500 ms journal `fdatasync` deadline only while dirty; 5 s idle-save deadline only after the last edit | Blocked on condition variables when there is nothing to save | **Good** — no periodic disk wakeup when idle; the 5 s save is a single deadline, not a repeating timer. |
| `shell/src/daemon.rs:773`, `:794` | 5 s retry loop when the logind or daemon zbus signal loop ends | Blocks on signals normally; only retries when daemon/logind is absent or restarted | **Low/abnormal** — not an idle wakeup on a healthy Carrel boot, but worth moving to signal-driven reconnect when #117 touches it. |

### `carreld`

| Source (file:line) | Interval / trigger | State when idle | Assessment / initial rank |
|---|---|---|---|
| `carreld/src/daemon.rs:1281-1292` (`TICK` at `:44`) and `carreld/src/power.rs:69-105` | Repeating 30 s timer calling `check_battery()`; each call opens a new system-bus connection (`power.rs:70-73`), creates UPower proxies and reads properties/calls `EnumerateDevices` when needed | Always active | **Resolved in #117** — the 30 s poll is removed. `UPowerPower` caches one connection (dropping it on error) and `battery_watcher` subscribes to `PropertiesChanged` on `DisplayDevice` plus `DeviceAdded`/`DeviceRemoved`; if UPower is absent or the stream ends it falls back to a 120 s check, keeping the 3 % suspend policy. UPower's own baseline polling remains. |
| `carreld/src/daemon.rs:1264-1277` (`TICK` at `:44`, `IDLE_COMMIT` at `:41`) | Repeating 30 s timer calling `radio().expire_window()` and `commit_if_idle_async(..., 5 min)`; `history.rs:147` runs `inspect_tree()` over `/data/writing` each tick | Always active | **Resolved in #117** — the 30 s sweep is removed. Radio expiry sleeps on `Notify` while blocked and only arms `sleep_until` while a window is open. Idle history commit uses an `inotify` watcher on `/data/writing` (including new subdirs, ignoring `.carrel/`, and keeping watches across folder renames) to arm one 5 min deadline after edits, with one startup check that arms the remaining deadline for recent files, a 30 s retry if a commit fails, and a 5 min periodic fallback only when inotify setup or the watch fails. |
| `carreld/src/power.rs:287` | `tokio::time::timeout(3600 s)` around `wait_resume` | Only after a suspend, cancelled on resume | **Low** — one safety timeout per suspend; not idle. |
| `carreld/src/daemon.rs:1302-1325`, `:1327-1361` | `sleep_watcher`/`shutdown_watcher` wait on logind inhibitor fds and signal streams. `sleep_watcher` retries every 60 s only if logind is unavailable or a wait fails (`:1309`, `:1315`, `:1322`). In `shutdown_watcher`, `:1358` sleeps 60 s after each loop iteration (including after a normal shutdown request); normally the system powers off first, and it loops again only if shutdown is cancelled or logind is unavailable | Blocked on logind signals normally | **Low/abnormal** — no periodic wakeup on healthy logind; the 60 s shutdown sleep normally precedes poweroff. |
| `carreld/src/daemon.rs:64`, `:68`, `:614`, `:656`, `:884`, `:1047`; `carreld/src/network.rs:213`, `:345`; `carreld/src/gdrive/oauth.rs:244`; `carreld/src/update.rs:317` | Pairing poll 2 s / timeout 600 s, connectivity poll 250 ms, Wi-Fi scan poll 200 ms, Google OAuth poll, update download poll 500 ms, shutdown-sync wait loops | Only during an explicit pairing, Wi-Fi screen, sync, shutdown sync or update operation | **Low** — user-requested active work; radio is blocked outside these windows (rule 2). Keep them as they are for #117. |

### Outside these two programs

- UPower (`upowerd`) polls the battery and emits change signals; its polling
  is visible in `powertop`/wakeup captures. Replacing carreld's own 30 s poll
  with UPower signals avoids the duplicate poll but not UPower's baseline.
- NetworkManager, systemd-logind, journald and the graphics driver (for
  example `i915`) are standard Debian services/drivers. `powertop.csv` and the
  wakeup/interrupt captures will show their real share on the laptop; they
  are not Carrel-specific wakeups, so changes there are not assumed in #117.
- The image's `carrel-rfkill.service` is a oneshot at boot; `carrel-session`
  has no periodic timer. `carrel-clock-test.service` is guarded by
  `ConditionPathExists=/data/.carrel/clock-test`, and
  `carrel-online-update-test.service` is guarded by
  `ConditionPathExists=/data/.carrel/update/test-url`. The QEMU test harness
  creates those marker files; neither service runs on a normal boot because
  neither marker exists.

## Initial ranked list of what is worth fixing

This ranking is from the code audit above. Items 1–6 are **resolved in issue
#117** in `carrel-shell` and `carreld`; physical laptop measurements remain
needed to confirm the real-hardware savings and to decide items 7–8.
Priorities are for idle battery life; the `typing` and `suspend` baselines
show whether they matter in those cases.

1. **`carrel-shell` 1 s editor timer** (`shell/src/editor.rs:546`, P1) —
   highest idle wakeup count; make disk checks/naming event-driven.
2. **`carrel-shell` always-on 2 s Export timer** (`shell/src/export.rs:723`,
   P1) — runs even in the editor; run only while the Export screen is visible.
3. **`carreld` 30 s battery poll and new D-Bus connection** (`carreld/src/daemon.rs:1281`,
   `carreld/src/power.rs:70`, P1/P2) — replace with UPower signals or an
   event-driven sysfs read.
4. **`carreld` 30 s idle-commit/radio sweep and directory walk**
   (`carreld/src/daemon.rs:1264`, `carreld/src/history.rs:147`, P2) — use
   single deadlines after edits/while the radio window is open.
5. **`carrel-shell` 20 s bottom-line refresh** (`shell/src/editor.rs:535`, P2/P3)
   — update on battery events and minute boundaries, not every 20 s.
6. **`carrel-shell` 60 s automatic theme check** (`shell/src/app.rs:160`, P3)
   — schedule the next actual transition instead of polling every minute.
7. **Per-keystroke timer churn during steady typing**
   (`shell/src/editor.rs:694`, `:708`, `:721`; P4) — only matters for the
   typing case; coalesce if measurements show a typing gap.
8. **Optional stall timer** (`shell/src/stall.rs:56`, conditional) — keep it
   off in normal use; remove the marker and restart `carrel-session.service`
   if it existed at boot; do not ship a release that enables it.

After filling the baseline tables, update this list with the measured wakeup
sources and the resulting priority (and record the actual W/mW and mWh per
scenario for the fixes in #117).
