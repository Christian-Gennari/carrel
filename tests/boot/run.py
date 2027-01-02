#!/usr/bin/env python3
"""Boot and install the Carrel image in QEMU.

Scenarios (all run by `make test-boot`):

  uefi       boot the base image, reach the real editor, screenshot
  bios       same through SeaBIOS + GRUB
  install    boot the base image as a USB stick, install to a blank disk,
             boot the installed disk and screenshot the editor
  install-text  the same without a graphics driver: the installer must fall back
             to its text screens
  recovery   boot the recovery entry, copy the writing to ext4, FAT and exFAT
             USB drives, check the copies, then reset settings and power off
  smart-quotes  switch through every keyboard layout in Settings, type a
             sentence with " and ' using the keys xkbcommon names for that
             layout, and check the saved file has that language's quotes
  powercut   type with QMP sendkey, system_reset, boot again and check that
             the text reached /data/writing
  shutdown-sync  turn "Sync at shutdown" on, pair a server that never answers,
             type, press the power button and check that the text was saved
             before the sync, that the sync was tried and abandoned at its time
             limit (journal), and that power off finished
  palette-power  run Suspend, Restart and Shut down from the Command palette:
             the VM sleeps and wakes, comes back up, then powers off; the text
             typed just before each one is saved, and Sync at shutdown runs
  typing-slow-disk  start Carrel from a USB drive that writes like a slow stick,
             type across autosaves, a new file's naming and two sync rounds
             against a local server, and fail when the shell's stall log shows
             a main-loop stall over 250 ms, or over 500 ms of stalls in all; it
             measures milliseconds, so run it alone on a quiet computer
  update     stage the offline update fixture, apply it with sysupdate, make
             the new slot fail to reach boot-complete three times and assert
             that the previous slot boots
  secureboot boot the image, install it to a blank disk and boot the installed
             disk, all in QEMU with OVMF's Microsoft keys enrolled and Secure
             Boot enforcing (shim -> Debian systemd-boot -> Debian kernel);
             assert the installer made Carrel the first UEFI boot entry
  update-secureboot  update + forced rollback on the Secure Boot install
  mac        turn a copy of the image into the Mac image (image/mac.py) and, on
             UEFI without Secure Boot, boot it unchanged, install it, roll back
             a broken update and boot a good online update through its GRUB.
             QEMU cannot imitate Apple's firmware.
  release-mac  flash the Mac release .img.xz and choose Start Carrel on UEFI
  release    flash the release .img.xz onto a fresh, larger virtual external
             drive and choose Start Carrel on UEFI, UEFI Secure Boot and BIOS
  field      install an older published release (--field-image) and update it to
             out/release/, then to out/release-test/ with another kernel version
  actions    walk the user-facing action inventory (spec/actions.md) via QMP
             keys, checking visible OCR effects and /data files across a reboot
             (pass --swedish to also check å ä ö typing)

Only the Python standard library and the tools in dev/Dockerfile are used.
"""

from __future__ import annotations

import argparse
import contextlib
import hashlib
import http.server
import json
import os
import re
import shutil
import socket
import ssl
import struct
import subprocess
import sys
import tempfile
import threading
import time
import uuid
from datetime import datetime, timedelta, timezone
from pathlib import Path

import pefile

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "image"))
import mac as mac_image  # noqa: E402

OVMF_CODE = "/usr/share/OVMF/OVMF_CODE_4M.fd"
OVMF_VARS = "/usr/share/OVMF/OVMF_VARS_4M.fd"
# Secure Boot enforcing, with the Microsoft keys (and so Debian's shim)
# enrolled.  These need SMM, see Qemu._command.
OVMF_CODE_MS = "/usr/share/OVMF/OVMF_CODE_4M.ms.fd"
OVMF_VARS_MS = "/usr/share/OVMF/OVMF_VARS_4M.ms.fd"

ESP_GUID = "c12a7328-f81f-11d2-ba4b-00a0c93ec93b"
BIOS_BOOT_GUID = "21686148-6449-6e6f-744e-656564454649"
ROOT_GUID = "4f68bce3-e8cd-4db1-96e7-fbcaf984b709"
LINUX_GUID = "0fc63daf-8483-4772-8e79-3d69d8477de4"
VERITY_GUID = "2c7357ed-ebd2-46d9-aec1-23d437ec2bf5"
VERITY_SIG_GUID = "41092b05-9fc8-4523-994f-2def0408b176"
ESP_UUID = "44444444-4444-4444-8444-444444444444"
DATA_UUID = "33333333-3333-4333-8333-333333333333"
ROOT_A_UUID = "11111111-1111-4111-8111-111111111111"
ROOT_B_UUID = "22222222-2222-4222-8222-222222222222"
HASH_A_UUID = "55555555-5555-4555-8555-555555555555"
HASH_B_UUID = "66666666-6666-4666-8666-666666666666"
SIG_A_UUID = "77777777-7777-4777-8777-777777777777"
SIG_B_UUID = "88888888-8888-4888-8888-888888888888"


def tool(name: str) -> str:
    """mkfs/sfdisk live in /usr/sbin, which is not always on PATH."""
    return shutil.which(name) or f"/usr/sbin/{name}"


def grubenv_get(path: Path, key: str) -> str:
    listing = subprocess.run(
        ["grub-editenv", path, "list"],
        check=True, capture_output=True, text=True,
    ).stdout
    for line in listing.splitlines():
        name, _, value = line.partition("=")
        if name == key:
            return value
    return ""

ANSI_RE = re.compile(r"\x1b\[[0-9;?!]*[A-Za-z]|\x1b\][^\x07]*\x07|\x1b[()][A-Za-z0-9]")
# 0.1.0 has no audit=0 on the kernel command line, so audit lines can land in
# the middle of a systemd line and even inside an ANSI escape sequence on the
# serial console.  Removing them (and their newline) lets the split line join
# again before ANSI_RE runs.
AUDIT_RE = re.compile(
    r"\[\s*\d+\.\d+\][^\r\n]*(?:audit:|kauditd_printk_skb)[^\r\n]*(?:\r?\n)?"
)

REPO = Path(__file__).resolve().parents[2]

# Memory of every virtual machine (--memory).
MEMORY_MIB = 2048

KEY = {
    " ": "spc",
    "\n": "ret",
    ".": "dot",
    ",": "comma",
    "-": "minus",
    "/": "slash",
    ":": "shift-semicolon",
    "'": "apostrophe",
}


class BootError(RuntimeError):
    pass


def clean_serial(text: str) -> str:
    return ANSI_RE.sub("", AUDIT_RE.sub("", text))


def run(*args: object, **kwargs: object) -> subprocess.CompletedProcess:
    return subprocess.run([str(a) for a in args], check=True, **kwargs)


# --------------------------------------------------------------------------
# GPT and filesystem helpers


def read_gpt(image: Path) -> list[dict]:
    with image.open("rb") as f:
        f.seek(512)
        header = f.read(92)
        if header[:8] != b"EFI PART":
            raise BootError(f"{image} has no GPT header")
        entry_lba, count, entry_size = struct.unpack_from("<QII", header, 72)
        f.seek(entry_lba * 512)
        entries = []
        for number in range(1, count + 1):
            entry = f.read(entry_size)
            if len(entry) < 128 or entry[:16] == b"\0" * 16:
                continue
            first, last = struct.unpack_from("<QQ", entry, 32)
            entries.append(
                {
                    "number": number,
                    "type": str(uuid.UUID(bytes_le=entry[:16])),
                    "uuid": str(uuid.UUID(bytes_le=entry[16:32])),
                    "first": first,
                    "last": last,
                    "size": (last - first + 1) * 512,
                    "name": entry[56:128].decode("utf-16le").rstrip("\0"),
                }
            )
    return entries


def part_named(parts: list[dict], prefix: str) -> dict:
    for part in parts:
        if part["name"].startswith(prefix):
            return part
    raise BootError(f"no partition named {prefix}*")


def part_typed(parts: list[dict], guid: str) -> dict:
    for part in parts:
        if part["type"] == guid:
            return part
    raise BootError(f"no partition of type {guid}")


def part_by_uuid(parts: list[dict], uuid: str) -> dict:
    for part in parts:
        if part["uuid"] == uuid:
            return part
    raise BootError(f"no partition with UUID {uuid}")


@contextlib.contextmanager
def loop_device(image: Path, part: dict):
    command = [
        "losetup", "-f", "--show",
        "--offset", str(part["first"] * 512),
        "--sizelimit", str(part["size"]),
        str(image),
    ]
    for attempt in range(5):
        # A container's /dev is a copy from its start: a loop device that the
        # host made later has no node there yet.
        free = subprocess.run(["losetup", "-f"], capture_output=True, text=True)
        node = re.search(r"/dev/loop(\d+)", free.stdout + free.stderr)
        if node and not Path(node.group(0)).exists():
            subprocess.run(["mknod", "-m", "660", node.group(0), "b", "7", node.group(1)],
                           check=False)
        result = subprocess.run(command, capture_output=True, text=True)
        if result.returncode == 0:
            break
        # Another test can take the free device first.
        time.sleep(1 + attempt)
    else:
        raise BootError(f"no loop device for {image}: {result.stderr.strip()}")
    dev = result.stdout.strip()
    try:
        yield dev
    finally:
        subprocess.run(["losetup", "-d", dev], check=False)


@contextlib.contextmanager
def mounted(image: Path, part: dict, fstype: str, *, writable: bool = False,
            root: Path | None = None, extra_options: str = ""):
    if root is not None:
        root.mkdir(parents=True, exist_ok=True)
    with loop_device(image, part) as dev:
        mountpoint = Path(tempfile.mkdtemp(prefix="mnt-", dir=root))
        options = "rw" if writable else "ro"
        if extra_options:
            options += f",{extra_options}"
        try:
            run("mount", "-t", fstype, "-o", options, dev, mountpoint)
        except subprocess.CalledProcessError:
            mountpoint.rmdir()
            raise
        try:
            yield mountpoint
        finally:
            result = subprocess.run(["umount", mountpoint], check=False)
            if result.returncode != 0:
                # A library may still hold a mapping; detach it so the next
                # loop device and mount are not poisoned.
                subprocess.run(["umount", "-l", mountpoint], check=False)
            subprocess.run(["rmdir", str(mountpoint)], check=False)


def extract_erofs(image: Path, part: dict, destination: Path) -> None:
    destination.mkdir(parents=True, exist_ok=True)
    with loop_device(image, part) as dev:
        run(
            "fsck.erofs", f"--extract={destination}", "--overwrite",
            "--preserve", dev,
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
        )


def entry_options(entry: Path) -> str:
    """The kernel command line of a Boot Loader Specification Type #1 entry."""
    for line in entry.read_text().splitlines():
        if line.startswith("options"):
            return line.partition(" ")[2].strip()
    return ""


def entry_value(entry: Path, key: str) -> str:
    for line in entry.read_text().splitlines():
        name, _, value = line.partition(" ")
        if name == key:
            return value.strip()
    return ""


def pe_is_signed(binary: Path) -> bool:
    pe = pefile.PE(str(binary), fast_load=True)
    try:
        # IMAGE_DIRECTORY_ENTRY_SECURITY (index 4) holds the Authenticode blob.
        return pe.OPTIONAL_HEADER.DATA_DIRECTORY[4].VirtualAddress != 0
    finally:
        pe.close()


def ocr(path: Path) -> str:
    result = subprocess.run(
        ["tesseract", str(path), "stdout"],
        check=True, capture_output=True, text=True,
    )
    return result.stdout


