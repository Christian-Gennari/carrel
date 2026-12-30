# Hardware

Minimum: 64-bit x86 (amd64), 1 GB RAM (2 GB is comfortable), 16 GB storage,
Intel or AMD integrated graphics. The RAM figure comes from virtual computers:
`tests/boot/run.py --memory 1024` boots, writes, syncs, exports and updates.

| Tier | Models | Promise |
|---|---|---|
| 1 | ThinkPad X230, T430, X250, T450, T480, T14 Gen 1 (Intel); Dell Latitude E7450 | First choice. Built for these models. Every release passes the full test in virtual computers (`make test-boot`); laptop results come from the community and are in `docs/hardware.md`. |
| 2 | Other laptops with Intel graphics + Intel Wi-Fi | Community reports in `docs/hardware.md`. |
| Experimental | Intel MacBook Air (2011–2017, Broadcom Wi-Fi) | Mac image (`-mac.img.xz`: GRUB start path, device-scoped `wl` + `mbpfan`); best-effort. |
| 3 | NVIDIA (Optimus), other unsupported Broadcom chips, Chromebooks | Not supported. May work. |

### Intel MacBook Air (2011–2017, experimental)

- **Image:** `carrel-<version>-mac.img.xz`. On MacBookAir4,2 (13-inch, 2011,
  Apple EFI 1.10) the standard image shows the boot menu and then hangs on a
  black screen. The Mac image starts the same kernel through GRUB, without shim,
  systemd-boot and the serial console. Which of those three hangs is not known.
  See "Mac image" in `image/README.md`.
- **How to boot from USB:** Plug in the flashed USB drive, hold **Option (⌥)**
  at power-on, and choose **EFI Boot**.
- **Seen on MacBookAir4,2:** Carrel reaches the editor with the normal graphics
  driver, and Wi-Fi connects. With `nomodeset` the session does not start.
- **Wi-Fi caveat:** 2013–2017 MacBook Airs use the Broadcom BCM4360
  (`14e4:43a0`), which requires Broadcom's proprietary `wl` (`broadcom-sta`)
  module. `wl.ko` is compiled at image-build time against the pinned kernel and
  loaded only for the Broadcom PCI IDs `wl` supports, which include older
  chips than the BCM4360 (the list is in `70-carrel-broadcom-wl.rules`; never on Intel,
  Atheros, Realtek, or `brcmfmac` hardware). `wl` supports WPA2 (not WPA3) and
  is unsigned: 2013–2017 Intel Macs do not use UEFI Secure Boot so it loads
  normally there, while ThinkPads/Dells never load `wl` and keep Secure Boot
  enforcing. Non-Apple PCs that have a `wl`-supported Broadcom card must disable
  Secure Boot for `wl` to load.
- **Extras:** `mbpfan` fan control (started via udev only when `applesmc`
  binds), suspend/resume `wl` reload hook, runtime NetworkManager
  `wifi.powersave = 2` (applied only when `wl` binds), and the `Swedish (Mac)`
  (`se(mac)`) keyboard layout option.

Per-model quirks (kernel parameters, firmware, keyboard maps) live in
`image/quirks/<dmi-product>.conf` and are applied at boot by DMI match.

No release waits for a test on a laptop. A virtual computer covers starting,
installing, updating with rollback, recovery, power cuts, suspend, sync and
every keyboard layout. It cannot cover these, so they are the most useful
reports from a real laptop: cold start and resume time, lid suspend, Wi-Fi
join, battery readout, battery life, brightness keys and special keys.
