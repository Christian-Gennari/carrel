# Carrel image

One GPT disk image, bootable on both:

- UEFI → Microsoft-signed shim → Debian-signed systemd-boot → Debian-signed
  kernel, with Boot Loader Specification Type #1 entries in
  `loader/entries/`. Secure Boot can stay on (see below).
- Legacy BIOS → GRUB in the BIOS boot partition, with the same kernel and
  initrd from the ESP.

`make image` builds it with mkosi from this directory. The output is
`out/image/carrel.img.raw` (and a `carrel.img` symlink). It is the
external-drive image *and* the installed system; the installer only starts when
the running root is on an external drive (removable or `TRAN=usb`).

The icon `carrel.svg` (from `brand/`) is installed in
`/usr/share/icons/hicolor/scalable/apps/`.

## Partition layout

systemd-repart creates the table from `mkosi.repart/`:

| Partition | Size | Filesystem | Purpose |
|---|---|---|---|
| ESP | 1 GiB | vfat | shim, systemd-boot, boot entries, kernel/initrd |
| BIOS boot | 1 MiB | — | GRUB i386-pc core image |
| root slot A | 2 GiB | erofs + dm-verity | read-only active system |
| verity A | 64 MiB | raw | hash tree for slot A |
| verity A signature | 16 KiB | raw | signed root hash (JSON) |
| root slot B | 2 GiB | erofs + dm-verity | read-only spare/update slot |
| verity B | 64 MiB | raw | hash tree for slot B |
| verity B signature | 16 KiB | raw | signed root hash (JSON) |
| data | ≥ 2 GiB | ext4 | grows to fill the disk |

The two root slots are labelled `carrel-root-<version>`
(`carrel-root-0.3.1` and `carrel-root-0` in a fresh image). The version in the
label is what systemd-sysupdate compares; both slots deliberately share the
same label prefix so sysupdate can pick the older one that does not run. The data and hash
partition UUIDs are fixed (`1111…`/`2222…` for roots, `5555…`/`6666…` for
hashes, `7777…`/`8888…` for signatures), so the boot entries and GRUB command
lines can name the verity devices across updates. The root hash itself is not
fixed: it is on the `options` line of the boot entry (and in grubenv for the
BIOS path). The slot roles are still A/B; only the fixed UUIDs and `carrel.slot=` say which is
which.

`systemd-repart` creates the hash and signature partitions (`Verity=hash` /
`Verity=signature`) and signs the root hash with the release key. The entry's
kernel command line contains `roothash=`, `systemd.verity_root_data=PARTUUID=…` and
`systemd.verity_root_hash=PARTUUID=…`; `systemd-veritysetup-generator` in the
initrd sets up `/dev/mapper/root` before the root is mounted.

The ESP is 1 GiB rather than the 512 MiB in the first spec draft: mkosi's
build-time kernel image, the kernel/initrd pair and the update payloads need
the room. The root filesystem excludes `/boot` and `/efi`, so they exist only
on the ESP.

## State on data

- `/data/writing` — user Markdown, owned by `writer`.
- `/data/var` — bind-mounted over `/var` very early in boot.
- `/data/etc` — overlayfs upper layer; `/etc` is an overlay of the read-only
  root and this directory.

`carrel-data-init.service` runs before `sysinit.target` and sets all of this
up. It also creates `/data/writing/.carrel` as `writer` before `carreld`
(root) creates its Git history inside it.

`carrel-grow-data.service` runs before `data.mount` and grows the data
partition to the disk size with systemd-repart; `x-systemd.growfs` in fstab
then grows the ext4 file system when `/data` is mounted. The installer grows
the partition before its first reboot.

## Build outputs and cleanup

The image build and the QEMU tests run as root in the dev container, so they
create root-owned files (`out/`, `target/`, `mkosi.cache/`, mkosi output and
workspace directories). The host user cannot delete those, which blocks pruning
of finished worktrees and fills the disk. Two things prevent that:

- `dev/run.sh --root` passes the host UID/GID (`CARREL_UID`, `CARREL_GID`).
  `make image`, `make binaries`, `make release`, `make release-test` and
  `make test-boot` run their work and then call `dev/chown-outputs`, which
  gives every root-owned file in the repository back to that user, also when
  the work failed. The container entrypoint does the same when the container
  is stopped or killed with SIGTERM/SIGINT.
