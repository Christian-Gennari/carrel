#!/usr/bin/env python3
"""Turn a copy of the Carrel disk image into the Mac image, in place.

Some Intel Macs (seen on MacBookAir4,2, Apple EFI 1.10) show the systemd-boot
menu and then hang on a black screen.  The same kernel and initrds boot there
through GRUB, without shim and without a serial console.  The Mac image uses
that path; the PC image is never touched.

Only the ESP changes:

* ``EFI/BOOT/BOOTX64.EFI`` is a standalone GRUB.  It loads ``/grub/grub.cfg``
  from the partition it was started from, so a USB stick and an installed disk
  (which have the same labels) cannot be mixed up.
* ``grub/grub.cfg`` is the A/B menu BIOS computers already use, without the
  serial console.  Updates and rollback go through ``grubenv`` as on BIOS.
* ``carrel/mac-image`` marks the image: the installer then leaves the
  firmware's boot entries alone, because its usual entry starts shim.

This GRUB is not signed, so the Mac image does not boot with Secure Boot on.
"""

from __future__ import annotations

import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import assemble  # noqa: E402

MARKER = "/carrel/mac-image"
SERIAL_CONSOLE = "console=tty0 console=ttyS0,115200"
# Without the serial console, /dev/console is the screen: keep kernel and
# systemd messages from being drawn over the installer.
MAC_CONSOLE = "console=tty0 quiet loglevel=3 systemd.show_status=false"
SERIAL_TERMINAL = (
    "serial --unit=0 --speed=115200\n"
    "terminal_output serial console\n"
)
MAC_TERMINAL = "terminal_output console\nset gfxpayload=text\n"

# "(device)/EFI/BOOT", where the firmware loaded GRUB from, is in $fw_path in
# Debian's GRUB, which leaves upstream's $cmdpath empty here.  Without either,
# search for the marker.
EMBEDDED_CFG = f"""\
terminal_output console
set carrel_path="$fw_path"
if [ -z "$carrel_path" ]; then set carrel_path="$cmdpath"; fi
regexp --set=1:carrel_dev '^[(]([^)]+)[)]' "$carrel_path"
if [ -n "$carrel_dev" -a -f "($carrel_dev){MARKER}" ]; then
    set root="$carrel_dev"
else
    search --no-floppy --file --set=root {MARKER}
    if [ ! -f /grub/grub.cfg ]; then
        search --no-floppy --label --set=root CARREL-ESP
    fi
fi
configfile /grub/grub.cfg
"""

GRUB_MODULES = (
    "part_gpt part_msdos fat regexp test search search_fs_file normal "
    "configfile loadenv linux echo all_video efi_gop efi_uga"
)


def replace_once_or_more(text: str, old: str, new: str) -> str:
    if old not in text:
        raise SystemExit(f"grub.cfg does not contain {old!r}; update image/mac.py")
    return text.replace(old, new)


def mac_grub_cfg(cfg: str) -> str:
    cfg = replace_once_or_more(cfg, SERIAL_TERMINAL, MAC_TERMINAL)
    cfg = replace_once_or_more(cfg, SERIAL_CONSOLE, MAC_CONSOLE)
    if "ttyS0" in cfg or "serial" in cfg:
        raise SystemExit("the Mac grub.cfg still uses the serial console")
    return cfg


def apply(image: Path) -> None:
    parts = assemble.read_gpt(image)
    esp_part = next(p for p in parts if p["type"] == assemble.ESP_GUID)
    esp = assemble.Esp(image, esp_part["first"] * 512)
    with tempfile.TemporaryDirectory(prefix="carrel-mac-") as tmp:
        work = Path(tmp)
        embedded = work / "embedded.cfg"
        embedded.write_text(EMBEDDED_CFG)
        grub = work / "BOOTX64.EFI"
        subprocess.run(
            [
                "grub-mkstandalone", "-O", "x86_64-efi", "-o", str(grub),
                f"--modules={GRUB_MODULES}",
                "--locales=", "--fonts=", "--themes=",
                f"boot/grub/grub.cfg={embedded}",
            ],
            check=True,
        )
        esp.copy_in(grub, "/EFI/BOOT/BOOTX64.EFI")

        original = work / "grub.cfg.orig"
        esp.copy_out("/grub/grub.cfg", original)
        esp.write(mac_grub_cfg(original.read_text()), "/grub/grub.cfg",
                  work, "grub.cfg")
        esp.write("Carrel Mac image (image/mac.py)\n", MARKER, work, "mac-image")


def main() -> int:
    if len(sys.argv) != 2:
        print("usage: mac.py IMAGE-COPY", file=sys.stderr)
        return 2
    apply(Path(sys.argv[1]))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