@contextlib.contextmanager
def serve_directory(directory: Path):
    """Serve a release directory on a free localhost port for QEMU's user net."""
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    proc = subprocess.Popen(
        [sys.executable, "-m", "http.server", str(port), "--bind", "0.0.0.0"],
        cwd=directory,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        deadline = time.monotonic() + 10
        while time.monotonic() < deadline:
            try:
                with socket.create_connection(("127.0.0.1", port), timeout=0.5):
                    break
            except OSError:
                time.sleep(0.1)
        else:
            raise BootError(f"HTTP server for {directory} did not start")
        yield port
    finally:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()


# Filesystem: (MBR partition type, mkfs command, options to read it back).
USB_FILESYSTEMS = {
    "ext4": ("83", ("mkfs.ext4", "-q", "-F"), ""),
    "vfat": ("0c", ("mkfs.vfat",), "utf8"),
    "exfat": ("07", ("mkfs.exfat",), ""),
}


def make_usb_disk(path: Path, fstype: str, size: str = "512M") -> dict:
    """A small raw disk with one partition, for the recovery copy test."""
    kind, mkfs, _ = USB_FILESYSTEMS[fstype]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.unlink(missing_ok=True)
    run("truncate", "-s", size, path)
    run(
        tool("sfdisk"), path,
        input=f"label: dos\nstart=2048, size=1046528, type={kind}\n",
        text=True,
    )
    part = {"first": 2048, "size": 1046528 * 512}
    with loop_device(path, part) as dev:
        run(tool(mkfs[0]), *mkfs[1:], dev, stdout=subprocess.DEVNULL)
    return part


# --------------------------------------------------------------------------
# QMP


class QMP:
    def __init__(self, path: Path, timeout: float = 30.0) -> None:
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.settimeout(10.0)
        deadline = time.monotonic() + timeout
        while True:
            try:
                self.sock.connect(str(path))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if time.monotonic() > deadline:
                    raise BootError(f"timed out waiting for QMP socket {path}")
                time.sleep(0.1)
        self.reader = self.sock.makefile("rb")
        greeting = self._read_message()
        if "QMP" not in greeting:
            raise BootError(f"unexpected QMP greeting: {greeting}")
        self.command("qmp_capabilities")

    def _read_message(self) -> dict:
        while True:
            line = self.reader.readline()
            if not line:
                raise BootError("QMP connection closed")
            msg = json.loads(line)
            if "event" in msg:
                continue
            return msg

    def command(self, name: str, **arguments: object) -> dict:
        payload: dict = {"execute": name}
        if arguments:
            payload["arguments"] = arguments
        self.sock.sendall((json.dumps(payload) + "\n").encode())
        while True:
            msg = self._read_message()
            if "return" in msg:
                return msg["return"]
            if "error" in msg:
                raise BootError(f"{name}: {msg['error'].get('desc', msg['error'])}")

    def close(self) -> None:
        for closeable in (self.reader, self.sock):
            try:
                closeable.close()
            except Exception:
                pass


# --------------------------------------------------------------------------
# One QEMU process


def next_noon_utc() -> str:
    """QEMU's -rtc base for the next 12:00 UTC.

    The default theme is Automatic: a night theme after dark. The screenshot
    checks expect the day theme, so every VM wakes up at noon (the device's
    default time zone is UTC). The next noon, not today's, so the clock is
    never behind the release signatures made just before the test.
    """
    now = datetime.now(timezone.utc)
    noon = now.replace(hour=12, minute=0, second=0, microsecond=0)
    if noon <= now:
        noon += timedelta(days=1)
    return noon.strftime("%Y-%m-%dT%H:%M:%S")


class Qemu:
    def __init__(self, name: str, out: Path, mode: str,
                 disks: list[dict], *, usb: dict | None = None,
                 network: bool = False, secure: bool = False,
                 vars_from: Path | None = None, xhci: bool = False) -> None:
        self.name = name
        # A USB controller with no drive yet, for plug_usb().
        self.xhci = xhci
        self.secure = secure
        self.vars_from = vars_from
        self.out = out
        self.mode = mode
        self.disks = disks
        self.usb = usb
        self.network = network
        self.dir = out / "test" / name
        self.dir.mkdir(parents=True, exist_ok=True)
        self.serial = self.dir / "serial.log"
        self.qmp_path = self.dir / "qmp.sock"
        self.log = self.dir / "qemu.log"
        self.vars = self.dir / "OVMF_VARS.fd"
        self.proc: subprocess.Popen | None = None
        self.qmp: QMP | None = None
        self.pos = 0

    def _command(self) -> list[str]:
        cmd = [
            "qemu-system-x86_64",
            "-name", f"carrel-{self.name}",
            "-machine",
            "q35,accel=kvm:tcg" + (",smm=on" if self.secure else ""),
            "-m", str(MEMORY_MIB),
            "-smp", "2",
            "-display", "none",
            "-vga", "std",
            "-rtc", f"base={next_noon_utc()}",
            "-boot", "order=c,menu=off",
            "-device", "virtio-rng-pci",
            "-serial", f"file:{self.serial}",
            "-monitor", "none",
            "-qmp", f"unix:{self.qmp_path},server=on,wait=off",
        ]
        if self.network:
            # 10.0.2.2 is the host from inside QEMU's user-mode network.
            cmd += [
                "-netdev", "user,id=net0",
                "-device", "virtio-net-pci,netdev=net0",
            ]
        else:
            cmd += ["-nic", "none"]

        if self.mode == "uefi":
            code = OVMF_CODE_MS if self.secure else OVMF_CODE
            template = OVMF_VARS_MS if self.secure else OVMF_VARS
            if not Path(code).exists() or not Path(template).exists():
                raise BootError("OVMF firmware is not installed in the dev container")
            if not self.vars.exists():
                # Start from the NVRAM of an earlier run (the installer's boot
                # entry lives there) or from a clean template.
                source = self.vars_from if self.vars_from is not None else Path(template)
                shutil.copyfile(source, self.vars)
            cmd[cmd.index("-boot"):cmd.index("-boot") + 2] = []
            if self.secure:
                # SMM-protected variable store: Secure Boot cannot be turned
                # off from inside the guest.
                cmd += [
                    "-global", "driver=cfi.pflash01,property=secure,value=on",
                    "-global", "ICH9-LPC.disable_s3=1",
                ]
            cmd += [
                "-drive", f"if=pflash,format=raw,readonly=on,file={code}",
                "-drive", f"if=pflash,format=raw,file={self.vars}",
            ]

        if self.usb is not None or self.xhci:
            cmd += ["-device", "qemu-xhci,id=xhci"]
        if self.usb is not None:
            cmd += [
                "-drive", f"if=none,id=usb,format={self.usb['format']},file={self.usb['path']}",
                "-device", "usb-storage,drive=usb,bootindex=0",
            ]

        for index, disk in enumerate(self.disks):
            ident = f"disk{index}"
            cmd += [
                "-drive", f"if=none,id={ident},format={disk['format']},file={disk['path']}",
                "-device", f"virtio-blk-pci,drive={ident},bootindex={index + 1}",
            ]
        return cmd

    def __enter__(self) -> "Qemu":
        self.qmp_path.unlink(missing_ok=True)
        self.serial.unlink(missing_ok=True)
        self.vars.unlink(missing_ok=True)
        with self.log.open("w") as log:
            self.proc = subprocess.Popen(
                self._command(), stdout=log, stderr=subprocess.STDOUT,
            )
        try:
            self.qmp = QMP(self.qmp_path, timeout=30)
        except BootError:
            self.stop()
            raise
        return self

    def __exit__(self, *exc: object) -> None:
        self.stop()

    def text(self) -> str:
        try:
            return clean_serial(self.serial.read_text(errors="replace"))
        except FileNotFoundError:
            return ""

    def wait(self, pattern: str, timeout: float = 240.0) -> str:
        """Wait for a regex after the last consumed position."""
        deadline = time.monotonic() + timeout
        while True:
            text = self.text()
            match = re.search(pattern, text[self.pos:])
            if match:
                self.pos += match.end()
                return text
            if time.monotonic() > deadline:
                raise BootError(
                    f"[{self.name}] timed out waiting for {pattern!r}\n"
                    f"--- serial tail ---\n{self.serial_tail()}"
                )
            time.sleep(0.4)

    def wait_fresh(self, pattern: str, timeout: float = 240.0) -> str:
        self.pos = len(self.text())
        return self.wait(pattern, timeout)

    def serial_tail(self, lines: int = 120) -> str:
        return "\n".join(self.text().splitlines()[-lines:])

    def key(self, keys: str, hold_ms: int = 60) -> None:
        assert self.qmp is not None
        # QMP's command is send-key (sendkey is the HMP spelling).  A chord
        # such as shift-e is an array of qcodes pressed together.
        qcodes = [{"type": "qcode", "data": part} for part in keys.split("-")]
        self.qmp.command("send-key", keys=qcodes, **{"hold-time": hold_ms})

    def type_text(self, text: str, delay: float = 0.06) -> None:
        for char in text:
            if char.isupper():
                keys = f"shift-{char.lower()}"
            elif char in KEY:
                keys = KEY[char]
            else:
                keys = char
            self.key(keys)
            time.sleep(delay)

    def screenshot(self, path: Path, *, light: bool = True) -> Path:
        # On a busy machine the first frame can arrive late (TCG, shared
        # CPU): retry a dark or empty screen for a while before failing.
        problem = ""
        for attempt in range(20):
            problem = self._screendump(path, light)
            if not problem:
                return path
            time.sleep(3)
        raise BootError(problem)

    def _screendump(self, path: Path, light: bool) -> str:
        assert self.qmp is not None
        path.parent.mkdir(parents=True, exist_ok=True)
        try:
            self.qmp.command("screendump", filename=str(path), format="png")
        except BootError:
            ppm = path.with_suffix(".ppm")
            self.qmp.command("screendump", filename=str(ppm))
            run("convert", ppm, path)
            ppm.unlink(missing_ok=True)
        if not path.exists() or path.stat().st_size < 2048:
            return f"[{self.name}] screenshot looks empty: {path}"
        if shutil.which("identify"):
            values = subprocess.run(
                ["identify", "-format", "%[fx:mean] %[fx:standard_deviation]", str(path)],
                check=True, capture_output=True, text=True,
            ).stdout.split()
            mean, stddev = float(values[0]), float(values[1])
            if light and mean < 0.5:
                return f"[{self.name}] screenshot too dark (mean={mean}); editor missing?"
            if light and stddev < 0.01:
                return f"[{self.name}] screenshot has no contrast (stddev={stddev})"
        return ""

    def plug_usb(self, path: Path, ident: str = "stick") -> None:
        """Hot-plug a raw disk as a USB stick, like a user plugging it in."""
        assert self.qmp is not None and self.xhci
        self.qmp.command("blockdev-add", **{
            "node-name": ident, "driver": "raw",
            "file": {"driver": "file", "filename": str(path)},
        })
        self.qmp.command("device_add", driver="usb-storage", drive=ident,
                         id=ident, bus="xhci.0")

    def unplug_usb(self, ident: str = "stick") -> None:
        """Pull a stick that plug_usb() attached."""
        assert self.qmp is not None
        self.qmp.command("device_del", id=ident)
        time.sleep(2.0)
        self.qmp.command("blockdev-del", **{"node-name": ident})

    def reset(self) -> None:
        assert self.qmp is not None
        self.qmp.command("system_reset")

    def powerdown(self, timeout: float = 90.0) -> None:
        assert self.qmp is not None
        try:
            self.qmp.command("system_powerdown")
        except BootError:
            pass
        deadline = time.monotonic() + timeout
        while self.proc is not None and self.proc.poll() is None:
            if time.monotonic() > deadline:
                self.stop()
                return
            time.sleep(0.5)
        self.qmp is not None and self.qmp.close()
        self.qmp = None

    def stop(self) -> None:
        if self.qmp is not None:
            try:
                self.qmp.command("quit")
            except Exception:
                pass
            self.qmp.close()
            self.qmp = None
        if self.proc is not None:
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
            self.proc = None
        self.qmp_path.unlink(missing_ok=True)


# --------------------------------------------------------------------------
# Offline image checks


def expect(condition: bool, message: str, failures: list[str]) -> None:
    if not condition:
        failures.append(message)


def check_grub_migration(script: Path, current: str, out: Path,
                         failures: list[str]) -> None:
    """grub-kernels turns the menu of 0.2.10 into the menu of a new image."""
    old = (REPO / "tests/boot/fixtures/grub-0.2.10.cfg").read_text()
    kernel = re.search(r"linux /carrel/([^/]+)/vmlinuz", old).group(1)
    boot = out / "test" / "grub-kernels"
    shutil.rmtree(boot, ignore_errors=True)
    files = boot / "carrel" / kernel
    files.mkdir(parents=True)
    (boot / "grub").mkdir()
    for path in (files / "vmlinuz", files / "kernel-modules.initrd",
                 boot / "carrel/initrd", boot / "grub/grubenv"):
        path.write_text("x")
    menu = boot / "grub/grub.cfg"
    menu.write_text(old)
    for _ in range(2):  # the second run changes nothing
        run("sh", script, boot, stdout=subprocess.DEVNULL)
    changed = re.sub(r"(set carrel_[ab]_kernel=).*", r"\1K", menu.read_text())
    expect(changed == re.sub(r"(set carrel_[ab]_kernel=).*", r"\1K", current),
           "grub-kernels does not turn the 0.2.10 menu into the current one", failures)
    expect((files / "initrd").is_file(), "grub-kernels left no per-kernel initrd",
           failures)
    menu.write_text("menuentry x {\n    linux /other\n}\n")
    run("sh", script, boot, stderr=subprocess.DEVNULL)
    expect("/other" in menu.read_text(), "grub-kernels changed an unknown menu", failures)


def check_kernel_check(scripts: Path, out: Path, failures: list[str]) -> None:
    """kernel-check repairs the menu once, or goes back to the other slot."""
    old = (REPO / "tests/boot/fixtures/grub-0.2.10.cfg").read_text()
    old_kernel = re.search(r"linux /carrel/([^/]+)/vmlinuz", old).group(1)
    boot = out / "test" / "kernel-check"
    own = out / "test" / "kernel-check.own"
    cmdline = out / "test" / "kernel-check.cmdline"
    menu, env = boot / "grub/grub.cfg", boot / "grub/grubenv"

    def prepare(*kernels: str) -> None:
        shutil.rmtree(boot, ignore_errors=True)
        (boot / "grub").mkdir(parents=True)
        (boot / "loader/entries").mkdir(parents=True)
        for kernel in kernels:
            (boot / "carrel" / kernel).mkdir(parents=True)
            for name in ("vmlinuz", "initrd", "kernel-modules.initrd"):
                (boot / "carrel" / kernel / name).write_text("x")
        menu.write_text(old)
        run("grub-editenv", env, "create")
        run("grub-editenv", env, "set", "carrel_default=b", "carrel_tries=2")
        for name in ("carrel-a.conf", "carrel-b-9+3.conf"):
            (boot / "loader/entries" / name).write_text("x")
        own.write_text("9.9.9\n")
        cmdline.write_text("roothash=x carrel.slot=b\n")

    def start(running: str) -> None:
        subprocess.run(
            ["sh", str(scripts / "kernel-check")], check=False,
            stderr=subprocess.DEVNULL,
            env=dict(os.environ, CARREL_BOOT=str(boot), CARREL_KERNEL_FILE=str(own),
                     CARREL_RUNNING_KERNEL=running, CARREL_CMDLINE=str(cmdline),
                     CARREL_LIB=str(scripts)))

    prepare(old_kernel, "9.9.9")
    before = env.read_bytes()
    start("9.9.9")
    expect(env.read_bytes() == before and menu.read_text() == old,
           "kernel-check changed a healthy start", failures)
    start(old_kernel)
    expect(grubenv_get(env, "carrel_b_kernel") == "9.9.9"
           and grubenv_get(env, "carrel_default") == "b"
           and grubenv_get(env, "carrel_tries") == "2"
           and "${carrel_b_kernel}" in menu.read_text(),
           "kernel-check did not give slot b its kernel", failures)
    start(old_kernel)  # the repair did not help: no loop
    expect(grubenv_get(env, "carrel_default") == "a"
           and grubenv_get(env, "carrel_tries") == "good",
           "kernel-check did not go back after a failed repair", failures)

    for kernels in ((old_kernel,), (old_kernel, "9.9.9")):
        prepare(*kernels)
        if len(kernels) == 2:  # an incomplete kernel counts as none
            (boot / "carrel/9.9.9/initrd").unlink()
        start(old_kernel)
        expect(grubenv_get(env, "carrel_default") == "a"
               and grubenv_get(env, "carrel_tries") == "good"
               and menu.read_text() == old
               and not (boot / "loader/entries/carrel-b-9+3.conf").exists(),
               "kernel-check did not go back to the old version", failures)


def check_image(image: Path, update_dir: Path, out: Path) -> None:
    parts = read_gpt(image)
    failures: list[str] = []

    esp = part_typed(parts, ESP_GUID)
    bios = part_typed(parts, BIOS_BOOT_GUID)
    roots = sorted(
        (p for p in parts if p["name"].startswith("carrel-root-")),
        key=lambda p: p["first"],
    )
    if len(roots) != 2:
        raise BootError(f"expected two root slots, found {len(roots)}")
    root_a = part_by_uuid(parts, ROOT_A_UUID)
    root_b = part_by_uuid(parts, ROOT_B_UUID)
    verity_a = part_by_uuid(parts, HASH_A_UUID)
    verity_b = part_by_uuid(parts, HASH_B_UUID)
    sig_a = part_by_uuid(parts, SIG_A_UUID)
    sig_b = part_by_uuid(parts, SIG_B_UUID)
    data = part_named(parts, "carrel-data")

    expect(esp["type"] == ESP_GUID, "ESP type is wrong", failures)
    expect(bios["size"] >= 1024 * 1024, "BIOS boot partition is too small", failures)
    expect(root_a["size"] == 2 * 1024**3, "root-a is not 2 GiB", failures)
    expect(root_b["size"] == 2 * 1024**3, "root-b is not 2 GiB", failures)
    expect(verity_a["type"] == VERITY_GUID, "root-a has no verity hash partition", failures)
    expect(verity_b["type"] == VERITY_GUID, "root-b has no verity hash partition", failures)
    expect(verity_a["size"] == 64 * 1024**2, "root-a verity hash is not 64 MiB", failures)
    expect(verity_b["size"] == 64 * 1024**2, "root-b verity hash is not 64 MiB", failures)
    expect(sig_a["type"] == VERITY_SIG_GUID, "root-a has no verity signature partition", failures)
    expect(sig_b["type"] == VERITY_SIG_GUID, "root-b has no verity signature partition", failures)
    expect(sig_a["size"] >= 4096, "root-a verity signature partition is too small", failures)
    expect(sig_b["size"] >= 4096, "root-b verity signature partition is too small", failures)
    expect(data["type"] == LINUX_GUID, "data is not linux-generic", failures)
    expect(data["size"] >= 2 * 1024**3, "data partition is smaller than 2 GiB", failures)
    expect(
        esp["first"] < bios["first"] < root_a["first"] < verity_a["first"]
        < sig_a["first"] < root_b["first"] < verity_b["first"] < sig_b["first"]
        < data["first"],
        "partition order is not ESP, BIOS, root-a, verity-a, sig-a, root-b, "
        "verity-b, sig-b, data",
        failures,
    )

    # ESP: the Secure Boot chain, the A/B boot entries and the recovery entry.
    with mounted(image, esp, "vfat", root=out / "test") as boot:
        work = out / "test" / "esp-check"
        work.mkdir(parents=True, exist_ok=True)
        # Debian's signed binaries, unchanged.  shim is BOOTX64.EFI on
        # removable media and under EFI/carrel for the firmware boot entry;
        # systemd-boot is shim's second stage (grubx64.efi).
        for directory in ("EFI/BOOT", "EFI/carrel"):
            for name in ("grubx64.efi", "mmx64.efi"):
                path = boot / directory / name
                expect(path.is_file() and path.stat().st_size > 50 * 1024,
                       f"ESP is missing {directory}/{name}", failures)
                expect(path.is_file() and pe_is_signed(path),
                       f"{directory}/{name} is not signed", failures)
        shim = boot / "EFI/carrel/shimx64.efi"
        expect(shim.is_file() and shim.stat().st_size > 500 * 1024,
               "ESP is missing EFI/carrel/shimx64.efi", failures)
        expect(shim.is_file() and pe_is_signed(shim), "shim is not signed", failures)
        expect((boot / "EFI/BOOT/BOOTX64.EFI").is_file()
               and (boot / "EFI/BOOT/BOOTX64.EFI").read_bytes() == shim.read_bytes(),
               "EFI/BOOT/BOOTX64.EFI is not shim", failures)
        expect((boot / "EFI/BOOT/grubx64.efi").is_file()
               and (boot / "EFI/BOOT/grubx64.efi").read_bytes()
               == (boot / "EFI/carrel/grubx64.efi").read_bytes(),
               "the removable-media second stage differs from EFI/carrel", failures)
        expect(not any((boot / "EFI/Linux").glob("*.efi")) if (boot / "EFI/Linux").exists()
               else True, "the ESP still has self-signed UKIs", failures)
        for name in ("carrel-a.conf", "carrel-recovery.conf"):
            expect((boot / "loader/entries" / name).is_file(),
                   f"ESP is missing the {name} boot entry", failures)
        loader = (boot / "loader/loader.conf").read_text()
        expect("default carrel-a.conf" in loader, "loader.conf does not default to slot A",
               failures)
        expect("editor no" in loader, "loader.conf does not disable the editor", failures)
        expect("timeout menu-hidden" in loader, "the systemd-boot menu is not hidden",
               failures)
        # The shared initrd: early microcode first (uncompressed), then
        # mkosi's initrd without LVM, Perl, btrfs and networkd, then
        # image/initrd-extra/.
        for initrd in [boot / "carrel/initrd", *boot.glob("carrel/*/initrd")]:
            raw = initrd.read_bytes()
            first = subprocess.run(["cpio", "-it", "--quiet"], input=raw,
                                   capture_output=True).stdout.decode(errors="replace")
            expect(raw.startswith(b"070701")
                   and "kernel/x86/microcode/GenuineIntel.bin" in first
                   and "kernel/x86/microcode/AuthenticAMD.bin" in first,
                   f"{initrd.relative_to(boot)} does not start with microcode", failures)
            # The zstd archive ends where the uncompressed initrd-extra cpio
            # starts; zstd still prints what it decompressed.
            packed = raw[raw.find(b"\x28\xb5\x2f\xfd"):]
            archive = subprocess.run(["zstd", "-dc"], input=packed,
                                     capture_output=True).stdout
            listing = subprocess.run(["cpio", "-it", "--quiet"], input=archive,
                                     capture_output=True).stdout.decode(errors="replace")
            for name in ("usr/lib/systemd/systemd-veritysetup", "usr/bin/udevadm",
                         "usr/lib/x86_64-linux-gnu/libcryptsetup.so.12"):
                expect(name in listing, f"{initrd.relative_to(boot)} lacks {name}", failures)
            for name in ("usr/sbin/lvm", "usr/bin/perl", "usr/bin/btrfs",
                         "usr/lib/systemd/systemd-networkd", "usr/lib/udev/hwdb.bin"):
                expect(name not in listing, f"{initrd.relative_to(boot)} still has {name}",
                       failures)
            expect(initrd.stat().st_size < 50 * 1024 * 1024,
                   f"{initrd.relative_to(boot)} is {initrd.stat().st_size} bytes", failures)
        expect(not (boot / "carrel/microcode.initrd").exists(),
               "the ESP still has the unused microcode.initrd", failures)
        # The modules initrd holds only what opens the root, /boot and /data.
        # A pattern that matches nothing leaves the disks unreachable.
        for modules in boot.glob("carrel/*/kernel-modules.initrd"):
            listing = subprocess.run(
                f"zstd -dc '{modules}' | cpio -it --quiet", shell=True,
                capture_output=True, text=True).stdout
            for name in ("ahci", "nvme", "virtio_blk", "xhci-pci", "ehci-pci",
                         "usb-storage", "uas", "sdhci-pci", "dm-verity", "erofs",
                         "ext4", "vfat", "nls_cp437", "nls_iso8859-1", "autofs4"):
                expect(re.search(rf"/{re.escape(name)}\.ko", listing) is not None,
                       f"{modules.parent.name}/kernel-modules.initrd lacks {name}",
                       failures)
            expect("/firmware/iwlwifi" not in listing and "/drivers/gpu/" not in listing,
                   "kernel-modules.initrd still carries Wi-Fi or graphics", failures)
            expect(modules.stat().st_size < 20 * 1024 * 1024,
                   f"kernel-modules.initrd is {modules.stat().st_size} bytes", failures)
        grub = (boot / "grub/grub.cfg").read_text()
        boot_grub = grub
        expect("set timeout_style=hidden" in grub, "the GRUB menu is not hidden", failures)
        expect("Carrel recovery" in grub, "GRUB menu has no recovery entry", failures)
        expect("carrel_tries" in grub and "save_env --file /grub/grubenv" in grub,
               "GRUB menu has no boot counter", failures)
        expect("$((" not in grub, "GRUB menu uses unsupported arithmetic", failures)
        expect("roothash=${carrel_a_roothash}" in grub,
               "GRUB slot A has no verity root hash", failures)
        expect("roothash=${carrel_b_roothash}" in grub,
               "GRUB slot B has no verity root hash", failures)
        kernels = list((boot / "carrel").glob("*/vmlinuz"))
        expect(bool(kernels), "ESP has no kernel for the boot entries", failures)
        expect(any((kernel.parent / "initrd").is_file() for kernel in kernels),
               "the ESP has no per-kernel initrd for the update transfer", failures)
        # The kernel is Debian's signed kernel: shim verifies it for
        # systemd-boot.
        expect(all(pe_is_signed(kernel) for kernel in kernels),
               "the kernel is not signed", failures)

        entry = boot / "loader/entries/carrel-a.conf"
        cmdline = entry_options(entry)
        expect("roothash=" in cmdline, "slot A entry has no roothash=", failures)
        expect("systemd.verity_root_data=PARTUUID=11111111" in cmdline,
               "slot A entry does not name the verity data partition", failures)
        expect("systemd.verity_root_hash=PARTUUID=55555555" in cmdline,
               "slot A entry does not name the verity hash partition", failures)
        expect(entry_value(entry, "linux").endswith("/vmlinuz"),
               "slot A entry has no kernel", failures)
        grubenv = work / "grubenv"
        shutil.copyfile(boot / "grub/grubenv", grubenv)
        env = subprocess.run(
            ["grub-editenv", grubenv, "list"],
            check=True, capture_output=True, text=True,
        ).stdout
        expect("carrel_a_roothash=" in env and "carrel_b_roothash=" in env,
               "grubenv has no per-slot verity root hashes", failures)

    # Root-A: the real product.
    extracted = out / "test" / "image-check" / "root-a"
    if extracted.exists():
        shutil.rmtree(extracted)
    extracted.parent.mkdir(parents=True, exist_ok=True)
    extract_erofs(image, root_a, extracted)

    def root_file(path: str) -> Path:
        return extracted / path.lstrip("/")

    for binary, minimum in (
        ("/usr/bin/carrel-shell", 500 * 1024),
        ("/usr/bin/carrel-setup", 200 * 1024),
        ("/usr/bin/carreld", 5 * 1024**2),
        ("/usr/bin/pandoc", 1024),
        ("/usr/bin/typst", 1024),
        ("/usr/bin/cage", 1024),
    ):
        path = root_file(binary)
        size = path.stat().st_size if path.exists() else 0
        expect(size >= minimum, f"{binary} is missing or too small ({size} bytes)", failures)
        if path.exists():
            expect(path.read_bytes()[:4] == b"\x7fELF", f"{binary} is not an ELF", failures)

    # The Rust shell links GtkSourceView 5, not the placeholder.
    expect(b"libgtksourceview-5" in root_file("/usr/bin/carrel-shell").read_bytes(),
           "carrel-shell does not link GtkSourceView 5", failures)

    for path in (
        "/usr/lib/systemd/system/carreld.service",
        "/usr/share/dbus-1/system.d/page.nostos.Carrel.Daemon1.conf",
        "/usr/lib/carrel/installer",
        "/usr/lib/carrel/recovery",
        "/usr/lib/carrel/apply-update",
        "/usr/lib/carrel/boot-complete",
        "/usr/lib/carrel/data-init",
        "/usr/lib/carrel/grow-data",
        "/usr/lib/carrel/sysupdate/root.transfer",
        "/usr/lib/carrel/sysupdate/verity.transfer",
        "/usr/lib/carrel/sysupdate/sig.transfer",
        "/usr/lib/carrel/sysupdate/entry-a.transfer",
        "/usr/lib/carrel/sysupdate/entry-b.transfer",
        "/usr/lib/carrel/sysupdate/kernel.transfer",
        "/usr/lib/carrel/repart-grow/50-data.conf",
        "/usr/lib/carrel/update-url",
        "/usr/lib/systemd/import-pubring.gpg",
        "/usr/share/carrel/keys/verity.crt",
        # Time zone data: without it every settings.time_zone falls back.
        "/usr/share/zoneinfo/Europe/Stockholm",
        "/usr/share/zoneinfo/America/New_York",
        "/usr/lib/systemd/system/carrel-online-update-test.service",
        "/usr/lib/carrel/online-update-test",
        "/usr/lib/systemd/system/carrel-clock-test.service",
    ):
        expect(root_file(path).exists(), f"missing {path}", failures)
    # The clock test hook proves what carreld may do only with its sandbox.
    sandbox_keys = ("User", "Group", "NoNewPrivileges", "PrivateTmp", "ProtectHome",
                    "ProtectSystem", "ReadWritePaths", "CapabilityBoundingSet")

    def sandbox(unit: str) -> dict[str, str]:
        lines = root_file(unit).read_text().splitlines()
        return {key: value for key, _, value in (line.partition("=") for line in lines)
                if key in sandbox_keys}

    expect(sandbox("/usr/lib/systemd/system/carreld.service")
           == sandbox("/usr/lib/systemd/system/carrel-clock-test.service"),
           "carrel-clock-test.service does not use carreld.service's sandbox", failures)
    expect(b"timedate1" in root_file("/usr/bin/carreld").read_bytes(),
           "carreld does not call systemd-timedated", failures)
    expect(root_file("/usr/lib/systemd/systemd-timedated").exists(),
           "systemd-timedated is missing", failures)
    wl_modules = list(root_file("/usr/lib/modules").glob("*/updates/wl.ko"))
    check_grub_migration(root_file("/usr/lib/carrel/grub-kernels"), boot_grub, out,
                         failures)
    check_kernel_check(root_file("/usr/lib/carrel"), out, failures)
    own = root_file("/usr/lib/carrel/kernel").read_text().strip()
    expect(own in {path.parent.parent.name for path in wl_modules},
           f"/usr/lib/carrel/kernel names {own}, which has no modules", failures)
    for old in ("6.12.116", "6.12.117"):
        depends = root_file(f"/usr/lib/modules/{old}+deb13-amd64/modules.dep")
        expect(depends.is_file() and "fs/fat/vfat.ko" in depends.read_text(),
               f"no FAT module for the fixed GRUB menu's kernel {old}", failures)
    installer = root_file("/usr/lib/carrel/installer").read_text()
    expect("Start Carrel" in installer and "Install Carrel" in installer,
           "installer menu does not offer Start Carrel / Install Carrel", failures)
    expect("Carrel runs from this drive and saves your writing on it." in installer,
           "installer menu is missing Start Carrel explanation", failures)
    expect("Carrel moves onto this computer and erases its disk." in installer,
           "installer menu is missing Install Carrel explanation", failures)
    expect("USB stick" not in installer and "Try Carrel" not in installer,
           "installer still mentions USB stick or Try Carrel", failures)
    update_url = root_file("/usr/lib/carrel/update-url").read_text().strip()
    expect(update_url.startswith("http"), f"update URL is not a URL: {update_url!r}", failures)
    expect(len(wl_modules) == 1, f"expected one wl.ko, found {wl_modules}", failures)
    for path in (
        "/usr/share/doc/broadcom-sta/copyright",
        "/usr/share/doc/broadcom-sta/README.txt",
        "/etc/modprobe.d/carrel-broadcom-wl.conf",
        "/usr/lib/udev/rules.d/70-carrel-broadcom-wl.rules",
        "/usr/lib/carrel/broadcom-wl-bind",
        "/usr/lib/systemd/system-sleep/50-carrel-broadcom-wl",
        "/etc/systemd/system/mbpfan.service.d/10-carrel-apple-only.conf",
    ):
        expect(root_file(path).exists(), f"image missing {path}", failures)
    expect(root_file("/usr/share/hunspell/en_US.dic").exists(),
           "image missing the en_US spelling dictionary", failures)
    for path in ("/usr/share/hunspell-bdic", "/usr/share/man/man1",
                 "/usr/share/locale/de/LC_MESSAGES"):
        expect(not root_file(path).exists(), f"image still has {path}", failures)
    for wants in (
        "/etc/systemd/system/sysinit.target.wants/mbpfan.service",
        "/etc/systemd/system/multi-user.target.wants/mbpfan.service",
    ):
        expect(not root_file(wants).is_symlink() and not root_file(wants).exists(),
               f"mbpfan.service must be udev-triggered only, not enabled at {wants}", failures)
    modprobe_wl = root_file("/etc/modprobe.d/carrel-broadcom-wl.conf").read_text()
    expect("blacklist wl" in modprobe_wl,
           "image must blacklist wl from wildcard modalias autoload", failures)
    for forbidden in ("/usr/bin/gcc", "/usr/bin/gcc-14", "/usr/sbin/dkms", "/usr/src/broadcom-sta.tar.xz"):
        expect(not root_file(forbidden).exists(),
               f"build-only file leaked into rootfs: {forbidden}", failures)
    expect(root_file("/usr/lib/systemd/import-pubring.gpg").stat().st_size > 100,
           "the update public keyring is empty", failures)

    enabled = root_file("/etc/systemd/system/multi-user.target.wants/carreld.service")
    expect(enabled.is_symlink() or enabled.exists(), "carreld.service is not enabled", failures)

    session = root_file("/etc/systemd/system/carrel-session.service").read_text()
    exec_line = next(
        (line.strip() for line in session.splitlines() if line.startswith("ExecStart=")),
        "",
    )
    expect(
        re.fullmatch(
            r"ExecStart=/usr/bin/cage(?: -[a-z]+)* -- /usr/bin/carrel-shell",
            exec_line,
        ) is not None,
        f"session does not start cage with carrel-shell: {exec_line!r}",
        failures,
    )
    expect(" -s" not in exec_line, "session passes cage -s (VT switching)", failures)
    expect("Restart=always" in session, "session does not restart", failures)
    expect("User=writer" in session, "session does not run as writer", failures)
    # Virtual GPUs (VirtualBox/VMware SVGA) refuse or crash cage's GL renderer;
    # session-env and session-check switch the session to software drawing.
    expect("ExecStartPre=+/usr/lib/carrel/session-env" in session,
           "session does not choose its renderer before start", failures)
    expect("EnvironmentFile=-/run/carrel/session.env" in session,
           "session does not read the renderer choice", failures)
    expect("ExecStopPost=+/usr/lib/carrel/session-check" in session,
           "session does not fall back to software after a renderer failure", failures)
    for helper in (
        "/usr/lib/carrel/session-env",
        "/usr/lib/carrel/session-check",
        "/usr/lib/carrel/keyboard-layout",
        "/usr/bin/loadkeys",
    ):
        path = root_file(helper)
        expect(path.is_file() and path.stat().st_mode & 0o111 != 0,
               f"{helper} is missing or not executable", failures)

    for unit in (
        "getty@.service", "serial-getty@.service", "console-getty.service",
        "autovt@.service", "systemd-networkd.service", "systemd-timesyncd.service",
    ):
        link = root_file(f"/etc/systemd/system/{unit}")
        expect(link.is_symlink() and str(link.readlink()) == "/dev/null",
               f"{unit} is not masked", failures)

    for binary in (
        "/usr/bin/foot", "/usr/bin/xterm", "/usr/bin/alacritty", "/usr/bin/kitty",
        "/usr/bin/gnome-terminal", "/usr/bin/konsole", "/usr/bin/weston-terminal",
    ):
        expect(not root_file(binary).exists(), f"terminal emulator installed: {binary}",
               failures)

    fonts = root_file("/usr/share/fonts")
    names = " ".join(p.name.lower() for p in fonts.rglob("*") if p.is_file()) \
        if fonts.exists() else ""
    expect("sourceserif" in names, "Source Serif 4 is not installed", failures)
    expect("inter" in names, "Inter is not installed", failures)
    expect("jetbrains" in names, "JetBrains Mono is not installed", failures)

    # Spellcheck: libspelling and one dictionary per offered language
    # (shell/src/spell.rs).  Several of the files are relative symlinks.
    expect(any(root_file("/usr/lib/x86_64-linux-gnu").glob("libspelling-1.so.*")),
           "libspelling is not installed", failures)
    for code in ("en_US", "de_DE", "fr_FR", "es_ES", "it_IT", "pt_PT", "nl_NL",
                 "pl_PL", "tr_TR", "sv_SE"):
        for suffix in ("aff", "dic"):
            path = root_file(f"/usr/share/hunspell/{code}.{suffix}")
            expect(path.is_file() and path.stat().st_size > 1000,
                   f"spelling dictionary {code}.{suffix} is missing", failures)

    fstab = root_file("/etc/fstab").read_text()
    expect("PARTUUID=33333333-3333-4333-8333-333333333333 /data" in fstab,
           "fstab does not mount data", failures)
    expect("PARTUUID=44444444-4444-4444-8444-444444444444 /boot" in fstab,
           "fstab does not mount the ESP", failures)

    passwd = root_file("/etc/passwd").read_text()
    expect("writer:x:1000:1000:" in passwd, "writer user is missing", failures)
    writing = root_file("/data/writing")
    expect(writing.is_dir(), "/data/writing is missing", failures)

    oauth = root_file("/usr/share/carrel/oauth.toml")
    if oauth.exists():
        print("image: oauth.toml present", flush=True)
    else:
        print("image: no oauth.toml (built without Google Drive client IDs)", flush=True)

    # Root-B is the same image.  Check the erofs integrity rather than
    # extracting another 1.5 GiB.
    with loop_device(image, root_b) as dev:
        result = subprocess.run(["fsck.erofs", "-d0", dev],
                                capture_output=True, text=True)
        expect(result.returncode == 0, "root-b is not a valid erofs image", failures)

    for name in (
        "payload/carrel-root-0.3.2.raw",
        "payload/carrel-verity-0.3.2.raw",
        "payload/carrel-verity-sig-0.3.2.sig",
        "payload/carrel-b-0.3.2.conf",
        "README",
    ):
        expect((update_dir / name).exists(), f"missing update fixture {name}", failures)

    # Verify the actual verity tree, not just that the partitions exist.
    work = out / "test" / "verity-check"
    work.mkdir(parents=True, exist_ok=True)
    with mounted(image, esp, "vfat", root=out / "test") as boot:
        cmdline = entry_options(boot / "loader/entries/carrel-a.conf")
        root_b_hash = grubenv_get(boot / "grub/grubenv", "carrel_b_roothash")
    match = re.search(r"roothash=([0-9a-f]{64})", cmdline)
    if not match:
        failures.append("cannot read the root hash from the slot A entry")
    else:
        with loop_device(image, root_a) as data_dev, loop_device(image, verity_a) as hash_dev:
            result = subprocess.run(
                [tool("veritysetup"), "verify", data_dev, hash_dev, match.group(1)],
                capture_output=True, text=True,
            )
            expect(result.returncode == 0, "root-a verity verification failed", failures)
        with loop_device(image, root_b) as data_dev, loop_device(image, verity_b) as hash_dev:
            result = subprocess.run(
                [tool("veritysetup"), "verify", data_dev, hash_dev, root_b_hash],
                capture_output=True, text=True,
            )
            expect(result.returncode == 0, "root-b verity verification failed", failures)
        for label, part in (("a", sig_a), ("b", sig_b)):
            with loop_device(image, part) as dev:
                with open(dev, "rb") as signature:
                    text = signature.read(8192)
            expect(b'"rootHash"' in text and b'"signature"' in text,
                   f"verity signature partition {label} is not signed JSON", failures)

    shutil.rmtree(extracted, ignore_errors=True)
    if failures:
        raise BootError("; ".join(failures))
    print("image: offline checks passed", flush=True)


# --------------------------------------------------------------------------
# Runtime checks


def talk(disk: Path, out: Path) -> None:
    """Let the kernel print to the serial port again on this test disk.

    The image boots quietly.  A test that follows a boot which ends before the
    system runs (a broken update) needs the kernel's own first lines.
    """
    with mounted(disk, part_typed(read_gpt(disk), ESP_GUID), "vfat",
                 writable=True, root=out / "test") as boot:
        for path in [*(boot / "loader/entries").glob("*.conf"), boot / "grub/grub.cfg"]:
            path.write_text(path.read_text().replace(mac_image.assemble.QUIET, ""))


def runtime_check(qemu: Qemu) -> None:
    text = qemu.text()
    failures = []
    if qemu.mode == "uefi":
        expect("CARREL-BOOT: firmware=uefi" in text, "this is not a UEFI boot", failures)
        # boot-complete reads the SecureBoot EFI variable the kernel exposes.
        # Without Secure Boot the firmware has no SecureBoot variable at all.
        if qemu.secure:
            expect("CARREL-BOOT: secureboot=1" in text,
                   "the firmware's Secure Boot state is not 1", failures)
        else:
            expect("CARREL-BOOT: secureboot=1" not in text,
                   "Secure Boot is unexpectedly on", failures)
        if qemu.secure:
            expect("secureboot: Secure boot enabled" in text,
                   "the kernel did not report Secure Boot enabled", failures)
            expect("Kernel is locked down from EFI Secure Boot" in text,
                   "the kernel is not locked down by Secure Boot", failures)
    else:
        expect("BOOT_IMAGE=" in text, "BIOS boot did not use GRUB", failures)
        expect("CARREL-BOOT: firmware=bios" in text, "this is not a BIOS boot", failures)

    expect("Failed to insert module" not in text,
           "systemd could not load a kernel module", failures)
    expect(not re.search(r"getty@tty[1-6]\.service", text),
           "a getty started on tty1-6", failures)
    expect("serial-getty@" not in text, "a serial getty started", failures)
    expect("Started systemd-networkd.service" not in text,
           "systemd-networkd started", failures)
    expect("Started systemd-timesyncd.service" not in text,
           "systemd-timesyncd started", failures)
    expect("Kernel panic" not in text, "kernel panic", failures)
    expect(text.count("Started carrel-session.service") == 1,
           "carrel-session started more than once", failures)
    expect("Reached target graphical.target" in text,
           "graphical.target was not reached", failures)
    expect("Started carreld.service" in text, "carreld did not start", failures)
    expect("Finished carrel-rfkill.service" in text, "carrel-rfkill did not run", failures)
    expect("Finished carrel-grow-data.service" in text,
           "carrel-grow-data did not finish", failures)
    expect("CARREL-DATA: /var is on data" in text, "/var is not on data", failures)
    expect("CARREL-DATA: /etc overlay is on data" in text,
           "/etc overlay is not on data", failures)
    expect(re.search(r"CARREL-BOOT: slot [ab] marked good", text) is not None,
           "the running slot was not marked good (boot-complete failed)", failures)
    if failures:
        raise BootError("; ".join(failures))


def boot_to_editor(qemu: Qemu, timeout: float, *, first_run: bool = False) -> None:
    qemu.wait(r"Started carrel-session\.service", timeout)
    # Mark-good is pulled in by graphical.target and ordered after the session,
    # so it logs before the target itself is reached.
    qemu.wait(r"CARREL-BOOT: slot [ab] marked good", timeout)
    qemu.wait(r"Reached target graphical\.target", timeout)
    time.sleep(3)  # let GTK draw the first frame
    if first_run:
        # Language, keyboard, time zone, "Connect sync? Not now": answer each
        # step with Enter, but look at the screen first.  A key sent while the
        # shell is still busy can be lost, and a blind count of four then
        # leaves the device on a first-run step instead of the editor.
        with tempfile.TemporaryDirectory(prefix="first-run-") as scratch:
            shot = Path(scratch) / "screen.png"
            for _ in range(12):
                qemu.screenshot(shot)
                text = ocr(shot)
                if not re.search(
                        r"short answers|Language|Keyboard|Time zone|Connect sync",
                        text):
                    break
                qemu.key("ret")
                time.sleep(1.5)
            else:
                raise BootError("first run did not finish after 12 answers")
        time.sleep(4)
    time.sleep(2)


# --------------------------------------------------------------------------
# Scenarios


def qcow2_overlay(base: Path, path: Path) -> Path:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.unlink(missing_ok=True)
    run("qemu-img", "create", "-q", "-f", "qcow2", "-F", "raw",
        "-b", base.resolve(), path.resolve())
    return path


def scenario_boot(mode: str, image: Path, out: Path, timeout: float,
                  secure: bool = False) -> None:
    label = "secureboot" if secure else mode
    overlay = qcow2_overlay(image, out / "test" / f"boot-{label}" / "disk.qcow2")
    with Qemu(f"boot-{label}", out, mode,
              [{"path": overlay, "format": "qcow2"}], secure=secure) as qemu:
        boot_to_editor(qemu, timeout, first_run=True)
        runtime_check(qemu)
        # Type one line so the screenshot shows the real editor (and proves
        # that QMP keyboard input reaches carrel-shell).
        qemu.type_text("The quiet morning")
        time.sleep(1.5)
        shot = qemu.screenshot(out / f"screenshot-{label}.png")
        # QEMU has no battery.  The old image showed a hard-coded 76 %; the
        # real daemon path must show no percentage at all.
        text = ocr(shot)
        if re.search(r"\d+\s*%", text):
            raise BootError(f"[{label}] bottom line still shows a battery value:\n{text}")
        print(f"{label}: PASS (no battery percentage in screenshot)", flush=True)


def wait_installer(qemu: Qemu, marker: str, timeout: float = 600.0) -> None:
    qemu.wait(rf"CARREL-INSTALLER: {re.escape(marker)}", timeout)


def make_previous_install(previous: Path, target: Path) -> None:
    """An internal disk that already has another Carrel version on it.

    It keeps every PARTUUID (all Carrel disks share them), so the PARTUUID
    links can name either disk.  Its verity trees get a different top-level
    block, as another version's would: its root hashes no longer match the
    external drive's roothash=.  The initrd must start the external drive's
    root, and the live system must mount its /boot and /data.
    """
    run("cp", "--sparse=always", previous, target)
    run("truncate", "-s", "16G", target)
    with target.open("r+b") as disk:
        for part in read_gpt(target):
            if part["uuid"] in (HASH_A_UUID, HASH_B_UUID):
                # Block 0 is the verity superblock, block 1 the top level.
                disk.seek(part["first"] * 512 + 4096)
                byte = disk.read(1)
                disk.seek(-1, 1)
                disk.write(bytes([byte[0] ^ 0xFF]))


def install_with_keys(qemu: Qemu, shots: Path, timeout: float, *,
                      light: bool = True) -> None:
    """From the main menu to a finished installation, with a picture of each step."""
    def shot(step: str) -> None:
        time.sleep(1)
        qemu.screenshot(shots.with_name(f"{shots.name}-{step}.png"), light=light)

    shot("menu")
    qemu.key("down")
    qemu.key("ret")
    wait_installer(qemu, "disk menu", 120)
    shot("disk")
    qemu.key("ret")
    wait_installer(qemu, "erase prompt", 120)
    shot("erase")
    qemu.type_text("ERASE")
    qemu.key("ret")
    wait_installer(qemu, "installing", 120)
    shot("busy")
    wait_installer(qemu, "complete", timeout)
    shot("done")


def scenario_install_text(image: Path, out: Path, timeout: float) -> None:
    """A computer without usable graphics installs with the text screens."""
    base = out / "test" / "install-text"
    base.mkdir(parents=True, exist_ok=True)
    source = base / "usb.img"
    source.unlink(missing_ok=True)
    run("cp", "--sparse=always", image, source)
    with mounted(source, part_typed(read_gpt(source), ESP_GUID), "vfat",
                 writable=True, root=out / "test") as boot:
        cfg = boot / "grub/grub.cfg"
        cfg.write_text(cfg.read_text().replace(
            mac_image.assemble.QUIET,
            mac_image.assemble.QUIET + "modprobe.blacklist=bochs "))
    target = base / "disk.img"
    target.unlink(missing_ok=True)
    run("qemu-img", "create", "-q", "-f", "raw", target, "16G")
    with Qemu("install-text", out, "bios", [{"path": target, "format": "raw"}],
              usb={"path": source, "format": "raw"}) as qemu:
        wait_installer(qemu, "text screens", timeout)
        wait_installer(qemu, "main menu", 60)
        install_with_keys(qemu, out / "screenshot-install-text", timeout, light=False)
        qemu.key("ret")
        wait_installer(qemu, "rebooting", 60)
        qemu.stop()
    data = part_named(read_gpt(target), "carrel-data")
    if data["size"] < 10 * 1024**3:
        raise BootError("the text installer did not grow the data partition")
    source.unlink()
    target.unlink()
    print("install-text: PASS (installed without graphics)", flush=True)


def scenario_install(image: Path, out: Path, timeout: float,
                     secure: bool = False, mac: bool = False,
                     previous: Path | None = None) -> Path:
    label = ("install-mac" if mac
             else "install-secureboot" if secure else "install")
    base = out / "test" / label
    base.mkdir(parents=True, exist_ok=True)
    source = qcow2_overlay(image, base / "usb.qcow2")
    target = base / "disk.img"
    if target.exists():
        target.unlink()
    if previous is None:
        run("qemu-img", "create", "-q", "-f", "raw", target, "16G")
    else:
        make_previous_install(previous, target)

    with Qemu(label, out, "uefi", [{"path": target, "format": "raw"}],
              usb={"path": source, "format": "qcow2"}, secure=secure) as qemu:
        wait_installer(qemu, "main menu", timeout)
        if "CARREL-INSTALLER: graphical screens" not in qemu.text():
            raise BootError("the installer did not start its graphical screens")
        install_with_keys(qemu, out / f"screenshot-{label}", timeout)
        installer_log = qemu.text()
        qemu.stop()

    match = re.search(r"UEFI boot entry Carrel is first \(Boot([0-9A-Fa-f]{4})\)",
                      installer_log)
    # The installer must have made Carrel the first UEFI boot entry: shim on a
    # PC, the standalone GRUB on the Mac image (Apple firmware otherwise starts
    # the disk only from the Option menu).
    if not match:
        raise BootError("the installer did not register a Carrel UEFI boot entry")
    entry = match.group(1).upper()
    if not re.search(rf"BootOrder: {entry}\b", installer_log):
        raise BootError(f"Boot{entry} (Carrel) is not first in BootOrder")
    loader = r"\\EFI\\BOOT\\BOOTX64\.EFI" if mac else r"\\EFI\\carrel\\shimx64\.efi"
    if not re.search(rf"Boot{entry}\* Carrel.*{loader}", installer_log, re.IGNORECASE):
        raise BootError(f"the Carrel boot entry does not point at {loader}")

    # The live system must use the external drive's ESP, also when the
    # internal disk has an older Carrel with the same ESP PARTUUID.  Otherwise
    # the old, mounted ESP is written back over the copy.
    source = re.search(r"CARREL-INSTALLER: external drive boot on /dev/(\w+)", installer_log)
    boot = re.search(r"CARREL-INSTALLER: boot is on /dev/(\w*), data is on /dev/(\w*)",
                     installer_log)
    if not source or not boot or boot.groups() != (source.group(1),) * 2:
        raise BootError("the live system did not mount /boot and /data from the "
                        "external drive")

    parts = read_gpt(target)
    data = part_named(parts, "carrel-data")
    if data["size"] < 10 * 1024**3:
        raise BootError(f"installer did not grow data: {data['size'] // 1024**3} GiB")
    if mac:
        # The PC menu (which the older Carrel had) sets up the serial terminal;
        # the Mac menu never does.  This test's copy has the serial console on
        # the kernel command line only.
        with mounted(target, part_typed(parts, ESP_GUID), "vfat",
                     root=out / "test") as boot:
            env = (boot / "grub/grubenv").read_text(errors="replace")
            if not (boot / "carrel/mac-image").is_file() \
                    or "serial --unit" in (boot / "grub/grub.cfg").read_text() \
                    or not re.search(r"^carrel_a_roothash=[0-9a-f]{64}$", env, re.M):
                raise BootError("the installed Mac ESP is not the Mac image's ESP")

    # Boot the installed disk without the USB stick, with the firmware
    # variables the installer wrote (so the Carrel entry is used).
    installed = ("installed-mac" if mac
                 else "installed-secureboot" if secure else "installed")
    nvram = out / "test" / label / "OVMF_VARS.fd"
    with Qemu(installed, out, "uefi", [{"path": target, "format": "raw"}],
              secure=secure, vars_from=nvram) as qemu:
        boot_to_editor(qemu, timeout, first_run=True)
        runtime_check(qemu)
        qemu.type_text("The quiet morning")
        time.sleep(1.5)
        if mac and "BOOT_IMAGE=" not in qemu.text():
            raise BootError("the installed Mac image did not boot through GRUB")
        qemu.screenshot(out / f"screenshot-{label}.png")
        qemu.powerdown()
    print(f"{label}: PASS", flush=True)
    return target


# Writing seeded for the recovery copy.  ext4 allows all of these names; FAT
# and exFAT reject some characters and ignore case, so the copy renames them.
RECOVERY_PLAIN_NAMES = (
    "Recovery note.md",
    "Anteckning om sjön åäö.md",
    "Chapters/Part one.md",
)
RECOVERY_HARD_NAMES = (
    'What is "truth" <now> | *maybe*.md',
    "Draft?.md",
    "Draft-.md",
    "Time: 12.md",
    "Case.md",
    "case.md",
    "Ideas./Inside.md",
)


def _recovery_copy(disk: Path, usb: Path, out: Path, timeout: float,
                   fstype: str, *, reset: bool) -> None:
    """Boot the recovery menu, copy to the USB drive, optionally reset."""
    name = f"recovery-{fstype}"
    with Qemu(name, out, "uefi", [{"path": disk, "format": "raw"}],
              usb={"path": usb, "format": "raw"}) as qemu:
        qemu.wait(r"CARREL-RECOVERY: menu", timeout)
        if "CARREL-RECOVERY: graphical screens" not in qemu.text():
            raise BootError("recovery did not start its graphical screens")
        time.sleep(2)
        qemu.screenshot(out / f"screenshot-{name}.png")
        if "Started carrel-session.service" in qemu.text():
            raise BootError("the session started while booted into recovery")
        # Menu: Boot previous, Copy writing, Reset settings, Shut down.
        qemu.key("down")
        qemu.key("ret")
        time.sleep(2)  # the drive list
        qemu.key("ret")
        qemu.wait(r"CARREL-RECOVERY: (copied to|copy failed|could not mount)", 180)
        time.sleep(1)
        qemu.screenshot(out / f"screenshot-{name}-copy.png")
        if "CARREL-RECOVERY: copied to" not in qemu.text():
            raise BootError(f"recovery copy to {fstype} failed\n{qemu.serial_tail(30)}")
        if reset:
            qemu.key("ret")  # close the "Writing copied" box
            time.sleep(2)
            qemu.key("down")
            qemu.key("down")
            qemu.key("ret")
            time.sleep(2)
            qemu.screenshot(out / "screenshot-recovery-reset.png")
            qemu.key("ret")  # Yes
            qemu.wait(r"CARREL-RECOVERY: settings reset", 60)
            time.sleep(1)
            qemu.key("ret")  # close the "Settings were reset" box
            time.sleep(2)
            for _ in range(3):
                qemu.key("down")
            qemu.key("ret")  # Shut down, which flushes /data
            qemu.wait(r"CARREL-RECOVERY: shut down", 60)
            qemu.proc.wait(timeout=90)
        qemu.stop()


def _check_recovery_copy(usb: Path, part: dict, out: Path, fstype: str,
                         seeded: dict[str, str]) -> None:
    options = USB_FILESYSTEMS[fstype][2]
    with mounted(usb, part, fstype, root=out / "test",
                 extra_options=options) as root:
        copies = list(root.glob("carrel-writing-*"))
        if len(copies) != 1:
            raise BootError(f"{fstype}: expected one copy folder, found {copies}")
        copy = copies[0]
        found = {
            str(path.relative_to(copy)): path.read_bytes().decode(errors="replace")
            for path in copy.rglob("*") if path.is_file()
        }
    exact = seeded if fstype == "ext4" else {
        name: text for name, text in seeded.items()
        if name in RECOVERY_PLAIN_NAMES
        or name in (".carrel/settings.json", ".carrel/stats.json")
    }
    wrong = [name for name, text in exact.items() if found.get(name) != text]
    if wrong:
        raise BootError(f"{fstype}: missing or changed on the drive: {wrong}; "
                        f"found {sorted(found)}")
    # Renamed files keep their contents and never overwrite each other.
    lost = [name for name, text in seeded.items() if text not in found.values()]
    if lost:
        raise BootError(f"{fstype}: contents lost for {lost}; found {sorted(found)}")


def scenario_recovery(disk: Path, out: Path, timeout: float) -> None:
    parts = read_gpt(disk)
    esp = part_typed(parts, ESP_GUID)
    data = part_named(parts, "carrel-data")
    loader_path = "loader/loader.conf"
    seeded = {
        name: f"{name}\n\nThis must reach the USB drive.\n"
        for name in RECOVERY_PLAIN_NAMES + RECOVERY_HARD_NAMES
    }
    seeded[".carrel/settings.json"] = '{"theme": "dark"}\n'
    seeded[".carrel/stats.json"] = '{"words": 1}\n'
    seeded[".carrel/trash/recovery/Old?.md"] = "A deleted draft.\n"
    with mounted(disk, data, "ext4", writable=True, root=out / "test") as root:
        for name, text in seeded.items():
            path = root / "writing" / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
    filesystems = [
        fstype for fstype, (_, mkfs, _) in USB_FILESYSTEMS.items()
        if Path(tool(mkfs[0])).exists()
    ]
    with mounted(disk, esp, "vfat", writable=True, root=out / "test") as boot:
        loader = boot / loader_path
        original = loader.read_text()
        loader.write_text("default carrel-recovery.conf\ntimeout menu-hidden\neditor no\n")
    failures: list[str] = []
    try:
        for fstype in filesystems:
            usb = out / "test" / "recovery" / f"usb-{fstype}.img"
            part = make_usb_disk(usb, fstype)
            # Reset last: the earlier copies must still see the settings.
            reset = fstype == filesystems[-1]
            try:
                _recovery_copy(disk, usb, out, timeout, fstype, reset=reset)
                _check_recovery_copy(usb, part, out, fstype, seeded)
                print(f"recovery: {fstype} copy ok", flush=True)
            except BootError as exc:
                failures.append(str(exc))
                print(f"recovery: {fstype} FAILED: {exc}", flush=True)
    finally:
        with mounted(disk, esp, "vfat", writable=True, root=out / "test") as boot:
            (boot / loader_path).write_text(original)
    if failures:
        raise BootError("; ".join(failures))

    with mounted(disk, data, "ext4", root=out / "test") as root:
        writing = root / "writing"
        for name in (".carrel/settings.json", ".carrel/stats.json"):
            if (writing / name).exists():
                raise BootError(f"reset settings left {name}")
        for name, text in seeded.items():
            if name in (".carrel/settings.json", ".carrel/stats.json"):
                continue
            path = writing / name
            if not path.is_file() or path.read_text() != text:
                raise BootError(f"reset settings damaged {name}")
    print(f"recovery: PASS (copied to {', '.join(filesystems)}; settings reset)",
          flush=True)


def scenario_powercut(disk: Path, out: Path, timeout: float) -> None:
    with Qemu("powercut", out, "uefi", [{"path": disk, "format": "raw"}]) as qemu:
        # In an "all" run the disk comes from the recovery scenario, which ends
        # with "Reset settings", so this boot can start at First run again.
        boot_to_editor(qemu, timeout, first_run=True)
        qemu.type_text("hello power cut")
        time.sleep(2.5)  # journal fdatasync is at most 1 s behind
        qemu.reset()
        qemu.wait_fresh(r"carrel\.slot=a", timeout)
        qemu.wait(r"Started carrel-session\.service", timeout)
        time.sleep(8)  # replay the journal and autosave after 5 s idle
        qemu.screenshot(out / "screenshot-powercut-recovered.png")
        qemu.powerdown()

    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    found = []
    with mounted(disk, data, "ext4", root=out / "test") as root:
        for path in (root / "writing").rglob("*"):
            if path.is_file():
                found.append(path.read_text(errors="replace"))
    if not any("hello power cut" in text for text in found):
        raise BootError("text did not survive the power cut in /data/writing")
    print("powercut: PASS", flush=True)


def scenario_keyboard(image: Path, out: Path, timeout: float) -> None:
    """Switch Keyboard layout to Swedish in Settings and type å ä ö via QMP."""
    disk = out / "test" / "keyboard" / "disk.img"
    disk.parent.mkdir(parents=True, exist_ok=True)
    disk.unlink(missing_ok=True)
    run("cp", "--sparse=always", "--reflink=auto", image, disk)

    with Qemu("keyboard", out, "uefi", [{"path": disk, "format": "raw"}]) as qemu:
        boot_to_editor(qemu, timeout, first_run=True)
        runtime_check(qemu)
        # Type before changing layout to verify the open document is saved
        # before the session reloads.
        qemu.type_text("Before ")
        time.sleep(0.8)

        # Open Settings (Ctrl+,), jump to Keyboard layout (End, then 5× Up:
        # About, Update, Storage, Time zone, Language, Keyboard), cycle 8
        # steps from US to Swedish, and leave with Esc to reload cage.
        qemu.key("ctrl-comma")
        time.sleep(1.5)
        qemu.key("end")
        time.sleep(0.3)
        for _ in range(5):
            qemu.key("up")
            time.sleep(0.2)
        for _ in range(8):
            qemu.key("right")
            time.sleep(0.2)
        time.sleep(0.5)
        qemu.key("esc")

        # Session restarts cleanly so cage picks up XKB_DEFAULT_LAYOUT=se.
        # systemd stops echoing unit status lines to ttyS0 after boot, so
        # wait until the restarted editor has reopened "Before".
        time.sleep(3)
        with tempfile.TemporaryDirectory(prefix="keyboard-reload-") as scratch:
            shot = Path(scratch) / "screen.png"
            deadline = time.monotonic() + min(timeout, 90.0)
            while True:
                qemu.screenshot(shot)
                text = ocr(shot)
                if "Before" in text and "Settings" not in text:
                    break
                if time.monotonic() > deadline:
                    raise BootError(
                        f"[keyboard] editor did not reopen after reload; OCR:\n{text}"
                    )
                time.sleep(1.5)
        time.sleep(1.5)

        # Physical US keys [ ' ; map to å ä ö under the Swedish XKB layout.
        for key in (
            "bracket_left",
            "apostrophe",
            "semicolon",
            "spc",
            "shift-bracket_left",
            "shift-apostrophe",
            "shift-semicolon",
        ):
            qemu.key(key)
            time.sleep(0.15)
        time.sleep(6)  # autosave flushes after 5 s idle
        qemu.screenshot(out / "screenshot-keyboard-se.png")
        qemu.powerdown()

    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    saved_keyboard = None
    found: list[str] = []
    with mounted(disk, data, "ext4", root=out / "test") as root:
        settings_file = root / "writing" / ".carrel" / "settings.json"
        if settings_file.is_file():
            saved_keyboard = json.loads(settings_file.read_text()).get("keyboard")
        for path in (root / "writing").rglob("*.md"):
            if path.is_file():
                found.append(path.read_text(errors="replace"))
    if saved_keyboard != "se":
        raise BootError(f"expected saved keyboard 'se', got {saved_keyboard!r}")
    if not any("Before " in text and "åäö ÅÄÖ" in text for text in found):
        raise BootError(
            f"Swedish characters åäö ÅÄÖ did not reach /data/writing; found: {found!r}"
        )
    print("keyboard: PASS (Swedish layout produced åäö ÅÄÖ)", flush=True)


def seed_shutdown_sync(disk: Path, url: str, out: Path) -> None:
    """Sync at shutdown on, a paired server, and a wired connection to it."""
    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    with mounted(disk, data, "ext4", writable=True, root=out / "test") as root:
        settings = root / "writing" / ".carrel" / "settings.json"
        settings.parent.mkdir(parents=True, exist_ok=True)
        settings.write_text(json.dumps(
            {"sync_at_shutdown": True, "first_run_complete": True}))
        run("chown", "-R", "1000:1000", root / "writing")
        sync = root / ".carrel" / "sync.toml"
        sync.parent.mkdir(parents=True, exist_ok=True)
        sync.write_text(f'server_url = "{url}"\ntoken = "boot-test"\n')
        sync.chmod(0o600)
        # data/etc is the upper layer of /etc.  The image makes no wired
        # connection by itself (no-auto-default).
        wired = (root / "etc" / "NetworkManager" / "system-connections"
                 / "boot-test.nmconnection")
        wired.parent.mkdir(parents=True, exist_ok=True)
        wired.write_text("[connection]\nid=boot-test\ntype=ethernet\n")
        wired.chmod(0o600)


# --------------------------------------------------------------------------
# Smart quotes on every keyboard layout (issue #106)

# Linux evdev key codes of the main key block and their QMP qcodes.  xkbcommon
# key codes are these plus 8.
EVDEV_QCODE = {
    2: "1", 3: "2", 4: "3", 5: "4", 6: "5", 7: "6", 8: "7", 9: "8", 10: "9",
    11: "0", 12: "minus", 13: "equal",
    16: "q", 17: "w", 18: "e", 19: "r", 20: "t", 21: "y", 22: "u", 23: "i",
    24: "o", 25: "p", 26: "bracket_left", 27: "bracket_right",
    30: "a", 31: "s", 32: "d", 33: "f", 34: "g", 35: "h", 36: "j", 37: "k",
    38: "l", 39: "semicolon", 40: "apostrophe", 41: "grave_accent",
    43: "backslash", 44: "z", 45: "x", 46: "c", 47: "v", 48: "b", 49: "n",
    50: "m", 51: "comma", 52: "dot", 53: "slash", 86: "less",
}
# xkbcommon modifier names and the key that holds them.
MOD_QCODE = {"Shift": "shift", "Mod5": "alt_r", "LevelThree": "alt_r"}

# What each layout's quotes must become (spec/03-ui.md, Smart quotes): the
# opening and closing double quote and the single quotes typed in the
# sentence below.  Written out here rather than read from the Rust table, so
# the test checks the spec, not the code against itself.
QUOTE_SENTENCE = "\"Hi,\" she said, 'fine.' It's ok."
QUOTE_EXPECTED = {
    "english": "“Hi,” she said, ‘fine.’ It’s ok.",
    "swedish": "”Hi,” she said, ’fine.’ It’s ok.",
    "german": "„Hi,“ she said, ‚fine.‘ It’s ok.",
    "guillemets": "«Hi,» she said, ’fine.’ It’s ok.",
    "polish": "„Hi,” she said, ’fine.’ It’s ok.",
}
LAYOUT_QUOTES = {
    "us": "english", "gb": "english", "br": "english", "dk": "english",
    "tr": "english", "se": "swedish", "se(mac)": "swedish", "de": "german",
    "fr": "guillemets", "es": "guillemets", "it": "guillemets",
    "pt": "guillemets", "no": "guillemets", "pl": "polish",
}


def supported_layouts() -> list[str]:
    """The layouts Settings cycles through, in order (shell/src/locale.rs)."""
    source = (REPO / "shell" / "src" / "locale.rs").read_text()
    block = source.split("pub const KEYBOARDS", 1)[1].split("];", 1)[0]
    return re.findall(r'\("([a-z()]+)",', block)


def how_to_type(layout: str, char: str) -> str:
    """The QMP chord that types `char` on `layout`, asked of xkbcommon."""
    name, _, variant = layout.partition("(")
    command = ["xkbcli", "how-to-type", "--layout", name]
    if variant:
        command += ["--variant", variant.rstrip(")")]
    result = subprocess.run(command + [str(ord(char))], check=True,
                            capture_output=True, text=True).stdout
    best: tuple[int, str] | None = None
    for line in result.splitlines():
        match = re.match(r"\s*(\d+)\s+\S+\s+\d+\s+.*?\s+\d+\s+\[(.*)\]\s*$", line)
        if not match:
            continue
        evdev = int(match.group(1)) - 8
        mods = match.group(2).split()
        if evdev not in EVDEV_QCODE or any(m not in MOD_QCODE for m in mods):
            continue
        chord = "-".join([MOD_QCODE[m] for m in mods] + [EVDEV_QCODE[evdev]])
        if best is None or len(mods) < best[0]:
            best = (len(mods), chord)
    if best is None:
        raise BootError(f"xkbcli knows no plain key for {char!r} on {layout}:\n{result}")
    return best[1]


def type_on_layout(qemu: Qemu, layout: str, text: str) -> None:
    """Type `text` with the physical keys that produce it on `layout`."""
    for char in text:
        if char == " ":
            chord = "spc"
        elif char == "\n":
            chord = "ret"
        else:
            chord = how_to_type(layout, char)
        qemu.key(chord)
        time.sleep(0.08)


def scenario_smart_quotes(image: Path, out: Path, timeout: float) -> None:
    """Type quotes on every supported layout and check the saved quotes."""
    layouts = supported_layouts()
    missing = [layout for layout in layouts if layout not in LAYOUT_QUOTES]
    if missing or layouts[0] != "us":
        raise BootError(f"smart-quotes: layouts without an expected style: {missing}")
    # Work out every chord before booting, so a missing key fails fast.
    for layout in layouts:
        for char in set(QUOTE_SENTENCE + "L0123456789") - {" "}:
            how_to_type(layout, char)

    disk = out / "test" / "smart-quotes" / "disk.img"
    disk.parent.mkdir(parents=True, exist_ok=True)
    disk.unlink(missing_ok=True)
    run("cp", "--sparse=always", "--reflink=auto", image, disk)

    with Qemu("smart-quotes", out, "uefi", [{"path": disk, "format": "raw"}]) as qemu:
        boot_to_editor(qemu, timeout, first_run=True)
        runtime_check(qemu)
        qemu.key("ctrl-n")
        time.sleep(1.5)
        for index, layout in enumerate(layouts):
            if index:
                # Settings > Keyboard layout one step on (End, then 5x Up),
                # Esc reloads the session with the new XKB layout.
                qemu.key("ctrl-comma")
                time.sleep(1.5)
                qemu.key("end")
                time.sleep(0.3)
                for _ in range(5):
                    qemu.key("up")
                    time.sleep(0.2)
                qemu.key("right")
                time.sleep(0.5)
                qemu.key("esc")
                time.sleep(3)
                with tempfile.TemporaryDirectory(prefix="quotes-reload-") as scratch:
                    shot = Path(scratch) / "screen.png"
                    deadline = time.monotonic() + min(timeout, 90.0)
                    while True:
                        qemu.screenshot(shot)
                        text = ocr(shot)
                        if "said" in text and "Settings" not in text:
                            break
                        if time.monotonic() > deadline:
                            raise BootError(
                                f"[smart-quotes] editor did not reopen on {layout}; "
                                f"OCR:\n{text}")
                        time.sleep(1.5)
                time.sleep(1.5)
                qemu.key("ctrl-end")
                time.sleep(0.3)
            type_on_layout(qemu, layout, f"L{index} {QUOTE_SENTENCE}\n")
            time.sleep(0.5)
        # Shorter than the 5 s idle save: the shutdown itself must save the
        # last line (carreld keeps logind waiting for the editor).
        time.sleep(1)
        qemu.screenshot(out / "screenshot-smart-quotes.png")
        qemu.powerdown()

    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    texts: list[str] = []
    saved_keyboard = None
    with mounted(disk, data, "ext4", root=out / "test") as root:
        settings_file = root / "writing" / ".carrel" / "settings.json"
        if settings_file.is_file():
            saved_keyboard = json.loads(settings_file.read_text()).get("keyboard")
        for path in (root / "writing").rglob("*.md"):
            if path.is_file() and ".carrel" not in path.parts:
                texts.append(path.read_text(errors="replace"))
    if saved_keyboard != layouts[-1]:
        raise BootError(f"smart-quotes: expected keyboard {layouts[-1]!r}, "
                        f"got {saved_keyboard!r}")
    lines = [line for text in texts for line in text.splitlines()]
    failures = []
    for index, layout in enumerate(layouts):
        want = f"L{index} {QUOTE_EXPECTED[LAYOUT_QUOTES[layout]]}"
        if want not in lines:
            got = [line for line in lines if line.startswith(f"L{index} ")]
            failures.append(f"{layout}: want {want!r}, got {got!r}")
    if failures:
        raise BootError("smart-quotes:\n  " + "\n  ".join(failures))
    print(f"smart-quotes: PASS ({len(layouts)} layouts)", flush=True)


def scenario_shutdown_sync(image: Path, out: Path, timeout: float) -> None:
    disk = out / "test" / "shutdown-sync" / "disk.img"
    disk.parent.mkdir(parents=True, exist_ok=True)
    run("cp", "--sparse=always", image, disk)

    # A listening socket nobody accepts from: TCP connects, TLS never answers.
    with socket.socket() as silent:
        silent.bind(("0.0.0.0", 0))
        silent.listen(8)
        port = silent.getsockname()[1]
        seed_shutdown_sync(disk, f"https://10.0.2.2:{port}", out)
        with Qemu("shutdown-sync", out, "uefi",
                  [{"path": disk, "format": "raw"}], network=True) as qemu:
            boot_to_editor(qemu, timeout)
            time.sleep(10)  # NetworkManager brings the wired link up
            assert qemu.qmp is not None and qemu.proc is not None
            # Power button soon after the last key: the 5 s autosave has not
            # run, so only the flush on PrepareForShutdown can save it in time.
            qemu.type_text("last words")
            time.sleep(1)  # let the shell receive every key
            started = time.monotonic()
            qemu.qmp.command("system_powerdown")
            time.sleep(4)
            qemu.screenshot(out / "screenshot-shutdown-sync.png")
            try:
                qemu.proc.wait(timeout=60)
            except subprocess.TimeoutExpired:
                raise BootError(
                    "power off hung with sync at shutdown on\n"
                    f"--- serial tail ---\n{qemu.serial_tail()}")
            elapsed = time.monotonic() - started

    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    with mounted(disk, data, "ext4", root=out / "test") as root:
        journal = subprocess.run(
            ["journalctl", "--directory", str(root / "var" / "log" / "journal"),
             "--unit", "carreld.service", "--output", "cat", "--no-pager"],
            check=True, capture_output=True, text=True,
        ).stdout
        # The commit carreld makes right before the sync.
        history = root / "writing" / ".carrel" / "history.git"
        before_sync = subprocess.run(
            ["git", "-c", "safe.directory=*", "--git-dir", str(history), "log",
             "--all", "--patch", "--format=%s", "--grep", "before sync"],
            check=True, capture_output=True, text=True,
        ).stdout
    if "last words" not in before_sync:
        raise BootError(
            "the text typed before power off is not in the pre-sync commit:\n"
            + before_sync)
    (out / "test" / "shutdown-sync" / "carreld.log").write_text(journal)
    journal = clean_serial(journal)
    for line in ("sync at shutdown: starting", "sync at shutdown: timed out"):
        if line not in journal:
            raise BootError(
                f"carreld did not log {line!r}\n--- journal ---\n{journal}")
    # The 12 s limit passed, and the rest of the shutdown is quick.
    if elapsed < 12:
        raise BootError(f"power off took {elapsed:.1f} s; it did not wait for the sync")
    print(f"shutdown-sync: PASS (power off took {elapsed:.1f} s)", flush=True)


def scenario_clock(image: Path, out: Path, timeout: float) -> None:
    """carreld, in its own sandbox, moves the clock through systemd-timedated
    (the call a sync makes when the server's Date differs)."""
    disk = out / "test" / "clock" / "disk.img"
    disk.parent.mkdir(parents=True, exist_ok=True)
    run("cp", "--sparse=always", image, disk)
    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    with mounted(disk, data, "ext4", writable=True, root=out / "test") as root:
        marker = root / ".carrel" / "clock-test"
        marker.parent.mkdir(parents=True, exist_ok=True)
        marker.write_text("")
    with Qemu("clock", out, "uefi", [{"path": disk, "format": "raw"}]) as qemu:
        qemu.wait(r"CARREL-TEST-CLOCK: before \d+", timeout)
        text = qemu.wait(r"CARREL-TEST-CLOCK: after \d+", 60)
        tail = qemu.serial_tail()
        qemu.powerdown()
    before = int(re.findall(r"CARREL-TEST-CLOCK: before (\d+)", text)[-1])
    after = int(re.findall(r"CARREL-TEST-CLOCK: after (\d+)", text)[-1])
    if not 3590 <= after - before <= 3700:
        raise BootError(
            f"carreld clock --shift 3600 moved the clock by {after - before} s\n"
            f"--- serial tail ---\n{tail}")
    print(f"clock: PASS (moved {after - before} s)", flush=True)


def palette_run(qemu: Qemu, query: str) -> None:
    """Ctrl+K, a few letters, Enter."""
    qemu.key("ctrl-k")
    time.sleep(1)
    qemu.type_text(query)
    time.sleep(0.5)
    qemu.key("ret")


def wait_status(qemu: Qemu, wanted: str, timeout: float = 90.0) -> None:
    assert qemu.qmp is not None
    deadline = time.monotonic() + timeout
    while True:
        status = qemu.qmp.command("query-status")["status"]
        if status == wanted:
            return
        if time.monotonic() > deadline:
            raise BootError(
                f"[{qemu.name}] VM is {status!r}, not {wanted!r}\n"
                f"--- serial tail ---\n{qemu.serial_tail()}")
        time.sleep(0.5)


def scenario_palette_power(image: Path, out: Path, timeout: float) -> None:
    disk = out / "test" / "palette-power" / "disk.img"
    disk.parent.mkdir(parents=True, exist_ok=True)
    run("cp", "--sparse=always", image, disk)

    # A server that never answers, so Sync at shutdown has something to try.
    with socket.socket() as silent:
        silent.bind(("0.0.0.0", 0))
        silent.listen(8)
        seed_shutdown_sync(disk, f"https://10.0.2.2:{silent.getsockname()[1]}", out)
        with Qemu("palette-power", out, "uefi",
                  [{"path": disk, "format": "raw"}], network=True) as qemu:
            assert qemu.proc is not None
            boot_to_editor(qemu, timeout)
            time.sleep(10)  # NetworkManager brings the wired link up

            # Each action runs well inside the 5 s autosave delay, so only the
            # save the palette makes can have the words on disk in time.
            qemu.type_text("before suspend. ")
            palette_run(qemu, "suspend")
            wait_status(qemu, "suspended")
            time.sleep(3)
            assert qemu.qmp is not None
            qemu.qmp.command("system_wakeup")
            wait_status(qemu, "running")
            time.sleep(8)
            qemu.screenshot(out / "screenshot-palette-resumed.png")

            qemu.type_text("before restart. ")
            qemu.pos = len(qemu.text())
            palette_run(qemu, "restart")
            qemu.wait(r"carrel\.slot=a", timeout)
            boot_to_editor(qemu, timeout)
            time.sleep(10)
            qemu.screenshot(out / "screenshot-palette-restarted.png")

            qemu.type_text("before shut down.")
            palette_run(qemu, "shut down")
            try:
                qemu.proc.wait(timeout=60)
            except subprocess.TimeoutExpired:
                raise BootError(
                    "Shut down from the palette did not power the VM off\n"
                    f"--- serial tail ---\n{qemu.serial_tail()}")
            if qemu.proc.returncode != 0:
                raise BootError(f"QEMU exited with {qemu.proc.returncode}")

    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    with mounted(disk, data, "ext4", root=out / "test") as root:
        journal = subprocess.run(
            ["journalctl", "--directory", str(root / "var" / "log" / "journal"),
             "--unit", "carreld.service", "--output", "cat", "--no-pager"],
            check=True, capture_output=True, text=True,
        ).stdout
        history = root / "writing" / ".carrel" / "history.git"
        commits = {
            reason: subprocess.run(
                ["git", "-c", "safe.directory=*", "--git-dir", str(history), "log",
                 "--all", "--patch", "--format=%s", "--grep", reason],
                check=True, capture_output=True, text=True,
            ).stdout
            for reason in ("before suspend", "before restart", "before shut down")
        }
        saved = [path.read_text(errors="replace")
                 for path in (root / "writing").rglob("*.md")]
    (out / "test" / "palette-power" / "carreld.log").write_text(journal)
    journal = clean_serial(journal)
    wanted = "before suspend. before restart. before shut down."
    if not any(wanted in text for text in saved):
        raise BootError(f"expected {wanted!r} in /data/writing; found: {saved!r}")
    # The commit message is also the typed text, so look at the added lines.
    for reason, patch in commits.items():
        if not re.search(rf"(?m)^\+.*{reason}\.", patch):
            raise BootError(f"no {reason!r} commit with those words:\n{patch}")
    # Once for the restart, once for the shut down; never for the suspend.
    syncs = journal.count("sync at shutdown: starting")
    if syncs != 2:
        raise BootError(
            f"sync at shutdown started {syncs} times, not 2\n--- journal ---\n{journal}")
    print("palette-power: PASS (suspend, restart, shut down)", flush=True)


# --------------------------------------------------------------------------
# Typing on a slow USB drive

# A cheap USB 2.0 stick: writes are slow and few per second, reads are fine.
SLOW_STICK = {"bps": 0, "bps_rd": 20_000_000, "bps_wr": 2_000_000,
              "iops": 0, "iops_rd": 0, "iops_wr": 12}

# The shell logs every main-loop stall over 50 ms, but in QEMU a short one now
# and then is not the shell's: the main thread sleeps in poll() with its 5 ms
# timer due and is woken late (seen at 60 and 160 ms with no CPU time, run
# queue time or page fault for the whole stall).  Waiting for this stick costs
# far more: before #95 the worst stall was 4.3 s and they added up to seconds.
STALL_WORST_MS = 250
STALL_TOTAL_MS = 500


class FakeSyncServer:
    """Enough of spec/02-sync-protocol.md to give carreld real work per round."""

    FILES = 40
    FILE_BYTES = 100_000
    LIBRARY_ITEMS = 1500

    def __init__(self) -> None:
        self.files: dict[str, dict] = {}
        self.seq = 0
        self.rounds = 0
        self.finished = -1
        self.finished_at = 0.0
        self.lock = threading.Lock()
        self.requests: list[str] = []
        for index in range(self.FILES):
            self._change(str(uuid.UUID(int=index + 1)), f"Synced/Part {index}.md")

    def _change(self, file_id: str, path: str) -> None:
        self.seq += 1
        previous = self.files.get(file_id)
        line = f"revision {self.seq} of {path}\n"
        content = line * (self.FILE_BYTES // len(line))
        self.files[file_id] = {
            "path": path, "content": content, "seq": self.seq,
            "rev": previous["rev"] + 1 if previous else 1,
        }

    def _entry(self, file_id: str) -> dict:
        item = self.files[file_id]
        return {"file_id": file_id, "path": item["path"], "rev": item["rev"],
                "hash": hashlib.sha256(item["content"].encode()).hexdigest(),
                "deleted": False, "modified_at": int(time.time())}

    def get(self, path: str) -> tuple[int, dict]:
        route, _, query = path.partition("?")
        since = query.partition("=")[2]
        with self.lock:
            if route == "/files":
                changed = [self._entry(i) for i, f in self.files.items()
                           if f["seq"] > int(since or 0)]
                return 200, {"files": changed, "cursor": str(self.seq)}
            if route.startswith("/files/"):
                file_id = route.rsplit("/", 1)[1]
                entry = self._entry(file_id)
                return 200, {**{k: entry[k] for k in
                                ("file_id", "path", "hash", "rev")},
                             "content": self.files[file_id]["content"]}
            if route == "/library":
                if since == str(self.rounds):
                    # The library is the last thing a sync round asks for.
                    if self.finished != self.rounds:
                        self.finished = self.rounds
                        self.finished_at = time.monotonic()
                    return 200, {"cursor": since}
                items = [{"id": f"item-{n}", "kind": "highlight", "book_id": "b",
                          "text": f"round {self.rounds} quote {n} " * 20}
                         for n in range(self.LIBRARY_ITEMS)]
                return 200, {"books": [{"id": "b", "title": "A book"}],
                             "items": items, "cursor": str(self.rounds)}
        return 404, {"error": "not found"}

    def put(self, path: str, body: dict) -> tuple[int, dict]:
        file_id = path.rsplit("/", 1)[1]
        with self.lock:
            self.seq += 1
            previous = self.files.get(file_id)
            rev = previous["rev"] + 1 if previous else 1
            self.files[file_id] = {"path": body["path"], "content": body["content"],
                                   "seq": self.seq, "rev": rev}
            return 200, {"rev": rev,
                         "hash": hashlib.sha256(body["content"].encode()).hexdigest()}

    def next_round(self) -> None:
        """Change every file, so the next sync pulls and rewrites them all."""
        with self.lock:
            self.rounds += 1
            for file_id, item in list(self.files.items()):
                if item["path"].startswith("Synced/"):
                    self._change(file_id, item["path"])


@contextlib.contextmanager
def fake_sync_server(directory: Path):
    """The fake over HTTPS: yields (server, port, certificate sha256)."""
    key, cert = directory / "server.key", directory / "server.pem"
    run("openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "30",
        "-subj", "/CN=10.0.2.2", "-addext", "subjectAltName=IP:10.0.2.2",
        "-keyout", key, "-out", cert, stderr=subprocess.DEVNULL)
    der = ssl.PEM_cert_to_DER_cert(cert.read_text())
    server = FakeSyncServer()

    class Handler(http.server.BaseHTTPRequestHandler):
        def reply(self, status: int, body: dict) -> None:
            data = json.dumps(body).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(data)))
            self.send_header("Connection", "close")
            self.end_headers()
            self.wfile.write(data)

        def do_GET(self) -> None:
            server.requests.append(f"{time.monotonic():.1f} GET {self.path}")
            self.reply(*server.get(self.path))

        def do_PUT(self) -> None:
            server.requests.append(f"{time.monotonic():.1f} PUT {self.path}")
            body = self.rfile.read(int(self.headers["Content-Length"]))
            self.reply(*server.put(self.path, json.loads(body)))

        def do_DELETE(self) -> None:
            self.reply(200, {"rev": 1})

        def log_message(self, *args: object) -> None:
            pass

    httpd = http.server.ThreadingHTTPServer(("0.0.0.0", 0), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(cert, key)
    httpd.socket = context.wrap_socket(httpd.socket, server_side=True)
    thread = threading.Thread(target=httpd.serve_forever, daemon=True)
    thread.start()
    try:
        yield server, httpd.server_address[1], hashlib.sha256(der).hexdigest()
    finally:
        httpd.shutdown()
        httpd.server_close()


def type_sentence(qemu: Qemu, number: int, pause: float) -> None:
    """A sentence, then a pause long enough to matter to the autosave."""
    qemu.type_text("the quiet morning came slowly over the hill. ", delay=0.08)
    if number % 2:
        qemu.key("ret")
    time.sleep(pause)


def scenario_typing_slow_disk(image: Path, out: Path, timeout: float) -> None:
    base = out / "test" / "typing-slow-disk"
    base.mkdir(parents=True, exist_ok=True)
    usb = base / "usb.img"
    usb.unlink(missing_ok=True)
    run("cp", "--sparse=always", image, usb)
    run("truncate", "-s", "8G", usb)

    with fake_sync_server(base) as (server, port, fingerprint):
        parts = read_gpt(usb)
        data = part_named(parts, "carrel-data")
        seed_shutdown_sync(usb, f"https://10.0.2.2:{port}", out)
        with mounted(usb, data, "ext4", writable=True, root=out / "test") as root:
            # Only the host is reachable: the update check that ends a sync
            # round must not depend on the internet or download a release.
            (root / "etc" / "NetworkManager" / "system-connections"
             / "boot-test.nmconnection").write_text(
                "[connection]\nid=boot-test\ntype=ethernet\n"
                "[ipv4]\nmethod=manual\naddress1=10.0.2.15/24\n"
                "[ipv6]\nmethod=disabled\n")
            carrel = root / "writing" / ".carrel"
            (carrel / "settings.json").write_text(
                json.dumps({"first_run_complete": True}))
            (carrel / "stall-log").write_text("")
            run("chown", "-R", "1000:1000", root / "writing")
            with (root / ".carrel" / "sync.toml").open("a") as sync:
                sync.write(f'cert_sha256 = "{fingerprint}"\n')

        with Qemu("typing-slow-disk", out, "uefi", [], network=True,
                  usb={"path": usb, "format": "raw"}) as qemu:
            wait_installer(qemu, "main menu", timeout)
            time.sleep(2)
            qemu.key("ret")  # Start Carrel
            wait_installer(qemu, "start selected", 60)
            boot_to_editor(qemu, timeout)
            time.sleep(15)  # let start-up work and the wired link finish
            assert qemu.qmp is not None
            qemu.qmp.command("block_set_io_throttle", device="usb", **SLOW_STICK)

            # Sync off: a new file (named from its first line) and autosaves.
            qemu.key("ctrl-n")
            time.sleep(2)
            qemu.type_text("a slow stick", delay=0.08)
            qemu.key("ret")
            time.sleep(3)
            sentences = 0
            unfinished = 0
            for _ in range(8):
                type_sentence(qemu, sentences, 6.0)
                sentences += 1
            qemu.screenshot(out / "screenshot-typing-slow-disk.png")

            # Typing while sync rounds run.
            for round_number in (1, 2):
                server.next_round()
                qemu.key("ctrl-shift-s")
                time.sleep(2)
                qemu.screenshot(out / f"screenshot-typing-slow-disk-round{round_number}.png")
                qemu.key("esc")
                time.sleep(1)
                # Type for as long as the round runs, and a little after.
                started = sentences
                # carreld still writes what it fetched for a while after the
                # last request: keep typing, and start no second round early.
                while (server.finished < server.rounds
                       or time.monotonic() - server.finished_at < 30
                       or sentences - started < 4):
                    if sentences - started >= 40:
                        unfinished += 1
                        qemu.screenshot(out / "screenshot-typing-slow-disk-stuck.png")
                        break
                    type_sentence(qemu, sentences, 3.0)
                    sentences += 1
            qemu.screenshot(out / "screenshot-typing-slow-disk-sync.png")

            qemu.qmp.command("block_set_io_throttle", device="usb",
                             **dict.fromkeys(SLOW_STICK, 0))
            time.sleep(15)
            qemu.powerdown()
        (base / "requests.log").write_text("\n".join(server.requests))

    # The first boot grew the data partition to fill the drive.
    data = part_named(read_gpt(usb), "carrel-data")
    with mounted(usb, data, "ext4", root=out / "test") as root:
        journal = subprocess.run(
            ["journalctl", "--directory", str(root / "var" / "log" / "journal"),
             "--output", "cat", "--no-pager"],
            check=True, capture_output=True, text=True,
        ).stdout
        written = "".join(p.read_text(errors="replace")
                          for p in (root / "writing").glob("*.md"))
    (base / "journal.log").write_text(journal)
    lines = clean_serial(journal).splitlines()
    if "carrel-stall: typing" not in lines:
        raise BootError("the shell logged no typing; the stall log did not run")
    after = lines[lines.index("carrel-stall: typing"):]
    # At shutdown the shell saves the file before anything else, on purpose.
    if "Powering off..." in after:
        after = after[:after.index("Powering off...")]
    stalls: list[int] = []
    phases: dict[str, list[int]] = {"sync off": [], "during sync": []}
    phase = "sync off"
    for line in after:
        if line == "carrel-stall: sync syncing":
            phase = "during sync"
        elif line.startswith("carrel-stall: sync "):
            phase = "sync off"
        elif match := re.fullmatch(r"carrel-stall: (\d+) ms", line):
            stalls.append(int(match.group(1)))
            phases[phase].append(int(match.group(1)))
    synced = sum("sync finished" in line for line in lines)
    typed = written.count("quiet morning")
    print(f"typing-slow-disk: {synced} sync rounds finished; "
          f"{typed} of {sentences} sentences on disk", flush=True)
    for name, found in phases.items():
        print(f"  {name}: {len(found)} stalls over 50 ms, worst "
              f"{max(found, default=0)} ms, total {sum(found)} ms: {found}",
              flush=True)
    if unfinished:
        raise BootError(f"{unfinished} sync round(s) did not finish in time")
    if synced < 2:
        raise BootError(f"expected two finished sync rounds, saw {synced}")
    if typed != sentences:
        raise BootError(f"expected {sentences} typed sentences on disk, found {typed}")
    if max(stalls, default=0) > STALL_WORST_MS or sum(stalls) > STALL_TOTAL_MS:
        raise BootError(f"the main loop stalled while typing: {stalls}")
    usb.unlink(missing_ok=True)
    print("typing-slow-disk: PASS", flush=True)


def stage_update(disk: Path, update_dir: Path, out: Path) -> None:
    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    with mounted(disk, data, "ext4", writable=True, root=out / "test") as root:
        payload = root / ".carrel" / "update" / "payload"
        payload.mkdir(parents=True, exist_ok=True)
        for source in sorted((update_dir / "payload").iterdir()):
            destination = payload / source.name
            if destination.exists():
                destination.unlink()
            run("cp", "--sparse=always", source, destination)
            if destination.suffix == ".conf":
                destination.write_text(
                    destination.read_text().replace(mac_image.assemble.QUIET, ""))
    talk(disk, out)


def clear_update(disk: Path, out: Path) -> None:
    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    with mounted(disk, data, "ext4", writable=True, root=out / "test") as root:
        shutil.rmtree(root / ".carrel" / "update", ignore_errors=True)


def prepare_online_update(disk: Path, url: str, out: Path) -> None:
    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    with mounted(disk, data, "ext4", writable=True, root=out / "test") as root:
        update = root / ".carrel" / "update"
        shutil.rmtree(update, ignore_errors=True)
        update.mkdir(parents=True)
        (update / "test-url").write_text(url + "\n")


def root_version(disk: Path, slot: str, out: Path) -> str:
    parts = read_gpt(disk)
    root_part = part_by_uuid(parts, ROOT_A_UUID if slot == "a" else ROOT_B_UUID)
    destination = out / "test" / f"root-{slot}-version"
    shutil.rmtree(destination, ignore_errors=True)
    extract_erofs(disk, root_part, destination)
    try:
        release = (destination / "usr/lib/os-release").read_text()
    finally:
        shutil.rmtree(destination, ignore_errors=True)
    # VERSION_ID is Debian's in a flashed image; update payloads write both.
    match = re.search(r"^IMAGE_VERSION=[\"']?([^\"'\n]+)[\"']?$", release, re.MULTILINE)
    return match.group(1) if match else ""


def slot_digest(disk: Path, slot: str) -> str:
    """One checksum over the root, verity and signature partitions of a slot."""
    uuids = {"a": (ROOT_A_UUID, HASH_A_UUID, SIG_A_UUID),
             "b": (ROOT_B_UUID, HASH_B_UUID, SIG_B_UUID)}[slot]
    parts, digest = read_gpt(disk), hashlib.sha256()
    with disk.open("rb") as image:
        for uuid in uuids:
            part = part_by_uuid(parts, uuid)
            image.seek(part["first"] * 512)
            left = part["size"]
            while left:
                block = image.read(min(left, 4 * 1024**2))
                digest.update(block)
                left -= len(block)
    return digest.hexdigest()


def label_slot(disk: Path, slot: str, version: str) -> None:
    """Give a slot's three partitions another version, as the updater sees it."""
    parts = read_gpt(disk)
    for uuid, name in (
        ({"a": ROOT_A_UUID, "b": ROOT_B_UUID}[slot], "carrel-root"),
        ({"a": HASH_A_UUID, "b": HASH_B_UUID}[slot], "carrel-verity"),
        ({"a": SIG_A_UUID, "b": SIG_B_UUID}[slot], "carrel-verity-sig"),
    ):
        number = part_by_uuid(parts, uuid)["number"]
        run("sfdisk", "--quiet", "--part-label", disk, number, f"{name}-{version}")


def scenario_online_update(disk: Path, release_dir: Path, out: Path,
                           timeout: float, expect_version: str = "0.3.2") -> None:
    if not (release_dir / "SHA256SUMS.gpg").is_file():
        raise BootError(f"no signed release in {release_dir}; run make release")

    bad_release = out / "test" / "bad-release"
    shutil.rmtree(bad_release, ignore_errors=True)
    shutil.copytree(release_dir, bad_release)
    signature = bad_release / "SHA256SUMS.gpg"
    signature.write_bytes(b"this is not a valid signature\n")

    with serve_directory(release_dir) as good_port:
        with serve_directory(bad_release) as bad_port:
            # Bad signature: the daemon must reject it and stay on slot A.
            prepare_online_update(disk, f"http://10.0.2.2:{bad_port}/", out)
            with Qemu("online-bad", out, "uefi",
                      [{"path": disk, "format": "raw"}], network=True) as qemu:
                qemu.wait(r"CARREL-TEST-UPDATE: rejected", timeout)
                qemu.wait(r"Started carrel-session\.service", timeout)
                if "CARREL-TEST-UPDATE: applying" in qemu.text():
                    raise BootError("a bad update signature was applied")
                if "carrel.slot=b" in qemu.text():
                    raise BootError("a bad update signature switched the boot slot")
                time.sleep(5)
                qemu.screenshot(out / "screenshot-online-bad-signature.png")
                qemu.powerdown()

            # The writer went back to slot A, and slot B holds a newer version
            # and a newer kernel: the update must still replace slot B, never
            # the version and the kernel that run.
            running = root_version(disk, "a", out)
            kernel = re.search(r"(?m)^KERNEL_VERSION=[\"']?([^\"'\s]+)",
                               (REPO / "image/kernel.env").read_text()).group(1)
            label_slot(disk, "b", running + ".5")
            esp = part_typed(read_gpt(disk), ESP_GUID)
            with mounted(disk, esp, "vfat", writable=True, root=out / "test") as boot:
                (boot / "carrel" / "6.12.500+deb13-amd64").mkdir(exist_ok=True)
            before = slot_digest(disk, "a")

            # Good signature: stage, ApplyUpdate through D-Bus, reboot into B.
            prepare_online_update(disk, f"http://10.0.2.2:{good_port}/", out)
            with Qemu("online-good", out, "uefi",
                      [{"path": disk, "format": "raw"}], network=True) as qemu:
                qemu.wait(r"CARREL-TEST-UPDATE: ready", timeout)
                qemu.wait(r"CARREL-TEST-UPDATE: applying", timeout)
                qemu.wait(r"carrel\.slot=b", timeout)
                qemu.wait(r"Started carrel-session\.service", timeout)
                qemu.wait(r"CARREL-BOOT: slot b marked good", timeout)
                time.sleep(5)
                qemu.screenshot(out / "screenshot-online-update.png")
                qemu.powerdown()

    if slot_digest(disk, "a") != before:
        raise BootError("the update wrote over the running slot A")
    with mounted(disk, esp, "vfat", root=out / "test") as boot:
        if not (boot / "carrel" / kernel / "vmlinuz").is_file():
            raise BootError(f"the update removed the running kernel {kernel}")
    version = root_version(disk, "b", out)
    if version != expect_version:
        raise BootError(f"online update booted slot B but its version is {version!r}")
    parts = read_gpt(disk)
    label = part_by_uuid(parts, ROOT_B_UUID)["name"]
    if expect_version not in label:
        raise BootError(f"online update did not relabel slot B: {label}")
    print(f"online: PASS (bad signature rejected, good update booted {expect_version})",
          flush=True)


def scenario_update(disk: Path, update_dir: Path, out: Path, timeout: float,
                    mode: str, secure: bool = False, mac: bool = False) -> None:
    label = "mac" if mac else "secureboot" if secure else mode
    overlay = qcow2_overlay(disk, out / "test" / f"update-{label}" / "disk.qcow2")
    with Qemu(f"update-{label}", out, mode,
              [{"path": overlay, "format": "qcow2"}], secure=secure) as qemu:
        qemu.wait(r"CARREL-UPDATE: applying", timeout)
        qemu.wait(r"CARREL-UPDATE: .*applied", timeout)

        # The update rebooted into slot B.  Slot B masks the session and has
        # a failing unit, so boot-complete is never reached.  After the third
        # boot the OS removes the exhausted entry and reboots into A.
        for attempt in range(1, 4):
            qemu.wait(r"carrel\.slot=b", timeout)
            print(f"update-{label}: slot B attempt {attempt}", flush=True)
            time.sleep(12)
            if attempt < 3:
                qemu.pos = len(qemu.text())
                qemu.reset()
        if mode == "bios" or mac:
            # GRUB decrements to 0 on the third B attempt; the *next* boot
            # sees 0 and selects A.
            qemu.reset()

        qemu.wait(r"carrel\.slot=a", timeout)
        qemu.wait(r"Started carrel-session\.service", timeout)
        qemu.wait(r"CARREL-BOOT: slot a marked good", timeout)
        time.sleep(5)
        qemu.screenshot(out / f"screenshot-update-rollback-{label}.png")
        if secure:
            if "CARREL-BOOT: secureboot=1" not in qemu.text():
                raise BootError("the update/rollback boots did not run with Secure Boot")
            if "secureboot: Secure boot disabled" in qemu.text():
                raise BootError("Secure Boot was off during the update/rollback boots")
        qemu.powerdown()
    print(f"update-{label}: PASS", flush=True)


def flash_release(archive: Path, out: Path) -> Path:
    """Decompress a release .img.xz onto a fresh virtual external drive.

    The drive is larger than the image, like a real external drive: the image
    is written to its start with dd, as the README tells users to do.
    """
    usb = out / "test" / "release" / "usb.img"
    usb.parent.mkdir(parents=True, exist_ok=True)
    usb.unlink(missing_ok=True)
    run("truncate", "-s", "16G", usb)
    with subprocess.Popen(["xz", "-dc", str(archive)], stdout=subprocess.PIPE) as xz:
        run("dd", f"of={usb}", "bs=4M", "conv=notrunc", "status=none", stdin=xz.stdout)
        xz.stdout.close()
        if xz.wait() != 0:
            raise BootError(f"xz could not decompress {archive}")
    return usb


def mac_editor_check(qemu: Qemu, shot: Path, timeout: float) -> None:
    """Wait for the session of an unchanged Mac image.

    It has no serial console, so only Carrel's own log lines reach the serial
    port.  The screenshot check fails when the screen stays dark.
    """
    qemu.wait(r"CARREL-BOOT: slot a marked good", timeout)
    time.sleep(8)
    qemu.screenshot(shot)
    if "Linux version" in qemu.text():
        raise BootError(f"[{qemu.name}] the Mac image still uses the serial console")


def scenario_mac(image: Path, update_dir: Path, release_dir: Path, out: Path,
                 timeout: float, expect_version: str) -> None:
    base = out / "test" / "mac"
    base.mkdir(parents=True, exist_ok=True)
    copy = base / "carrel-mac.img"
    copy.unlink(missing_ok=True)
    run("cp", "--sparse=always", image, copy)
    mac_image.apply(copy)
    esp = part_typed(read_gpt(copy), ESP_GUID)

    failures: list[str] = []
    with mounted(copy, esp, "vfat", root=out / "test") as boot:
        expect(not pe_is_signed(boot / "EFI/BOOT/BOOTX64.EFI"),
               "the Mac image's BOOTX64.EFI is not the standalone GRUB", failures)
        expect((boot / "carrel/mac-image").is_file(),
               "the Mac image has no marker", failures)
        expect("ttyS0" not in (boot / "grub/grub.cfg").read_text(),
               "the Mac GRUB menu uses the serial console", failures)
    if failures:
        raise BootError("; ".join(failures))

    # The unchanged image.  The first disk is a decoy with the same marker but
    # no menu: GRUB must use the partition it was started from.
    decoy = base / "decoy.img"
    decoy.unlink(missing_ok=True)
    run("truncate", "-s", "64M", decoy)
    run("mkfs.vfat", "-n", "CARREL-ESP", decoy, stdout=subprocess.DEVNULL)
    run("mmd", "-i", decoy, "::/carrel")
    marker = base / "mac-image"
    marker.write_text("decoy\n")
    run("mcopy", "-i", decoy, marker, "::/carrel/mac-image")
    overlay = qcow2_overlay(copy, base / "boot.qcow2")
    with Qemu("boot-mac", out, "uefi",
              [{"path": decoy, "format": "raw"},
               {"path": overlay, "format": "qcow2"}]) as qemu:
        mac_editor_check(qemu, out / "screenshot-mac.png", timeout)
        qemu.powerdown()
    overlay.unlink()
    print("boot-mac: PASS (unchanged image, decoy disk ignored)", flush=True)

    # The other checks read kernel and systemd messages, so give this test
    # copy its serial console back.
    with mounted(copy, esp, "vfat", writable=True, root=out / "test") as boot:
        cfg = boot / "grub/grub.cfg"
        cfg.write_text(cfg.read_text().replace(
            mac_image.MAC_CONSOLE, mac_image.SERIAL_CONSOLE))
    # Install over an older Carrel (the PC image, with its serial-console
    # menu), as on the MacBook Air that showed "Invalid root digest".
    installed = scenario_install(copy, out, timeout, mac=True, previous=image)
    stage_update(installed, update_dir, out)
    scenario_update(installed, update_dir, out, timeout, "uefi", mac=True)
    clear_update(installed, out)
    scenario_online_update(installed, release_dir, out, timeout, expect_version)
    copy.unlink()
    print("mac: PASS", flush=True)


def scenario_release_mac(archive: Path, out: Path, timeout: float) -> None:
    """Start Carrel from the flashed, unchanged Mac release image."""
    usb = flash_release(archive, out)
    with Qemu("release-mac", out, "uefi", [],
              usb={"path": usb, "format": "raw"}) as qemu:
        wait_installer(qemu, "main menu", timeout)
        time.sleep(2)
        qemu.screenshot(out / "screenshot-release-mac-menu.png", light=False)
        qemu.key("ret")
        wait_installer(qemu, "start selected", 60)
        mac_editor_check(qemu, out / "screenshot-release-mac.png", timeout)
        qemu.powerdown()
    data = part_named(read_gpt(usb), "carrel-data")
    if data["size"] < 10 * 1024**3:
        raise BootError("[release-mac] the data partition did not grow")
    usb.unlink()
    print("release-mac: PASS (flashed image, Start Carrel)", flush=True)


def field_boot(name: str, disk: Path, directory: Path, out: Path, mode: str,
               timeout: float, last: str) -> str:
    """Update ``disk`` online from ``directory`` and return the serial log.

    ``last`` is the line that the boot after the update must write.
    """
    with serve_directory(directory) as port:
        prepare_online_update(disk, f"http://10.0.2.2:{port}/", out)
        with Qemu(name, out, mode, [{"path": disk, "format": "raw"}],
                  network=True) as qemu:
            qemu.wait(r"CARREL-TEST-UPDATE: applying", timeout)
            qemu.wait(r"CARREL-UPDATE: update to slot [ab] applied", timeout)
            qemu.wait(last, timeout)
            time.sleep(5)
            # The editor: a root without its graphics modules stays dark.
            qemu.screenshot(out / f"screenshot-{name}.png")
            text = qemu.text()
            qemu.powerdown()
    return text


FIELD_SETTINGS = {"first_run_complete": True, "font_size": 24, "daily_goal": 750}
FIELD_TEXT = "# The lake\n\nA page from before the update.\n"


def seed_field_writer(disk: Path, out: Path) -> None:
    data = part_named(read_gpt(disk), "carrel-data")
    with mounted(disk, data, "ext4", writable=True, root=out / "test") as root:
        carrel = root / "writing" / ".carrel"
        carrel.mkdir(parents=True, exist_ok=True)
        (carrel / "settings.json").write_text(json.dumps(FIELD_SETTINGS))
        (root / "writing" / "lake.md").write_text(FIELD_TEXT)
        run("chown", "-R", "1000:1000", root / "writing")


def check_field_writer(name: str, disk: Path, out: Path) -> None:
    data = part_named(read_gpt(disk), "carrel-data")
    with mounted(disk, data, "ext4", root=out / "test") as root:
        settings = json.loads((root / "writing/.carrel/settings.json").read_text())
        text = (root / "writing/lake.md").read_text()
    for key, value in FIELD_SETTINGS.items():
        if settings.get(key) != value:
            raise BootError(f"[{name}] the update changed {key}: {settings.get(key)}")
    if text != FIELD_TEXT:
        raise BootError(f"[{name}] the update changed the writing: {text!r}")


def scenario_field(archive: Path, release_dir: Path, next_dir: Path, out: Path,
                   timeout: float) -> None:
    """Update a published, older Carrel to this release, then to the next one.

    The next one (make release-test) has another kernel directory.  The GRUB
    menu up to 0.2.10 names one fixed kernel, so BIOS computers and Macs start
    the new root with the old kernel once; kernel-check repairs that.  0.1.0 to
    0.2.1 cannot receive a kernel at all: they must keep their old version.
    The second update also shows that the network of the first one works.
    """
    version = archive.name.removeprefix("carrel-").removesuffix(".img.xz")
    mac = version.endswith("-mac")
    old = tuple(int(part) for part in version.removesuffix("-mac").split("."))
    for mode in ("uefi",) if mac else ("uefi", "bios"):
        grub = mac or mode == "bios"
        name = f"field-{version}-{mode}"
        disk = flash_release(archive, out)
        seed_field_writer(disk, out)
        if old < (0, 2, 2):
            before = slot_digest(disk, "a")
            # GRUB: a second update, from the old version again, must not write
            # over it.  (systemd-boot cannot start the new root at all, so
            # nothing of it can prepare the next update there.)
            for directory in (release_dir, next_dir) if grub else (release_dir,):
                text = field_boot(
                    name, disk, directory, out, mode, timeout,
                    (r"CARREL-KERNEL: .* going back to slot a[\s\S]*" if grub
                     else r"Linux version[\s\S]*")
                    + r"CARREL-BOOT: slot a marked good")
                if "slot b marked good" in text:
                    raise BootError(f"[{name}] slot b was kept without its kernel")
                if root_version(disk, "a", out) != version:
                    raise BootError(f"[{name}] slot a does not have {version}")
                if slot_digest(disk, "a") != before:
                    raise BootError(f"[{name}] the update wrote over slot a")
                if grub and "the next update replaces slot b" not in text:
                    raise BootError(f"[{name}] slot b was not given up")
                check_field_writer(name, disk, out)
            print(f"{name}: keeps {version}", flush=True)
            continue
        for step, (directory, slot) in enumerate(((release_dir, "b"), (next_dir, "a"))):
            new = next(directory.glob("carrel-root-*.raw")).stem.rsplit("-", 1)[1]
            kernel = next(directory.glob("carrel-kernel-*.tar")).name[
                len("carrel-kernel-"):-len(".tar")]
            text = field_boot(f"{name}-{step}", disk, directory, out, mode, timeout,
                              rf"CARREL-BOOT: slot {slot} marked good")
            # Each line is there twice: from the script and from the journal.
            repairs = len(re.findall(r"(?m)^CARREL-KERNEL: the menu now starts", text))
            if repairs != (1 if grub and step == 0 and old <= (0, 2, 10) else 0):
                raise BootError(f"[{name}] kernel-check repaired {repairs} times")
            if grub and f"BOOT_IMAGE=/carrel/{kernel}/vmlinuz" not in text:
                raise BootError(f"[{name}] GRUB did not start the kernel {kernel}")
            if step == 0 and f"CARREL-BOOT: kernel={kernel}" not in text:
                raise BootError(f"[{name}] {new} does not run with {kernel}")
            if root_version(disk, slot, out) != new:
                raise BootError(f"[{name}] slot {slot} does not have {new}")
            check_field_writer(name, disk, out)
            print(f"{name}: updated to {new}, kernel {kernel}", flush=True)
    print("field: PASS", flush=True)


def scenario_release(archive: Path, out: Path, timeout: float) -> None:
    """Start Carrel from the flashed release image on UEFI, Secure Boot and BIOS."""
    for label, mode, secure in (
        ("uefi", "uefi", False), ("secureboot", "uefi", True), ("bios", "bios", False),
    ):
        usb = flash_release(archive, out)
        name = f"release-{label}"
        with Qemu(name, out, mode, [], secure=secure,
                  usb={"path": usb, "format": "raw"}) as qemu:
            wait_installer(qemu, "main menu", timeout)
            time.sleep(2)
            qemu.screenshot(out / f"screenshot-release-{label}-menu.png", light=False)
            qemu.key("ret")  # Start Carrel (the default choice)
            wait_installer(qemu, "start selected", 60)
            boot_to_editor(qemu, timeout, first_run=True)
            runtime_check(qemu)
            qemu.type_text("The quiet morning")
            time.sleep(1.5)
            qemu.screenshot(out / f"screenshot-release-{label}.png")
            # The first boot grows the data partition (carrel-grow-data) and its
            # file system (systemd-growfs) to the external drive's size.
            qemu.powerdown()
        data = part_named(read_gpt(usb), "carrel-data")
        with mounted(usb, data, "ext4", root=out / "test") as root:
            if shutil.disk_usage(root).total < 9 * 1024**3:
                raise BootError(f"[{name}] the data file system was not grown")
        if data["size"] < 10 * 1024**3:
            raise BootError(
                f"[{name}] data is {data['size'] // 1024**2} MiB after the first boot; "
                "expected it to fill the 16 GiB external drive"
            )
        print(f"release-{label}: PASS (flashed image, Start Carrel)", flush=True)
    usb.unlink(missing_ok=True)


# Flip to True once #49 lands (Settings -> Keyboard layout applies to session).
# Can also be enabled per run via `--swedish`.
SWEDISH_CHECKS_ENABLED = False


def _ocr_expect(qemu: Qemu, path: Path, pattern: str, description: str,
                *, light: bool = True, retries: int = 4) -> str:
    """Take a screenshot and retry OCR briefly until `pattern` appears."""
    last = ""
    for _ in range(retries):
        shot = qemu.screenshot(path, light=light)
        last = ocr(shot)
        if re.search(pattern, last, re.IGNORECASE):
            return last
        time.sleep(1.0)
    raise BootError(
        f"[{qemu.name}] {description}: expected /{pattern}/i in {path.name}, "
        f"got:\n{last}"
    )


def _run_swedish_layout_checks(disk: Path, data: dict, out: Path,
                               timeout: float) -> None:
    """Verify Swedish layout (å ä ö) via physical QMP keycodes (issue #49)."""
    with mounted(disk, data, "ext4", writable=True, root=out / "test") as root:
        settings_path = root / "writing" / ".carrel" / "settings.json"
        settings = json.loads(settings_path.read_text())
        settings["keyboard"] = "se"
        settings_path.write_text(json.dumps(settings, indent=2))

    with Qemu("actions-swedish", out, "uefi",
              [{"path": disk, "format": "raw"}]) as qemu:
        boot_to_editor(qemu, timeout, first_run=False)
        qemu.key("ctrl-n")
        time.sleep(1.0)
        qemu.type_text("Swedish check\n\n")
        # Physical US keys `[`, `'`, `;` produce `å`, `ä`, `ö` on XKB `se`.
        for qcode in ("bracket_left", "apostrophe", "semicolon"):
            qemu.key(qcode)
            time.sleep(0.1)
        time.sleep(6.0)  # allow autosave
        qemu.screenshot(out / "screenshot-actions-swedish.png")
        qemu.powerdown()

    with mounted(disk, data, "ext4", root=out / "test") as root:
        texts = [
            p.read_text(errors="replace")
            for p in (root / "writing").rglob("*.md")
            if ".carrel" not in p.parts
        ]
    if not any("åäö" in text for text in texts):
        raise BootError(
            "swedish layout check failed: 'åäö' did not reach /data/writing "
            f"(files saw: {texts!r})"
        )
    print("actions (swedish): PASS (åäö typed and saved)", flush=True)


def scenario_actions(image: Path, out: Path, timeout: float,
                     *, swedish: bool = False) -> None:
    """Walk the user-facing inventory (spec/actions.md) via QMP keys.

    Checks real visible effects from screenshots/OCR and persisted state on
    /data/writing (documents, folders, and .carrel/settings.json) across a
    clean reboot. Keeps working on the US layout; pass `--swedish` (or flip
    SWEDISH_CHECKS_ENABLED) once #49 lands.
    """
    base = out / "test" / "actions"
    base.mkdir(parents=True, exist_ok=True)
    disk = base / "disk.img"
    disk.unlink(missing_ok=True)
    run("cp", "--reflink=auto", "--sparse=always", image, disk)

    shots = base / "shots"
    shots.mkdir(parents=True, exist_ok=True)

    stick = base / "stick.img"
    stick_part = make_usb_disk(stick, "vfat")

    with Qemu("actions", out, "uefi", [{"path": disk, "format": "raw"}],
              xhci=True) as qemu:
        # 1. First run -> editor.
        boot_to_editor(qemu, timeout, first_run=True)
        runtime_check(qemu)

        # 2. Editor typing (auto-named from first line) + F1 bottom line toggle.
        qemu.type_text("First draft\n\nAlpha line.")
        time.sleep(1.5)
        qemu.key("f1")
        time.sleep(0.6)
        qemu.key("f1")
        time.sleep(0.6)

        # 3. New file (Ctrl+N), typing, and Rename current file (Ctrl+Shift+R).
        qemu.key("ctrl-n")
        time.sleep(1.2)
        qemu.type_text("Second note\n\nBody text. ")
        time.sleep(1.0)
        qemu.key("ctrl-shift-r")
        time.sleep(0.8)
        _ocr_expect(qemu, shots / "rename-sheet.png", r"Rename|Save",
                    "Ctrl+Shift+R did not open Rename sheet")
        qemu.type_text("Renamed Note")
        qemu.key("ret")
        time.sleep(1.2)

        # 4. Key sheet (Ctrl+/) -> verify shortcuts card -> Esc closes.
        qemu.key("ctrl-slash")
        time.sleep(0.8)
        _ocr_expect(qemu, shots / "key-sheet.png",
                    r"Keyboard shortcuts|Writing",
                    "Ctrl+/ did not open Keyboard shortcuts card")
        qemu.key("esc")
        time.sleep(0.6)

        # 5. Command palette (Ctrl+K): Font Mono, Theme Sepia, Typewriter mode.
        for query, label in (
            ("mono", "Font: Mono"),
            ("sepia", "Theme: Sepia"),
            ("typewriter", "Turn typewriter mode on"),
        ):
            qemu.key("ctrl-k")
            time.sleep(0.7)
            if query == "mono":
                _ocr_expect(qemu, shots / "palette.png",
                            r"New file|Settings|Export",
                            "Ctrl+K did not open Command palette")
            qemu.type_text(query)
            time.sleep(0.5)
            qemu.key("ret")
            time.sleep(0.8)

        # 6. Verify Typewriter mode actually blocks Backspace in the editor.
        qemu.type_text("KEEP")
        time.sleep(0.4)
        qemu.key("backspace")
        time.sleep(0.2)
        qemu.key("backspace")
        time.sleep(0.4)

        # 7. Quotes palette (Ctrl+') -> opens card -> Esc removes inserted `@`.
        qemu.key("ctrl-apostrophe")
        time.sleep(0.8)
        _ocr_expect(qemu, shots / "quotes.png",
                    r"Sync once|Nostos|Quote|Close",
                    "Ctrl+' did not open Quotes palette")
        qemu.key("esc")
        time.sleep(0.6)

        # 8. Files screen (Ctrl+O) + New folder (Ctrl+Shift+N).
        qemu.key("ctrl-o")
        time.sleep(1.0)
        _ocr_expect(qemu, shots / "files.png", r"Your writing",
                    "Ctrl+O did not open Files")
        qemu.key("ctrl-shift-n")
        time.sleep(0.8)
        qemu.type_text("Drafts")
        qemu.key("ret")
        time.sleep(1.0)
        qemu.key("esc")
        time.sleep(0.6)

        # 9. History screen (Ctrl+H).
        qemu.key("ctrl-h")
        time.sleep(1.0)
        _ocr_expect(qemu, shots / "history.png", r"History",
                    "Ctrl+H did not open History")
        qemu.key("esc")
        time.sleep(0.6)

        # 10. Export & Import screen (Ctrl+E, I, E), then plug in a USB stick
        # while the screen is open and export the current file to it.
        qemu.key("ctrl-e")
        time.sleep(1.0)
        _ocr_expect(qemu, shots / "export.png", r"Insert a USB drive",
                    "Ctrl+E did not open Export without a drive")
        qemu.key("i")
        time.sleep(0.8)
        _ocr_expect(qemu, shots / "import.png", r"Import",
                    "I did not switch Export to Import")
        qemu.key("e")
        time.sleep(0.6)
        qemu.plug_usb(stick)
        # The screen asks carreld for drives every 2 s; a 512 MiB stick
        # shows as about "535 MB".
        _ocr_expect(qemu, shots / "export-drive.png", r"53\d MB|QEMU",
                    "the Export screen did not show the plugged-in USB drive",
                    retries=20)
        qemu.key("ret")
        _ocr_expect(qemu, shots / "export-done.png", r"Safe to remove",
                    "the export to the USB drive did not finish", retries=30)
        qemu.key("esc")
        time.sleep(0.6)

        # 10b. The export powered the stick off: pull it, plug it in again and
        # import what is on it (the file just exported) into Imported/.
        qemu.unplug_usb("stick")
        qemu.key("ctrl-e")
        time.sleep(1.0)
        qemu.key("i")
        time.sleep(0.8)
        qemu.plug_usb(stick, "stick2")
        # OCR misses the highlighted drive row here; the line under the title
        # changes from "Plug in a drive…" to "Copies .md…" once one is listed.
        _ocr_expect(qemu, shots / "import-drive.png", r"Copies \.md",
                    "the Import screen did not show the plugged-in USB drive",
                    retries=20)
        qemu.key("ret")
        _ocr_expect(qemu, shots / "import-done.png", r"Imported \d+ files? from",
                    "the import from the USB drive did not finish", retries=30)
        qemu.key("esc")
        time.sleep(0.6)

        # 11. Sync screen (Ctrl+Shift+S).
        qemu.key("ctrl-shift-s")
        time.sleep(1.0)
        _ocr_expect(qemu, shots / "sync.png", r"Sync|Nostos|Not connected",
                    "Ctrl+Shift+S did not open Sync")
        qemu.key("esc")
        time.sleep(0.6)

        # 12. Settings screen (Ctrl+,): change Size, Daily goal, Goal progress,
        # Focus mode, and Clock, then jump directly to Files via Ctrl+O.
        # Under Theme=Sepia (non-Automatic, no update ready), row order is:
        # 0 Theme, 1 Font, 2 Size, 3 Daily goal, 4 Goal progress, 5 Focus mode,
        # 6 Typewriter mode, 7 Spellcheck, 8 Smart quotes, 9 Clock.
        qemu.key("ctrl-comma")
        time.sleep(1.0)
        _ocr_expect(qemu, shots / "settings.png", r"Settings",
                    "Ctrl+, did not open Settings")
        qemu.key("home")
        time.sleep(0.3)
        for steps in (2, 1, 1, 1, 4):
            for _ in range(steps):
                qemu.key("down")
                time.sleep(0.25)
            qemu.key("right")
            time.sleep(0.4)
        # Global Ctrl+O from Settings opens Files directly.
        qemu.key("ctrl-o")
        time.sleep(0.8)
        _ocr_expect(qemu, shots / "files-from-settings.png", r"Your writing",
                    "Ctrl+O from Settings did not open Files")
        qemu.key("esc")
        time.sleep(6.0)  # allow idle autosave before clean shutdown
        qemu.screenshot(out / "screenshot-actions-editor.png")
        qemu.powerdown()

    # Check every persisted effect on /data/writing.
    parts = read_gpt(disk)
    data = part_named(parts, "carrel-data")
    failures: list[str] = []
    with mounted(disk, data, "ext4", root=out / "test") as root:
        writing = root / "writing"
        settings_path = writing / ".carrel" / "settings.json"
        expect(settings_path.is_file(),
               "settings.json missing on /data/writing/.carrel", failures)
        if settings_path.is_file():
            settings = json.loads(settings_path.read_text())
            expect(settings.get("first_run_complete") is True,
                   f"first_run_complete not True: {settings!r}", failures)
            expect(settings.get("theme") == "sepia",
                   f"theme expected 'sepia', got {settings.get('theme')!r}",
                   failures)
            expect(settings.get("font") == "mono",
                   f"font expected 'mono', got {settings.get('font')!r}",
                   failures)
            expect(settings.get("font_size") == 22,
                   f"font_size expected 22, got {settings.get('font_size')!r}",
                   failures)
            expect(settings.get("daily_goal") == 600,
                   f"daily_goal expected 600, got {settings.get('daily_goal')!r}",
                   failures)
            expect(settings.get("goal_display") == "hairline",
                   f"goal_display expected 'hairline', got {settings.get('goal_display')!r}",
                   failures)
            expect(settings.get("focus_mode") is True,
                   f"focus_mode expected True, got {settings.get('focus_mode')!r}",
                   failures)
            expect(settings.get("typewriter_mode") is True,
                   f"typewriter_mode expected True, got {settings.get('typewriter_mode')!r}",
                   failures)
            expect(settings.get("clock") is True,
                   f"clock expected True, got {settings.get('clock')!r}",
                   failures)

        expect((writing / "Drafts").is_dir(),
               "Ctrl+Shift+N did not create /data/writing/Drafts", failures)
        renamed = writing / "Renamed Note.md"
        expect(renamed.is_file(),
               "Ctrl+Shift+R did not create /data/writing/Renamed Note.md",
               failures)
        if renamed.is_file():
            body = renamed.read_text(errors="replace")
            expect("Body text." in body,
                   f"Renamed Note.md missing typed text: {body!r}", failures)
            expect("KEEP" in body,
                   f"Typewriter mode did not block Backspace (KEEP lost): {body!r}",
                   failures)
            expect("@" not in body,
                   f"Esc from Ctrl+' Quotes palette left stray '@': {body!r}",
                   failures)
        imported = [path for path in (writing / "Imported").rglob("*.md")
                    if path.is_file()]
        expect(any("Body text." in path.read_text(errors="replace")
                   for path in imported),
               f"the import did not copy the note into Imported/: {imported}",
               failures)
        first_doc = writing / "First draft.md"
        expect(first_doc.is_file(),
               "First document was not auto-named 'First draft.md'", failures)
        if first_doc.is_file():
            expect("Alpha line." in first_doc.read_text(errors="replace"),
                   "First draft.md missing typed text", failures)

    # The export wrote the current file (Renamed Note) to the stick as Markdown.
    with mounted(stick, stick_part, "vfat", root=out / "test",
                 extra_options=USB_FILESYSTEMS["vfat"][2]) as root:
        exported = [path for path in root.rglob("*.md") if path.is_file()]
        expect(any("Body text." in path.read_text(errors="replace")
                   for path in exported),
               f"the exported note is not on the USB stick: {exported}", failures)

    if failures:
        raise BootError("actions disk checks failed: " + "; ".join(failures))

    # Boot 2: verify settings and documents survive a clean reboot without
    # returning to First run.
    with Qemu("actions-reboot", out, "uefi",
              [{"path": disk, "format": "raw"}]) as qemu:
        boot_to_editor(qemu, timeout, first_run=False)
        shot = qemu.screenshot(out / "screenshot-actions-after-reboot.png")
        text = ocr(shot)
        if re.search(r"Welcome to Carrel|Connect sync", text, re.IGNORECASE):
            raise BootError(f"First run reappeared after reboot:\n{text}")
        qemu.powerdown()

    print("actions: PASS (shortcuts, palette, settings, and persistence verified)",
          flush=True)

    if swedish or SWEDISH_CHECKS_ENABLED:
        _run_swedish_layout_checks(disk, data, out, timeout)


# --------------------------------------------------------------------------
# Entry point


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", required=True, type=Path)
    parser.add_argument("--out", required=True, type=Path)
    parser.add_argument("--update-dir", type=Path,
                        help="directory with the offline update fixture")
    parser.add_argument("--release-dir", type=Path,
                        help="directory with the signed online release")
    parser.add_argument("--release-image", type=Path,
                        help="release .img.xz for the 'release' and "
                             "'release-mac' scenarios")
    parser.add_argument("--scenario", default="all",
                        choices=("all", "checks", "uefi", "bios", "keyboard",
                                 "smart-quotes",
                                 "install", "install-text", "recovery", "powercut",
                                 "shutdown-sync",
                                 "palette-power", "typing-slow-disk", "update",
                                 "online", "secureboot",
                                 "update-secureboot", "mac", "release",
                                 "release-mac", "actions", "clock", "field"))
    parser.add_argument("--field-image", type=Path,
                        help="an older published .img.xz for the 'field' scenario")
    parser.add_argument("--field-release", type=Path, default=REPO / "out/release",
                        help="update files of this release (default out/release)")
    parser.add_argument("--swedish", action="store_true",
                        help="enable Swedish layout typing checks in the 'actions' scenario")
    parser.add_argument("--timeout", type=float, default=300.0,
                        help="seconds for one boot (default 300)")
    parser.add_argument("--expect-version", default="0.3.2",
                        help="version the online update must boot (default 0.3.2)")
    parser.add_argument("--memory", type=int, default=MEMORY_MIB, metavar="MIB",
                        help=f"memory of the virtual machine (default {MEMORY_MIB})")
    args = parser.parse_args()
    globals()["MEMORY_MIB"] = args.memory

    args.image = args.image.resolve()
    args.out.mkdir(parents=True, exist_ok=True)
    if not args.image.exists():
        print(f"image not found: {args.image}", file=sys.stderr)
        return 2
    if args.update_dir is None:
        args.update_dir = args.image.parent / "update"
    if args.release_dir is None:
        args.release_dir = args.image.parent.parent / "release-test"
    args.update_dir = args.update_dir.resolve()
    args.release_dir = args.release_dir.resolve()

    if args.scenario in ("all", "checks"):
        try:
            check_image(args.image, args.update_dir, args.out)
        except BootError as exc:
            print(f"FAILED: {exc}", file=sys.stderr)
            return 1
        if args.scenario == "checks":
            return 0

    errors: list[str] = []
    installed: Path | None = None
    installed_sb: Path | None = None
    try:
        if args.scenario in ("all", "uefi"):
            scenario_boot("uefi", args.image, args.out, args.timeout)
        if args.scenario in ("all", "bios"):
            scenario_boot("bios", args.image, args.out, args.timeout)
        if args.scenario in ("all", "keyboard"):
            scenario_keyboard(args.image, args.out, args.timeout)
        if args.scenario in ("all", "smart-quotes"):
            scenario_smart_quotes(args.image, args.out, args.timeout)
        if args.scenario in ("all", "actions"):
            scenario_actions(args.image, args.out, args.timeout,
                             swedish=args.swedish)
        if args.scenario in ("all", "shutdown-sync"):
            scenario_shutdown_sync(args.image, args.out, args.timeout)
        if args.scenario in ("all", "clock"):
            scenario_clock(args.image, args.out, args.timeout)
        if args.scenario in ("all", "palette-power"):
            scenario_palette_power(args.image, args.out, args.timeout)
        if args.scenario in ("all", "typing-slow-disk"):
            scenario_typing_slow_disk(args.image, args.out, args.timeout)
        if args.scenario in ("all", "install", "recovery", "powercut", "update",
                             "online"):
            reused = args.out / "test" / "install" / "disk.img"
            if args.scenario != "all" and reused.exists():
                installed = reused
                print(f"reusing installed disk {installed}", flush=True)
            else:
                installed = scenario_install(args.image, args.out, args.timeout)
        if args.scenario in ("all", "install-text"):
            scenario_install_text(args.image, args.out, args.timeout)
        if args.scenario in ("all", "recovery"):
            scenario_recovery(installed, args.out, args.timeout)
        if args.scenario in ("all", "powercut"):
            scenario_powercut(installed, args.out, args.timeout)
        if args.scenario in ("all", "update"):
            stage_update(installed, args.update_dir, args.out)
            scenario_update(installed, args.update_dir, args.out, args.timeout, "uefi")
            scenario_update(installed, args.update_dir, args.out, args.timeout, "bios")
            clear_update(installed, args.out)
        if args.scenario in ("all", "online"):
            scenario_online_update(installed, args.release_dir, args.out, args.timeout,
                                   args.expect_version)
        # Secure Boot: OVMF with the Microsoft keys, enforcing.
        if args.scenario in ("all", "secureboot"):
            scenario_boot("uefi", args.image, args.out, args.timeout, secure=True)
            installed_sb = scenario_install(args.image, args.out, args.timeout,
                                            secure=True)
        if args.scenario in ("all", "update-secureboot"):
            if installed_sb is None:
                reused = args.out / "test" / "install-secureboot" / "disk.img"
                if reused.exists() and args.scenario != "all":
                    installed_sb = reused
                    print(f"reusing installed disk {installed_sb}", flush=True)
                else:
                    installed_sb = scenario_install(args.image, args.out,
                                                    args.timeout, secure=True)
            stage_update(installed_sb, args.update_dir, args.out)
            scenario_update(installed_sb, args.update_dir, args.out, args.timeout,
                            "uefi", secure=True)
            clear_update(installed_sb, args.out)
        if args.scenario in ("all", "mac"):
            scenario_mac(args.image, args.update_dir, args.release_dir, args.out,
                         args.timeout, args.expect_version)
        if args.scenario == "field":
            if args.field_image is None or not args.field_image.is_file():
                raise BootError("--field-image must name an older release .img.xz")
            scenario_field(args.field_image.resolve(), args.field_release.resolve(),
                           args.release_dir, args.out, args.timeout)
        if args.scenario in ("release", "release-mac"):
            if args.release_image is None or not args.release_image.is_file():
                raise BootError("--release-image must name the release .img.xz")
            scenario = (scenario_release_mac if args.scenario == "release-mac"
                        else scenario_release)
            scenario(args.release_image.resolve(), args.out, args.timeout)
    except BootError as exc:
        errors.append(str(exc))
        print(f"FAILED: {exc}", file=sys.stderr)

    if errors:
        return 1
    print(f"all scenarios passed; screenshots in {args.out}", flush=True)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
