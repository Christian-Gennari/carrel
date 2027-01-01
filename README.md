<p align="center">
  <img src="brand/carrel-mark-primary.svg" alt="Carrel mark" width="96" height="96">
</p>

<h1 align="center">Carrel OS</h1>

<p align="center">
  <strong>Your computer. Just for writing.</strong>
</p>

<p align="center">
  A free, open-source operating system for writing. Carrel OS turns an ordinary
  laptop into a calm, dedicated writing environment. No desktop distractions.
  No notifications. Just your words.
</p>

<p align="center">
  <a href="https://carrel.nostos.page">Website</a> ·
  <a href="https://www.youtube.com/watch?v=-vKAnVZPSN4">Watch the film (0:29)</a> ·
  <a href="#get-carrel-os">Download</a> ·
  <a href="https://github.com/Christian-Gennari/carrel/releases">Releases</a>
</p>

<p align="center">
  <a href="https://www.youtube.com/watch?v=-vKAnVZPSN4">
    <img src="https://img.youtube.com/vi/-vKAnVZPSN4/maxresdefault.jpg" alt="Watch the Carrel OS film: an old laptop, made for writing (0:29)" width="860">
  </a>
  <br>
  <em>Watch the film on <a href="https://www.youtube.com/watch?v=-vKAnVZPSN4">YouTube (0:29)</a> or at <a href="https://carrel.nostos.page">carrel.nostos.page</a>.</em>
</p>

<p align="center">
  <img src="docs/images/editor-paper.png" alt="The Carrel editor on the Light theme: a Markdown draft, one line at the bottom" width="860">
</p>

<table>
  <tr>
    <td><img src="docs/images/your-writing.png" alt="Your writing: the last three documents as small pages, then all files"></td>
    <td><img src="docs/images/menu.png" alt="The menu: a short list of everything a writer needs"></td>
    <td><img src="docs/images/settings.png" alt="Settings: themes as small pages, fonts in their own letters"></td>
  </tr>
  <tr>
    <td><img src="docs/images/editor-night.png" alt="The editor on the Dark theme"></td>
    <td><img src="docs/images/quotes.png" alt="Typing @ in the editor opens the quotes palette at the caret"></td>
    <td><img src="docs/images/sync.png" alt="The sync screen"></td>
  </tr>
</table>

Open the lid and the cursor is on screen, at the last word you wrote. Carrel
runs one app, and that app is a Markdown editor. There is no browser to open
and no desktop to arrange.

## The editor

The editor is Carrel's own app: Rust with GTK4 on GtkSourceView, with inline
Markdown styling (no split preview). It is not a wrapped web editor or a
borrowed program.

- **Nothing is lost.** No keystroke older than one second is lost on a power
  cut or crash.
- **Version history.** Every past version of a file can be restored from the
  History screen.
- **Quotes at `@`.** Type `@` (or press `Ctrl+'`) to insert a passage from
  your library with its citation.
- **Export on the device.** Write to a USB drive in Markdown, text, Word,
  OpenDocument, PDF, HTML or EPUB with no account and no network.

## Security

Carrel is built around a small, fixed system that stays the same while you
write.

- **Read-only system.** The operating system is a read-only erofs image checked
  by dm-verity on every boot. Updates replace it in the spare slot.
- **Signed updates.** Installed devices download signed A/B systemd-sysupdate
  payloads from GitHub Releases during a sync. The new system is written to
  the spare slot, and a failed update boots the previous system automatically.
- **Secure Boot on PCs.** Carrel boots through Debian's signed `shim`,
  `systemd-boot` and kernel, so Secure Boot can stay on.
- **Wi-Fi off by default.** The Wi-Fi radio is blocked with rfkill except
  during a sync, pairing or Wi-Fi setup that you start.
- **Regular security fixes.** Each week a check compares the newest release
  with Debian's security archive. A fix that a Carrel device can meet, for
  example in the kernel or in Wi-Fi, ships within a week; the others ship
  within a month.
- **Small attack surface.** No browser, no login, no open ports and no terminal. The
  network is on only while a sync that you started runs, and Carrel works fully
  without it.