- `make distclean` deletes all build outputs (`out/`, `mkosi.cache/`,
  `mkosi.output/`, `mkosi.workspace/`, the same directories under `image/`,
  `target/`). Run it on the host: it calls `dev/run.sh --root make distclean`
  itself, so files that are still root-owned are removed too.

## Binaries

`make image` first runs `cargo build --release -p carrel-shell -p carreld` in
the dev container (with the shared cargo cache), then `mkosi.build` installs
`out`-independent build products from `$SRCDIR/target/release`. Nothing built
is committed. `mkosi.build` also installs `carreld/systemd/carreld.service`
and the D-Bus policy from the `carreld` crate, so those files have one source.

`CARREL_OAUTH_TOML` (default `~/.config/carrel/oauth.toml`) is copied to
`/usr/share/carrel/oauth.toml` at build time if it exists. `dev/run.sh`
places a 0600 copy in the repo for the duration of the container run and
removes it afterwards; the file is gitignored and never committed. Without
it the image still builds (Google Drive pairing is unavailable).

Fonts: Inter and JetBrains Mono come from Debian (`fonts-inter`,
`fonts-jetbrains-mono`). Source Serif 4 is not packaged in trixie, so
`mkosi.prepare` downloads the pinned OFL release (version and SHA-256 in the
script) exactly like the pinned Typst binary.

## Secure Boot

A user never changes firmware settings: the image boots with Secure Boot on,
using only binaries that Debian signed. Nothing in the UEFI chain is signed
with a Carrel key.

```
firmware (Microsoft keys in db)
  └─ EFI/BOOT/BOOTX64.EFI       shim, Microsoft-signed (Debian shim-signed)
       └─ grubx64.efi           Debian-signed systemd-boot
            └─ loader/entries/*.conf  Type #1 entries
                 └─ carrel/<kver>/vmlinuz   Debian-signed kernel
                      └─ initrd (unsigned) → erofs root + dm-verity
```

- shim is the file the firmware starts. It carries Debian's CA as its vendor
  certificate and, by default, loads `grubx64.efi` from its own directory.
  Debian's signed systemd-boot is installed under that name, next to
  `mmx64.efi` (MokManager). The same three files are in `EFI/BOOT/` (removable
  media, the USB stick) and in `EFI/carrel/` (the firmware boot entry made by
  the installer). They come unchanged from the Debian packages `shim-signed`,
  `shim-helpers-amd64-signed` and `systemd-boot-efi-amd64-signed`;
  `mkosi.postinst` stages them and `assemble.py` places them on the ESP.
- systemd-boot checks the kernel with shim's `ShimLock` protocol, so the
  Debian-signed `vmlinuz` (from `linux-image-amd64`) passes without enrolling
  any key. Under Secure Boot systemd-boot disables its command-line editor
  (`editor no` is also in `loader.conf`) and the kernel is locked down
  (no hibernation, no unsigned modules, no `/dev/mem`). Carrel suspends, it
  does not hibernate.
- **What is not authenticated.** The initrd and the entry file with the
  `roothash=` are plain files on the FAT ESP, which Debian's chain does not
  sign. With physical access, someone can replace the initrd or the root hash
  on the ESP. This is the normal limit of the Debian chain (Debian's own
  initramfs is unsigned too). Closing it needs a measured/signed UKI with the
  Carrel key enrolled through MOK; that is out of scope for this release. The
  root file system itself is checked by dm-verity against the root hash.
- The installer registers `\EFI\carrel\shimx64.efi` with `efibootmgr` as the
  first boot entry. If the firmware refuses the entry, the disk still boots
  through `EFI/BOOT/BOOTX64.EFI`.
- Firmware that does not trust the Microsoft UEFI CA (some Chromebooks) is not
  supported, as in `spec/04-hardware.md`.
- QEMU test: `OVMF_CODE_4M.ms.fd` / `OVMF_VARS_4M.ms.fd` from Debian's `ovmf`
  package (Microsoft keys enrolled, Secure Boot enforcing, SMM-protected
  variable store). `tests/boot/run.py` checks the kernel message
  `secureboot: Secure boot enabled`, lockdown and the guest's `SecureBoot`
  EFI variable (logged by `carrel-boot-complete` as
  `CARREL-BOOT: secureboot=1`).

## Boot menu and A/B updates

