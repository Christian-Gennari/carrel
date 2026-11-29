# Hardware

Minimum: 64-bit x86 (amd64), 4 GB RAM, 16 GB storage, Intel or AMD integrated
graphics.

| Tier | Models | Promise |
|---|---|---|
| 1 | ThinkPad X230, T430, X250, T450, T480, T14 Gen 1 (Intel); Dell Latitude E7450 | Every release is tested on real hardware. |
| 2 | Other laptops with Intel graphics + Intel Wi-Fi | Community reports in `docs/hardware.md`. |
| Experimental | Intel MacBook Air (2013–2017, BCM4360 Wi-Fi) | Included in the standard image (device-scoped `wl` + `mbpfan`); best-effort. |
| 3 | NVIDIA (Optimus), other unsupported Broadcom chips, Chromebooks | Not supported. May work. |

### Intel MacBook Air (2013–2017, experimental)

- **How to boot from USB:** Plug in the flashed USB drive, hold **Option (⌥)**
  at power-on, and choose **EFI Boot**.
- **Wi-Fi caveat:** 2013–2017 MacBook Airs use the Broadcom BCM4360
  (`14e4:43a0`), which requires Broadcom's proprietary `wl` (`broadcom-sta`)
  module. `wl.ko` is compiled at image-build time against the pinned kernel and
  loaded only for explicit `wl`-supported Broadcom PCI IDs (never on Intel,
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

Release checklist on each tier 1 laptop: boot from USB, install, cold boot
time, resume time, lid suspend, Wi-Fi join, sync, power cut test, update +
forced rollback, recovery menu, battery readout, brightness keys, keyboard
layout.