- **Known limits.** The initrd and the boot entry's `roothash=` on the FAT ESP
  are not signed by Debian's chain, so someone with physical access can
  replace them. Drafts and device state on `/data` are plain, unencrypted files
  on ext4 (disk encryption is not offered). The Mac image boots through
  unsigned GRUB and does not use Secure Boot.

More detail: [image/README.md](image/README.md).

## Why Carrel

- **One app owns the screen.** No desktop, launcher, browser or app switching.
- **Offline until you sync.** Wi-Fi is off at all other times. Nothing runs in
  the background on the network.
- **Nothing is lost.** No keystroke older than one second is lost on a power
  cut or crash, and every past version of a file can be restored.
- **Your files stay yours.** Plain `.md` files in normal folders. Export to a
  USB stick (Markdown, text, Word, OpenDocument, PDF, HTML, EPUB) with no
  account and no network.
- **Recovery is one key.** A failed update boots the previous system. A key at
  boot opens a recovery menu.
- **Secure Boot can stay on.** Carrel boots through Debian's signed `shim`.
- **No AI writes for you.** The device never generates text.

## Get Carrel OS

New to flash drives and boot menus? Follow the step-by-step
[install guide](docs/install.md) with boot-menu keys by laptop brand and help
if it does not boot.

Download the image from [carrel.nostos.page](https://carrel.nostos.page) or from
[GitHub Releases](https://github.com/Christian-Gennari/carrel/releases).

1. Download `carrel-<version>.img.xz`, or `carrel-<version>-mac.img.xz` for an
   Intel MacBook Air (see Hardware). Check it with the `.sha256` file; the
   `.asc` file is the release signature
   ([how to verify](image/README.md#verify-a-download)).
2. Flash it to a USB stick or external drive (8 GB or more) with
   [Rufus](https://rufus.ie/) in **DD Image mode** (Windows),
   [Fedora Media Writer](https://fedoraproject.org/workstation/download)
   (Windows, macOS, Linux), or:
   ```sh
   xz -dc carrel-<version>.img.xz | sudo dd of=/dev/sdX bs=4M status=progress conv=fsync
   ```
   Do not use balenaEtcher: it has failed to write this image to USB sticks (it
   worked only on an SD card), and 2.14 fails on it everywhere. A failed flash
   with Etcher does not mean the stick is broken; flash it again with Rufus or
   Fedora Media Writer.
3. Boot the laptop from the external drive.
4. Choose **Start Carrel** (Carrel runs from the external drive and saves your
   writing there; nothing on the internal disk changes) or **Install Carrel**
   (Carrel copies itself to an internal disk and erases that disk; type
   `ERASE`).

**Hardware.** A 64-bit x86 laptop with 1 GB of RAM (2 GB is comfortable), 16 GB of
storage and Intel or AMD graphics. Built first for the ThinkPad X230, T430, X250,
T450, T480 and T14 Gen 1, and the Dell Latitude E7450. Other laptops with Intel
graphics and Intel Wi-Fi should work. NVIDIA Optimus and Chromebooks are not
supported. [Which laptops people have tried, and which netbooks can run
it](docs/hardware.md).

- **Intel MacBook Air (2011–2017, experimental):** Use
  `carrel-<version>-mac.img.xz`. On the 2011 13-inch model (MacBookAir4,2) the
  standard image stops at a black screen after the boot menu; the Mac image
  starts through GRUB instead, so it does not boot with Secure Boot on (do not
  use it on a PC). Hold **Option (⌥)** at power-on and choose **EFI Boot**.
  Both images include `mbpfan` fan control and Broadcom's proprietary `wl`
  driver, which loads only on matching Broadcom Wi-Fi cards. `wl` is unsigned
  and supports WPA2 (not WPA3); 2013–2017 Intel Macs do not use UEFI Secure
  Boot, while PCs with Intel, Atheros or Realtek Wi-Fi never load `wl` and keep
  Secure Boot enforcing.

Details: [spec/04-hardware.md](spec/04-hardware.md).

## Works best with Nostos

[Nostos](https://nostos.page) is a library for the books you read. With Carrel,
your drafts appear in the Nostos Writing Studio, and your highlights, notes and
passages — including those captured on a Kobo running
[Ruelle OS](https://ruelle.nostos.page) — are searchable offline on the device
and insert as live citations. Type `@` at the start of a word (or press
`Ctrl+'`) and the palette opens at the cursor, the same way it does in the
Writing Studio.

Carrel works completely without any account. When you press the sync key it can
send your drafts to Nostos Cloud, to your own server
([`carrel-server`](server/README.md)) or to your own Google Drive folder. Then
the network goes off again. The protocol is documented in
[spec/02-sync-protocol.md](spec/02-sync-protocol.md).

See how Carrel OS, [Nostos](https://github.com/Christian-Gennari/Nostos) and
[Ruelle OS](https://github.com/Christian-Gennari/ruelle) work together in the
[Nostos overview film (0:53)](https://www.youtube.com/watch?v=dfCgDKaawdk), or
watch the [Ruelle OS film (0:29)](https://www.youtube.com/watch?v=ezVPgTq4E3o)
and more on [YouTube (@nostosapp)](https://www.youtube.com/@nostosapp).

## Status

Carrel OS 0.2.10 is a preview release. The whole system is tested automatically
in QEMU: boot on UEFI, Secure Boot and BIOS, install to a blank disk, power
cut, update with rollback, recovery menu, and the signed release images
(standard and Mac). Those tests run in virtual computers. Few real laptops have
been tried yet ([reports](docs/hardware.md)), so start from the USB stick first,
and keep a copy of anything important. Installed devices check
[GitHub Releases](https://github.com/Christian-Gennari/carrel/releases) for
signed updates.

## Build from source

Docker is only the build environment (`dev/run.sh`): it holds the toolchain
(Rust, GTK4, mkosi, QEMU). It is not part of Carrel and a user never runs it.

```sh
dev/run.sh make keys              # development release keys, in ~/.config/carrel/keys
dev/run.sh --root make image      # build out/image/carrel.img.raw
dev/run.sh --root make release    # signed update payloads + PC and Mac images in out/dist/
dev/run.sh --root make test-boot  # boot UEFI, Secure Boot and BIOS in QEMU
make distclean                    # delete all build outputs (out/, target/, mkosi cache)
```

`make release` writes both `carrel-<version>.img.xz` and
`carrel-<version>-mac.img.xz` (via `image/mac.py`) along with `.sha256` and
`.asc` files. The image layout, Secure Boot chain and release files are
described in [image/README.md](image/README.md). To contribute, read
[AGENTS.md](AGENTS.md) and the product rules in
[spec/00-rules.md](spec/00-rules.md).

## Project layout

| Path | What |
|---|---|
| `shell/` | `carrel-shell`: the Rust + GTK4 app (editor, files, settings, quotes, sync). |
| `carreld/` | `carreld`: the system daemon (history, sync, radio, updates). |
| `protocol/` | `carrel-protocol` (MIT): sync protocol types shared by the device and the server. |
| [`server/`](server/README.md) | `carrel-server` (MIT): the self-hosted sync server (single binary or Docker). |
| [`export/`](export/README.md) | `carrel-export`: Markdown to Word, OpenDocument, PDF, HTML and EPUB. |
| [`image/`](image/README.md) | mkosi configuration for the bootable image, Mac GRUB path and A/B updates. |
| [`brand/`](brand/README.md) | The Carrel mark. |
| `docs/` | README screenshots and [UX baseline](docs/ux-baseline.md). |
| `spec/` | [Rules](spec/00-rules.md), [architecture](spec/01-architecture.md), [sync protocol](spec/02-sync-protocol.md), [UI](spec/03-ui.md), [hardware](spec/04-hardware.md) and [phases](spec/05-phases.md). |
| `tests/` | QEMU boot tests. |
| `dev/` | The Docker build environment and the screenshot script. |

## License

GPL-3.0-or-later for the OS, shell, daemon and export crate
([LICENSE](LICENSE)). MIT for `protocol/` and `server/`
([protocol/LICENSE](protocol/LICENSE), [server/LICENSE](server/LICENSE)), so
that other services can implement the protocol.

Carrel was formerly called Stylos.