`image/assemble.py` (run by `mkosi.postoutput`) replaces mkosi's single
throw-away UKI with Boot Loader Specification Type #1 entries
(`loader/entries/`, kernel and initrd shared in `carrel/` on the ESP):

- `carrel-a.conf` — active slot, default. `loader.conf` has
  `default carrel-a.conf`.
- `carrel-recovery.conf` — `systemd.unit=carrel-recovery.target`.
- `carrel-b.conf` is *not* installed initially. It appears only after an
  update, so a failed B entry can never fall back to a stale B kernel.

Each entry's `options` line has the slot's `roothash=` and verity devices.
`sort-key` keeps the menu order A, B, recovery, so a missing slot B falls
back to A. It also writes the BIOS `grub.cfg` and `grubenv`.

Updates use `systemd-sysupdate` (transfer files in
`/usr/lib/carrel/sysupdate/`). A staged payload lives in
`/data/.carrel/update/payload/` and is applied by
`carrel-update.service` before the session starts:

1. sysupdate writes the root partition of the slot that does not run, its
   verity hash tree, the signed verity root hash and a counted boot entry
   `loader/entries/carrel-b-<version>+3.conf`.
2. `apply-update` sets the boot-counted entry as the default (systemd-boot
   matches the entry ID without the `+3` suffix), updates the BIOS grubenv
   root hash for the new slot and reboots.
3. `carrel-boot-complete.service` runs after the session and checks for
   failed units. If the boot is healthy it renames the counted entry to
   `carrel-b.conf` and makes it the default.
4. If the boot is unhealthy, the service leaves the counter alone. On the
   third failed attempt the OS removes the exhausted entry and reboots into
   the previous slot. systemd-boot 257 does not remove a `+0-N` entry by
   itself, so this last step is deliberately done by the OS.

GRUB (BIOS) has no EFI boot counter. `grub.cfg` reads `carrel_default`,
`carrel_<slot>_tries` and `carrel_<slot>_roothash` from `grubenv`, decrements
the counter on each boot and switches to the other slot when it reaches zero.
`apply-update` reads the new root hash from the signed verity signature
partition, so the BIOS command line stays authenticated too.
`carrel-boot-complete` resets the counter after a healthy boot. The QEMU gate
now exercises update + forced rollback on both UEFI and BIOS.

## Release keys and signed updates

Private keys never enter git:

- `make keys` creates `~/.config/carrel/keys/verity.key` and
  `~/.config/carrel/keys/update-secret.gpg` (both 0600), plus the matching
  public certificate and GPG keyring in `image/keys/`. Commit only
  `image/keys/`.
- `make image` reads the private key path from `CARREL_KEY_DIR` /
  `VERITY_KEY` (the dev container mounts the host config directory) and passes
  it to systemd-repart, which signs the verity root hashes. It installs the public keyring at
  `/usr/lib/systemd/import-pubring.gpg` and the certificate at
  `/usr/share/carrel/keys/verity.crt`.
- `CARREL_UPDATE_URL` (default
  `https://github.com/Christian-Gennari/carrel/releases/latest/download/`) is
  written to `/usr/lib/carrel/update-url`. sysupdate fetches `SHA256SUMS`,
  `SHA256SUMS.gpg` and the payload files by name relative to it; GitHub
  answers each with a 302 to `objects.githubusercontent.com`, which
  systemd-pull (libcurl) follows. Release assets are flat and `latest` skips
  pre-releases, so a release is published as a normal release (marked
  "preview" in its title), never with the pre-release flag.
- `make release` takes the running root from the image, bumps its version,
  builds `out/release/` with root + verity + signature + boot entry for both
  slots, writes `SHA256SUMS` and signs it as `SHA256SUMS.gpg` with the update
  key. It also builds the file users flash (next section). `make
  release-test` builds a fixture one version higher (`out/release-test/`,
  `TEST_RELEASE_VERSION`, default 0.3.2) that only the online-update boot test
  serves; it is never published.

The daemon checks and downloads updates only inside a sync session's radio
window. `UpdateStatus()` returns `none`, `available <version>`,
`downloading <pct>`, `ready <version>` or `error <text>`; `ApplyUpdate()`
stages the verified payload and starts `carrel-update.service`. `carreld
update --url …` is the manual equivalent used by the QEMU online test.

sysupdate's `check-new` compares the release with the staging directory, not
with the running system, so it always names the newest release. The daemon
offers it only when it is newer than the running `IMAGE_VERSION` (from
`/usr/lib/os-release`) and drops a staged release that is not; up to 0.2.7 a
device offered its own or an older release again. `apply-update` also
discards a payload that is not newer, because its boot entry and grubenv
steps would switch to the other slot even when sysupdate wrote nothing.

There is no NTP. At the start of each sync, before any backend, the daemon
reads the `Date` header of the sync server (only when it uses the public web
PKI; a pinned certificate proves no time) or of the update URL, over TLS that
checks the chain and host name at a time the chain is valid. A date inside
that validity window, after 2026-12-01 and 30 s or more away from the device
clock moves the clock and the RTC through `systemd-timedated`
(`carreld/src/clock.rs`). Before 0.2.8 a slow clock broke the sync for
minutes after a server renewed its certificate ("certificate not valid
yet").

## Kernel and updates

`image/kernel.env` is the single pinned kernel manifest sourced by both
`image/mkosi.prepare` (final kernel + build-overlay headers) and
`image/mkosi.build.chroot`. Debian's mirror keeps only the newest 6.12.x, so
the packages come from snapshot.debian.org with pinned SHA-256 sums.

`image/previous-release-kernel` records the kernel of the newest release.
`image/release.py` refuses a payload with a different kernel unless
`--allow-kernel-change` is passed (`make release
RELEASE_FLAGS=--allow-kernel-change`). Pass it after the field tests below
passed with the new kernel.

From 0.2.2 on, every release also ships `carrel-kernel-<kernel>.tar`, an
archive containing `vmlinuz`, `kernel-modules.initrd` and `initrd`. It is
listed in `SHA256SUMS` and verified like the other payload files. Its `@v` is
the kernel version, not the release version, so `carreld update` and
`apply-update` run a second `systemd-sysupdate` pass for it and unpack it into
`/carrel/<kernel-version>/` on the ESP (a directory transfer; systemd 257
asserts on a wildcard followed by a slash in `MatchPattern`). The kernel pass
runs before the root/entry pass. The initrd in a boot entry follows the
kernel, not the release: an entry with `6.12.116+deb13-amd64` names the shared
`/carrel/initrd`, because a 0.1.0/0.2.0 device has that kernel but never
receives a per-kernel initrd, and systemd-boot stops at the firmware when an
entry's initrd is missing. An entry with a newer kernel names
`/carrel/<kernel-version>/initrd` (`initrd_paths` in `assemble.py`).
`release.py` refuses `6.12.117+deb13-amd64` for a real release: 0.2.1 has that
kernel without its initrd. The `field` scenario tests this with the published
0.1.0 image.

The GRUB menu (BIOS computers and Macs) is on the ESP and no update replaces
it. It reads the kernel directory of each slot from `grubenv`
(`carrel_a_kernel`, `carrel_b_kernel`), and `apply-update` writes there the
kernel that its payload names. Up to 0.2.10 the menu named one fixed directory
for both slots. After a healthy start, `/usr/lib/carrel/grub-kernels` rewrites
such a menu once, to exactly the text a new image has. 0.3.0 did that with the
old kernel.

A computer that skips 0.3.0 starts the new root with the old kernel, which has
no graphics, Wi-Fi or input modules there. `/usr/lib/carrel/kernel-check` runs
before anything else uses the root and compares the running kernel with
`/usr/lib/carrel/kernel`:

- The ESP has the kernel of this root (an update from 0.2.2 or later): it
  rewrites the menu, names that kernel for this slot and restarts once.
- It does not (an update from 0.1.0 to 0.2.1, which install no kernels), or the
  repair did not help: it makes the other slot the default and restarts. The
  old version keeps working. On UEFI, systemd-boot does not show an entry
  without its kernel, with the same result. Such a computer needs a new
  installation from USB.

sysupdate replaces the lowest version. When an older Carrel runs and the other
slot holds a newer one (the writer went back in the boot menu, or a new version
did not start), that is the running system. `ProtectVersion=` in the transfers
(from 0.3.1) prevents this. Published versions cannot change, so `kernel-check`
labels its own slot with version 0 before it goes back. One case stays open: a
UEFI computer with 0.1.0 to 0.2.1 that tried 0.3.1 overwrites its running slot
with the release after that. The writing is not on that partition.

`boot-complete` never marks a root good that runs with another kernel. For
this, the root carries the FAT modules of 6.12.116 and 6.12.117 (`OLD_KERNELS`
in `kernel.env`): without them the old kernel cannot mount `/boot`.

## Security updates

Carrel ships Debian 13's packages, so Debian's security fixes reach a device
with the next Carrel release.

- **Cadence.** Every Monday, `.github/workflows/security-check.yml` compares
  the newest release (its `PACKAGES` file) with Debian's security archive and
  keeps one open issue that lists what is missing. A release goes out within a
  week for a fix that a Carrel device can meet: the kernel, Wi-Fi firmware and
  drivers, `wpa_supplicant`, NetworkManager, TLS, file systems and USB. Other
  fixes go out with the next planned release, at the latest once a month.
- **Userland.** `make image` always installs the newest Debian packages. A
  rebuild is enough.
- **Kernel.** `image/update-kernel` pins the newest 6.12 kernel in
  `image/kernel.env` (`--check` only reports), with checksums from Debian's
  security archive. Broadcom's `wl` is compiled for it in the same build.
- **Gate.** Build, then run `make test-boot`. It covers Secure Boot, a kernel
  change on UEFI, BIOS and the Mac image, and rollback.
- **Field test.** `tests/boot/run.py --scenario field --field-image
  carrel-<older version>.img.xz` installs an older published release and updates
  it twice: to `out/release/`, then to `out/release-test/`, which has another
  kernel directory. Run it for the newest release and for 0.2.10 (standard and
  Mac image), for 0.2.2, and for 0.1.0 and 0.2.1, which must keep their version.
- **Record.** After the release, put its kernel in
  `image/previous-release-kernel`.

## Broadcom Wi-Fi & Intel MacBook Air support (experimental)

Both images include build-time support for the Broadcom Wi-Fi chips that `wl`
supports, such as the BCM4360 (`14e4:43a0`) in 2013–2017 Intel MacBook Airs,
without altering behaviour on ThinkPad/Dell hardware. The PCI IDs are in
`70-carrel-broadcom-wl.rules`:

- **Build-time module compilation (no DKMS on device):** `image/mkosi.conf`
  enables Debian's `non-free` component only to install `broadcom-sta-source`
  plus pinned kernel headers (`image/kernel.env`) and `gcc-14` in mkosi's
  ephemeral build overlay (`BuildPackages=`). `image/mkosi.build.chroot`
  compiles `wl.ko` against the exact shipped kernel, verifies its `vermagic`,
  and copies only `wl.ko` plus Broadcom's copyright/README notices into the
  final erofs root. No compilers, headers or DKMS enter the image.
- **Device-scoped loading, no global open-driver blacklist:** `wl` declares a
  wildcard PCI class modalias (`bc02sc80`), so `KernelModulesInitrdExclude=^wl\.ko$`
  keeps `wl.ko` out of `kernel-modules.initrd` and `/etc/modprobe.d/carrel-broadcom-wl.conf`
  blacklists `wl` from generic modalias autoloading once the root filesystem is
  mounted. `/usr/lib/udev/rules.d/70-carrel-broadcom-wl.rules` matches only the
  explicit `wl`-supported Broadcom PCI IDs (leaving `brcmfmac` devices and
  Intel/Atheros/Realtek cards untouched), sets `driver_override=wl` on that PCI
  slot only, and runs `/usr/lib/carrel/broadcom-wl-bind` to unbind any competing
  driver (`bcma`/`b43`/`ssb`/`brcmsmac`), load `wl`, write a runtime
  `/run/NetworkManager/conf.d/20-carrel-broadcom-wl.conf` (`wifi.powersave = 2`)
  only on `wl` machines, and preserve Carrel's boot-time `rfkill` block.
- **Suspend/resume & fan control:** `/usr/lib/systemd/system-sleep/50-carrel-broadcom-wl`
  unloads/reloads `wl` around suspend (no-op if `wl` is not loaded) while
  preserving `rfkill` state. `mbpfan` is disabled by `99-carrel.preset` and
  started via udev only when `applesmc` binds on Apple hardware.
- **Secure Boot:** The UEFI chain stays Debian-signed (`shim` → `systemd-boot`
  → `vmlinuz`). `wl.ko` is unsigned and never loads on Intel/Atheros/Realtek
  machines, so Secure Boot stays enforcing on PCs; 2013–2017 Intel Macs do not
  implement UEFI Secure Boot.

## Mac image

`image/mac.py IMAGE-COPY` turns a copy of the finished image into the Mac
image. `make release` runs it on its working copy after the PC image is
packed, so the PC image and its signed boot chain do not change. Only the ESP
differs:

- `EFI/BOOT/BOOTX64.EFI` is a standalone, unsigned GRUB built from Debian's
  `grub-efi-amd64-bin`. It opens `/grub/grub.cfg` on the partition it was
  started from (`$fw_path` in Debian's GRUB, `$cmdpath` upstream). It does not
  start with a search, because a USB stick and the disk installed from it have
  the same labels and files. It searches for the marker file, then the label,
  only if neither variable is usable.
- `grub/grub.cfg` is the BIOS A/B menu without the serial console. Updates,
  boot counting and rollback use `grubenv`, as on BIOS. GRUB writes the boot
  counter to the ESP through the firmware.
- `carrel/mac-image` is the marker. With it, the installer's firmware boot
  entry starts `\EFI\BOOT\BOOTX64.EFI` (this GRUB) instead of shim. Without
  an entry, Apple firmware starts the installed disk only from the Option
  menu.

The Mac image does not boot with Secure Boot on. Online updates are the same
files for both images; they never replace `BOOTX64.EFI` or `grub.cfg`.

`tests/boot/run.py --scenario mac` (also part of `make test-boot`) checks the
boot, install, rollback and online update on UEFI. QEMU does not have Apple's
firmware, so also test each change to this path on a real Mac.

## Release file

`make release` writes, next to the update payloads, `out/dist/`:

| File | What |
|---|---|
| `carrel-<version>.img.xz` | The disk image for users to flash (xz-compressed raw image). |
| `carrel-<version>.img.xz.sha256` | `sha256sum` line for the `.img.xz`. |
| `carrel-<version>.img.xz.asc` | Detached, armoured GPG signature of the `.img.xz` by the release (update) key. |
| `carrel-<version>-mac.img.xz` | The Mac image (see above), also with `.sha256` and `.asc`. |

`<version>` is the `ImageVersion` the image was built with
(`image/mkosi.conf`); the online update payloads in `out/release/` use the same
version (`RELEASE_VERSION` defaults to it). To ship 1.0, set `ImageVersion` to
1.0 and build. Every file name contains the version and every directory is
flat, so the files of `out/dist/` and `out/release/` (without `README`) are
uploaded unchanged as the assets of one GitHub Release. `out/release/KERNEL`
records the kernel version of the release for the next release's guard.

The image is **shrunk to its content**: the data partition, which is empty in
a fresh image, is recreated at 256 MiB and the image file ends right after it.
The ESP and the two root slots keep their size (sysupdate needs two equal
slots); their unused parts are zeros and compress to nothing. The result is a
raw image of about 5.3 GiB that compresses to a few hundred MiB.

The system grows the data partition by itself:

- Flashed to an external drive, the first boot runs `carrel-grow-data.service`
  (systemd-repart moves the backup GPT header to the end of the drive and
  grows the data partition), then `x-systemd.growfs` in fstab grows the ext4
  file system when `/data` is mounted. **Start Carrel** therefore runs the full
  system from the external drive with the whole drive as writing space.
- **Install Carrel** copies the external drive to an internal disk with `dd`
  and grows the data partition there before the reboot.

### Verify a download

```sh
sha256sum -c carrel-<version>.img.xz.sha256
gpg --import update-pubring.gpg       # image/keys/update-pubring.gpg in this repository
gpg --verify carrel-<version>.img.xz.asc carrel-<version>.img.xz
```

### Flash

Use Rufus (choose *DD Image mode*), Fedora Media Writer or
`xz -dc carrel-<version>.img.xz | sudo dd of=/dev/sdX bs=4M status=progress
conv=fsync`. Do not use balenaEtcher: it failed to write this image to two
different USB sticks that Rufus then flashed and booted (it worked only on an
SD card), and 2.14 fails on the image everywhere. The root README has the steps. Docker is only the build
environment; users never need it.

### Gate

`tests/boot/run.py --scenario release --release-image out/dist/carrel-<version>.img.xz`
decompresses the file onto a fresh 16 GiB virtual external drive with `dd`,
boots it in QEMU on UEFI, UEFI with Secure Boot enforcing and BIOS, chooses
**Start Carrel**, reaches the editor and asserts that the data partition grew
to fill the external drive. `--scenario release-mac` with
`carrel-<version>-mac.img.xz` does the same on UEFI without Secure Boot.

## Recovery

Both boot menus are hidden so the device starts without a wait. Holding
Space while systemd-boot starts, or pressing Esc in the first second of GRUB
(Mac image and BIOS), shows the menu; choosing **Carrel recovery**
boots `carrel-recovery.conf`, i.e. `systemd.unit=carrel-recovery.target`.
`/usr/lib/carrel/recovery` is a menu with exactly four actions:

- Start the earlier version (rewrites the loader default / grubenv and reboots)
- Copy all writing to a USB drive (first partition: ext4, FAT or exFAT; on
  FAT and exFAT, names those drives cannot hold are changed, never overwritten)
- Reset settings (keeps writing)
- Shut down

There is no shell or getty in the recovery target.

## Installer and recovery screens

Both scripts ask their questions through `/usr/lib/carrel/setup-ui`. It starts
`carrel-setup` (`shell/src/setup.rs`) in cage and talks to it over two pipes,
one line for each question and answer. The scripts keep every decision and
safety check. When cage or `carrel-setup` does not show a frame in 45 seconds,
or stops, `setup-ui` first tries again with software drawing, then asks with
whiptail on the text console. A copy to disk goes on in all cases.
`--scenario install-text` tests this without a graphics driver.

## Quiet start

The kernel and systemd print nothing on the screen while Carrel starts
(`quiet loglevel=3 systemd.show_status=false`). journald sends the journal to
the first serial port (`journald.conf.d/carrel-serial.conf`), and Carrel's own
`CARREL-…` lines go there too; the QEMU tests read them.

## Installer

When booted from an external drive (removable or `TRAN=usb`),
`carrel-installer.service` shows **Start Carrel** / **Install Carrel** on tty1
before the session. **Start Carrel** runs directly from the external drive and
saves writing there. **Install Carrel** lists internal disks, requires the
writer to type `ERASE`, copies the external drive to the chosen internal disk
with `dd`, grows the data partition with systemd-repart and reboots.
When the computer booted in UEFI mode, the installer then makes Carrel the
first UEFI boot entry with `efibootmgr` (an entry `Carrel` for
`\EFI\carrel\shimx64.efi`, or `\EFI\BOOT\BOOTX64.EFI` on the Mac image, put
first in `BootOrder`; an older Carrel entry is removed). Booting an internal
disk is not removable, so the installer does not run again.

Every Carrel disk has the same PARTUUIDs, so on a computer with an older
Carrel on its internal disk the PARTUUID links can name that disk's
partitions. In the initrd, `61-carrel-root-disk.rules` (from
`image/initrd-extra/`, which `assemble.py` appends to mkosi's initrd as a
second cpio archive) removes the links of a disk whose verity hash partition
does not give `roothash=`, so verity never gets the other disk's root or
hash tree. In the running system the fstab links can still name the other
disk's ESP and data partition. `carrel-boot-disk-generator` mounts `/boot` and `/data` from the
disk that holds the running root instead, and `grow-data` grows only that
disk. Before `dd`, the installer unmounts everything on the target (and stops
if the root or `/data` is on it): a mounted old ESP would otherwise be written
back over the copy, which left a Mac with the PC menu and an empty
`roothash=`. A target smaller than the external drive is refused before
anything is written.

## Start time

`kernel-modules.initrd` holds only the modules that open the root, `/boot`
and `/data` (`KernelModulesInitrdInclude=` in `mkosi.conf`): disk, USB and
SD controllers, dm-verity, the file systems and their crypto. Graphics,
sound, Wi-Fi and firmware load from the root after switch-root. The full set
was ~140 MB compressed, which GRUB read through Apple's firmware and the
kernel unpacked on every start; the boot test fails if a disk driver is
missing or the file grows past 20 MB. The initrd also skips
`systemd-fsck-root` for the erofs root (`image/initrd-extra/`), and both boot
menus are hidden (see Recovery).

`assemble.py` (`finalize_initrd`) also edits mkosi's shared initrd, because
mkosi 25 can only change its default initrd through a separate subimage:

1. It removes what nothing before switch-root uses (`INITRD_DROP`: LVM,
   btrfs tools, networkd, Perl, iconv modules, udev's hwdb, manuals) and the
   links and units that name those files, then recompresses with zstd -19.
   35 MB becomes about 19 MB.
2. It appends `image/initrd-extra/` as an uncompressed cpio.
3. It puts mkosi's early-microcode cpio in front. The kernel loads CPU
   microcode only from the first archive, and before this no boot entry
   named `microcode.initrd`, so the microcode in the image was never
   applied. The unused `/carrel/microcode.initrd` is removed from the ESP.

The root has no manuals, package docs (copyright files stay), system
translations (the system runs in C.UTF-8; `carrel-shell` has its own),
Chromium `.bdic` dictionaries or shell completions (`WithDocs=no` and
`RemoveFiles=` in `mkosi.conf`).

## Boot test

`make test-boot` runs `tests/boot/run.py` in QEMU (UEFI, UEFI with Secure
Boot, BIOS) with QMP:

- offline checks of the GPT, ESP, both roots, verity hash/signature
  partitions, the signed shim/systemd-boot/kernel and the boot entries, real
  binaries, units, fonts, fstab, keys, oauth
  and the update fixture;
- boot UEFI and BIOS to the real `carrel-shell`, complete first run, type a
  line and screenshot the editor; OCR asserts the no-battery line has no
  percentage;
- install the image from an external drive to a blank 16 GiB internal disk and
  boot that disk;
- screenshot the recovery menu, attach a virtual USB disk, choose "Copy all
  writing to USB drive" and assert the files are on that disk;
- type into the editor with QMP `send-key`, `system_reset` after 2 s, boot
  again and assert the text reached `/data/writing`;
- stage the offline update, apply it with sysupdate, make the new slot fail
  three times and assert the previous slot boots, on UEFI **and** BIOS;
- serve `out/release-test/` (payloads at 0.3.2) over HTTP inside QEMU, reject a bad manifest
  signature, then stage the good release through the daemon, call
  `ApplyUpdate` over D-Bus, reboot into 0.3.2 and assert the new slot label;
  `--expect-version` (default 0.3.2) is the version that update must boot
- `secureboot`: boot the image, install it to a blank internal disk and boot the
  installed disk with OVMF's Microsoft keys enrolled and Secure Boot enforcing;
  assert the installer made Carrel the first UEFI boot entry;
- `update-secureboot`: update and forced rollback on that installed disk;
- `release`: flash `out/dist/carrel-<version>.img.xz` onto a fresh virtual
  external drive and choose **Start Carrel** on UEFI, Secure Boot and BIOS;
- `typing-slow-disk`: choose **Start Carrel** on a USB drive throttled to
  12 writes a second, type through autosaves, the naming of a new file and two
  sync rounds, and fail on a main-loop stall over 250 ms or more than 500 ms of
  stalls in all. The shell logs every stall over 50 ms to the journal when
  `/data/writing/.carrel/stall-log` exists, which also works for measuring on
  real hardware.

Screenshots are written to `out/screenshot-*.png`.

## Known limitations

- `/data` is unencrypted ext4, not LUKS2. See
  [spec/01-architecture.md](../spec/01-architecture.md#data-at-rest-issue-120)
  for the issue #120 decision and threat model.
- Secure Boot: the initrd and the entry's `roothash=` are not authenticated
  by Debian's chain (see Secure Boot above). The real release key and the
  tier 1 hardware checks are part of WP10.
- Both boot paths use the ESP kernel and initrds. 0.2.2 and later install a
  new kernel with the update (see "Kernel and updates"); devices older than
  0.2.2 can only be updated to a kernel they already have, and 0.2.1 has no
  kernel transfer, so those two release lines stay on their version.
- The `/etc` overlay is mounted by an early systemd service, after the
  manager has read the unit files from the read-only lower layer. Runtime
  writes to `/etc` persist on data, but early systemd configuration changes
  are only read from the lower layer on the next boot.
- `carrel-online-update-test.service` is a dormant QEMU test hook: it only
  runs when `/data/.carrel/update/test-url` exists, which production never
  creates.
- `carrel-clock-test.service` is another one: it runs `carreld clock --shift`
  in `carreld.service`'s sandbox only when `/data/.carrel/clock-test` exists.
