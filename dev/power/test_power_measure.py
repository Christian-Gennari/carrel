#!/usr/bin/env python3
"""Unit tests for dev/power/power-measure (run with python3 -m unittest)."""

from __future__ import annotations

import contextlib
import importlib.machinery
import importlib.util
import io
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPT = Path(__file__).with_name("power-measure")
loader = importlib.machinery.SourceFileLoader("power_measure", str(SCRIPT))
spec = importlib.util.spec_from_loader("power_measure", loader)
pm = importlib.util.module_from_spec(spec)
loader.exec_module(pm)

CHECK_IMAGE = Path(__file__).with_name("check-image")
ci_loader = importlib.machinery.SourceFileLoader("check_image", str(CHECK_IMAGE))
ci_spec = importlib.util.spec_from_loader("check_image", ci_loader)
ci = importlib.util.module_from_spec(ci_spec)
ci_loader.exec_module(ci)


def write(path: Path, text: object) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(str(text), encoding="utf-8")


class FakeMachine:
    def __init__(self, root: Path) -> None:
        self.root = root
        self.sys = root / "sys"
        self.proc = root / "proc"
        self.paths = pm.Paths(self.sys, self.proc, root)
        write(root / "etc/os-release", 'PRETTY_NAME="Test Linux"\nID=debian\n')
        write(root / "usr/lib/carrel/power-dev", "dev\n")
        write(self.proc / "cmdline", "quiet\n")
        write(self.proc / "uptime", "100.0 50.0\n")
        supply = self.sys / "class/power_supply"
        write(supply / "BAT0/type", "Battery")
        write(supply / "BAT0/energy_now", 50_000_000)
        write(supply / "BAT0/energy_full", 60_000_000)
        write(supply / "BAT0/capacity", 80)
        write(supply / "BAT0/status", "Discharging")
        write(supply / "AC/type", "Mains")
        write(supply / "AC/online", 0)
        bl = self.sys / "class/backlight/intel_backlight"
        write(bl / "brightness", 500)
        write(bl / "actual_brightness", 500)
        write(bl / "max_brightness", 1000)
        rf = self.sys / "class/rfkill/rfkill0"
        write(rf / "name", "phy0")
        write(rf / "type", "wlan")
        write(rf / "soft", 1)
        write(rf / "hard", 0)
        policy = self.sys / "devices/system/cpu/cpufreq/policy0"
        write(policy / "scaling_driver", "intel_pstate")
        write(policy / "scaling_governor", "powersave")
        write(policy / "available_governors", "performance powersave")
        write(policy / "related_cpus", "0 1")
        write(self.sys / "devices/system/cpu/intel_pstate/status", "active")
        for cpu in ("cpu0", "cpu1"):
            base = self.sys / "devices/system/cpu" / cpu / "cpuidle"
            write(base / "state0/name", "C1")
            write(base / "state0/time", 1_000_000)
            write(base / "state0/usage", 100)
            write(base / "state0/latency", 1)
            write(base / "state1/name", "C6")
            write(base / "state1/time", 5_000_000)
            write(base / "state1/usage", 20)
            write(base / "state1/latency", 80)
        write(
            self.sys / "class/scsi_host/host0/link_power_management_policy",
            "med_power_with_dipm",
        )
        write(self.sys / "class/scsi_host/host0/proc_name", "ahci")
        write(
            self.sys / "module/nvme_core/parameters/default_ps_max_latency_us",
            100000,
        )
        write(
            self.sys / "module/pcie_aspm/parameters/policy",
            "[default] performance powersave powersupersave",
        )
        write(self.sys / "kernel/debug/wakeup_sources",
              "name active_count event_count wakeup_count expire_count active_since total_time max_time last_change prevent_suspend_time\n"
              "timerfd 10 20 2 0 0 100 10 0 0\n"
              "i915 5 7 1 0 0 50 5 0 0\n")
        write(
            self.proc / "interrupts",
            "           CPU0       CPU1\n"
            "  1:       100        200   IO-APIC   1-edge      i8042\n"
            "  9:        10         20   PCI-MSI  xhci_hcd\n",
        )


class PowerMeasureTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = Path(self.tmp.name)
        self.machine = FakeMachine(self.root)
        self.paths = self.machine.paths

    def tearDown(self) -> None:
        self.tmp.cleanup()

    def test_battery_drain_energy_now(self) -> None:
        start = pm.read_battery(self.paths)
        self.assertTrue(start["present"])
        self.assertEqual(start["status"], "Discharging")
        self.assertEqual(start["energy_uwh"], 50_000_000.0)
        end_battery = dict(start)
        end_battery["energy_uwh"] = 48_100_000.0
        drain = pm.compute_drain(start, end_battery, 900.0)
        self.assertTrue(drain["valid"])
        self.assertAlmostEqual(drain["delta_mWh"], 1900.0)
        self.assertAlmostEqual(drain["average_mW"], 7600.0)
        self.assertAlmostEqual(drain["average_W"], 7.6)

    def test_battery_drain_charge_times_voltage(self) -> None:
        supply = self.machine.sys / "class/power_supply/BAT0"
        (supply / "energy_now").unlink()
        write(supply / "charge_now", 4_000_000)
        write(supply / "voltage_now", 12_000_000)
        start = pm.read_battery(self.paths)
        self.assertEqual(start["energy_source"], "charge_now*voltage_now")
        self.assertAlmostEqual(start["energy_uwh"], 48_000_000.0)
        end_battery = dict(start)
        end_battery["energy_uwh"] = 46_410_000.0
        drain = pm.compute_drain(start, end_battery, 900.0)
        self.assertAlmostEqual(drain["delta_mWh"], 1590.0)
        self.assertAlmostEqual(drain["average_mW"], 6360.0)

    def test_preflight_requires_battery_wifi_brightness_and_drain(self) -> None:
        static = pm.capture_static(self.paths, commands=False)
        start = pm.capture_dynamic(self.paths)
        self.assertEqual(pm.validate_preflight(start, static), [])

        self.machine.paths_root = self.root
        write(self.machine.sys / "class/power_supply/BAT0/status", "Charging")
        write(self.machine.sys / "class/power_supply/AC/online", 1)
        write(self.machine.sys / "class/rfkill/rfkill0/soft", 0)
        start = pm.capture_dynamic(self.paths)
        issues = pm.validate_preflight(start, static)
        text = "\n".join(issues)
        self.assertIn("not 'Discharging'", text)
        self.assertIn("charger is connected", text)
        self.assertIn("Wi-Fi is not blocked", text)

    def test_preflight_checks_stall_log_and_brightness(self) -> None:
        static = pm.capture_static(self.paths, commands=False)
        static["stall_log_present"] = True
        static["brightness"] = {}
        start = pm.capture_dynamic(self.paths)
        start["brightness"] = {}
        issues = pm.validate_preflight(start, static)
        joined = "\n".join(issues)
        self.assertIn("stall-log", joined)
        self.assertIn("backlight", joined)

    def test_cpuidle_residency(self) -> None:
        start = pm.capture_cpuidle(self.paths)
        end = {
            cpu: [dict(state) for state in states] for cpu, states in start.items()
        }
        for states in end.values():
            states[0]["time_us"] = 1_000_000 + 2_000_000
            states[1]["time_us"] = 5_000_000 + 8_000_000
        residency = pm.cpuidle_residency(start, end, 20.0)
        # Two CPUs for 20 s = 40 s of CPU time; C1 gained 4 s and C6 16 s.
        self.assertAlmostEqual(residency["C1"]["residency_percent"], 10.0)
        self.assertAlmostEqual(residency["C6"]["residency_percent"], 40.0)
        deepest, pct = pm.deepest_cstate(start, residency)
        self.assertEqual(deepest, "C6")
        self.assertAlmostEqual(pct, 40.0)

    def test_wakeup_sources_and_delta(self) -> None:
        start = pm.capture_wakeup_sources(self.paths)
        self.assertTrue(start["available"])
        end = {
            "timerfd": {"active_count": 30, "event_count": 50, "wakeup_count": 4,
                        "expire_count": 0, "total_time": 300, "prevent_suspend_time": 0},
            "i915": {"active_count": 6, "event_count": 9, "wakeup_count": 1,
                     "expire_count": 0, "total_time": 60, "prevent_suspend_time": 0},
        }
        rows = pm.wakeup_delta(start["sources"], end)
        self.assertEqual(rows[0]["name"], "timerfd")
        self.assertEqual(rows[0]["active_count"], 20)
        self.assertEqual(rows[1]["name"], "i915")

    def test_interrupts_delta(self) -> None:
        start = pm.parse_interrupts(pm.read_text(self.machine.proc / "interrupts"))
        end_text = (
            "           CPU0       CPU1\n"
            "  1:       130        240   IO-APIC   1-edge      i8042\n"
            "  9:        10         25   PCI-MSI  xhci_hcd\n"
        )
        end = pm.parse_interrupts(end_text)
        rows = pm.interrupt_delta(start, end)
        self.assertEqual(rows[0]["irq"], "1:")
        self.assertEqual(rows[0]["delta"], 70)
        self.assertEqual(rows[1]["delta"], 5)

    def test_postflight_duration_conditions(self) -> None:
        static = pm.capture_static(self.paths, commands=False)
        start = pm.capture_dynamic(self.paths)
        end = pm.capture_dynamic(self.paths)
        end["battery"]["energy_uwh"] = 48_100_000.0
        issues = pm.validate_postflight(
            start, end, static, 600.0, 0.0, 900, False, "idle"
        )
        self.assertTrue(any("below the 900 s minimum" in issue for issue in issues))
        issues_ok = pm.validate_postflight(
            start, end, static, 900.0, 0.0, 900, False, "idle"
        )
        self.assertEqual(issues_ok, [])
        issues_short = pm.validate_postflight(
            start, end, static, 60.0, 0.0, 60, True, "idle"
        )
        self.assertEqual(issues_short, [])

    def test_postflight_brightness_and_charger_changes(self) -> None:
        static = pm.capture_static(self.paths, commands=False)
        start = pm.capture_dynamic(self.paths)
        end = pm.capture_dynamic(self.paths)
        end["battery"]["energy_uwh"] = 48_000_000.0
        end["brightness"]["intel_backlight"]["actual_brightness"] = 700
        end["battery"]["status"] = "Charging"
        end["battery"]["statuses"] = ["Charging"]
        end["battery"]["batteries"][0]["status"] = "Charging"
        write(self.machine.sys / "class/rfkill/rfkill0/soft", 0)
        end["rfkill"] = pm.capture_rfkill(self.paths)
        issues = pm.validate_postflight(
            start, end, static, 900.0, 0.0, 900, False, "typing"
        )
        joined = "\n".join(issues)
        self.assertIn("actual_brightness changed", joined)
        self.assertIn("status at the end", joined)
        self.assertIn("Wi-Fi was unblocked", joined)

    def test_aspm_policy_parsing(self) -> None:
        static = pm.capture_static(self.paths, commands=False)
        self.assertEqual(
            pm.parse_active_aspm(static["pcie_aspm"]["policy_raw"]), "default"
        )
        self.assertEqual(pm.parse_active_aspm("powersave [performance] default"), "performance")

    def test_snapshot_summary_contains_required_fields(self) -> None:
        static = pm.capture_static(self.paths, commands=False)
        raw = self.root / "snap"
        raw.mkdir()
        pm.write_snapshot(raw, static)
        text = (raw / "snapshot.txt").read_text()
        for needle in (
            "CPU scaling driver: intel_pstate",
            "CPU governor: powersave",
            "C-states: C1",
            "SATA ALPM: host0=med_power_with_dipm",
            "NVMe APST: default_ps_max_latency_us=100000",
            "PCIe ASPM policy: [default]",
        ):
            self.assertIn(needle, text)

    def _summary(
        self,
        *,
        scenario: str = "idle",
        residency: dict | None = None,
        deepest: tuple[str | None, float | None] = (None, None),
        powertop_result: dict | None = None,
    ) -> str:
        static = pm.capture_static(self.paths, commands=False)
        start = pm.capture_dynamic(self.paths)
        end = pm.capture_dynamic(self.paths)
        end["battery"]["energy_uwh"] = 48_000_000.0
        drain = pm.compute_drain(start["battery"], end["battery"], 900.0)
        return pm.summarize(
            static,
            start,
            end,
            900.0,
            900.0 if scenario == "suspend" else 0.0,
            drain,
            residency or {},
            deepest,
            [],
            [],
            powertop_result
            or {"available": False, "requested_seconds": 0, "error": "not run"},
            [],
            scenario,
            "test",
            15,
            False,
        )

    def test_dual_battery_power_bridge_sums_and_validates(self) -> None:
        supply = self.machine.sys / "class/power_supply"
        write(supply / "BAT0/status", "Not charging")
        write(supply / "BAT1/type", "Battery")
        write(supply / "BAT1/energy_now", 40_000_000)
        write(supply / "BAT1/energy_full", 50_000_000)
        write(supply / "BAT1/capacity", 90)
        write(supply / "BAT1/status", "Discharging")
        start_battery = pm.read_battery(self.paths)
        self.assertEqual(start_battery["energy_uwh"], 90_000_000.0)
        self.assertEqual(start_battery["energy_full_uwh"], 110_000_000.0)
        self.assertEqual(start_battery["statuses"], ["Not charging", "Discharging"])
        self.assertTrue(pm.battery_is_discharging(start_battery))

        static = pm.capture_static(self.paths, commands=False)
        start = pm.capture_dynamic(self.paths)
        self.assertEqual(pm.validate_preflight(start, static), [])
        write(supply / "BAT0/energy_now", 49_000_000)
        write(supply / "BAT1/energy_now", 39_500_000)
        end = pm.capture_dynamic(self.paths)
        self.assertEqual(end["battery"]["energy_uwh"], 88_500_000.0)
        issues = pm.validate_postflight(
            start, end, static, 900.0, 0.0, 900, False, "idle"
        )
        self.assertEqual(issues, [])

        write(supply / "BAT0/status", "Charging")
        charging = pm.capture_dynamic(self.paths)
        self.assertFalse(pm.battery_is_discharging(charging["battery"]))
        charging_issues = pm.validate_preflight(charging, static)
        self.assertTrue(
            any("not 'Discharging'" in issue for issue in charging_issues)
        )

        write(supply / "BAT0/status", "Not charging")
        (supply / "BAT1/energy_now").unlink()
        missing = pm.read_battery(self.paths)
        self.assertIsNone(missing["energy_uwh"])
        self.assertEqual(missing["missing_energy"], ["BAT1"])
        missing_issues = pm.validate_preflight(
            pm.capture_dynamic(self.paths), static
        )
        self.assertTrue(any("BAT1" in issue for issue in missing_issues))

    def test_suspend_residency_unavailable_and_deepest_positive(self) -> None:
        start_cpuidle = pm.capture_cpuidle(self.paths)
        end_cpuidle = {
            cpu: [dict(state) for state in states]
            for cpu, states in start_cpuidle.items()
        }
        for states in end_cpuidle.values():
            states[1]["time_us"] = 5_000_000 + 4_000_000
        self.assertEqual(
            pm.residency_for_run(start_cpuidle, end_cpuidle, 900.0, "suspend"),
            {},
        )
        normal = pm.residency_for_run(start_cpuidle, end_cpuidle, 20.0, "idle")
        deepest, pct = pm.deepest_cstate(start_cpuidle, normal)
        self.assertEqual(deepest, "C6")
        self.assertGreater(pct, 0)
        no_delta = {
            cpu: [
                {**state, "time_us": 0}
                for state in start_cpuidle[cpu]
            ]
            for cpu in start_cpuidle
        }
        zero_residency = pm.cpuidle_residency(start_cpuidle, no_delta, 20.0)
        self.assertEqual(pm.deepest_cstate(start_cpuidle, zero_residency), (None, None))
        suspend_summary = self._summary(
            scenario="suspend",
            powertop_result={
                "available": False,
                "requested_seconds": 0,
                "error": "not run for suspend",
            },
        )
        self.assertIn("C-state residency: n/a (suspend)", suspend_summary)

    def test_unreadable_ac_online_fails_preflight(self) -> None:
        static = pm.capture_static(self.paths, commands=False)
        write(self.machine.sys / "class/power_supply/AC/online", "unknown")
        battery = pm.read_battery(self.paths)
        self.assertIsNone(battery["ac_online"])
        self.assertEqual(battery["mains"][0]["online"], None)
        issues = pm.validate_preflight(pm.capture_dynamic(self.paths), static)
        self.assertTrue(any("AC online status is unreadable" in issue for issue in issues))
        post = pm.validate_postflight(
            pm.capture_dynamic(self.paths),
            pm.capture_dynamic(self.paths),
            static,
            900.0,
            0.0,
            900,
            False,
            "idle",
        )
        self.assertTrue(any("AC online status at the end is unreadable" in issue for issue in post))

    def test_brightness_none_and_device_set_changes(self) -> None:
        static = pm.capture_static(self.paths, commands=False)
        bl = self.machine.sys / "class/backlight/intel_backlight"
        saved_brightness = (bl / "brightness").read_text()
        (bl / "brightness").unlink()
        start = pm.capture_dynamic(self.paths)
        issues = pm.validate_preflight(start, static)
        self.assertTrue(any("backlight intel_backlight has unreadable" in issue for issue in issues))
        write(bl / "brightness", saved_brightness)
        (bl / "max_brightness").unlink()
        start = pm.capture_dynamic(self.paths)
        issues = pm.validate_preflight(start, static)
        self.assertTrue(any("backlight intel_backlight has unreadable" in issue for issue in issues))

        base = {
            "brightness": 500,
            "actual_brightness": 500,
            "bl_power": 0,
        }
        issues = pm.brightness_unchanged(
            {"intel_backlight": dict(base)}, {"intel_backlight": dict(base)}
        )
        self.assertEqual(issues, [])
        changed = {**base, "brightness": None}
        self.assertTrue(
            any(
                "brightness changed" in issue
                for issue in pm.brightness_unchanged(
                    {"intel_backlight": dict(base)},
                    {"intel_backlight": changed},
                )
            )
        )
        added = pm.brightness_unchanged(
            {"intel_backlight": dict(base)},
            {
                "intel_backlight": dict(base),
                "acpi_video0": dict(base),
            },
        )
        self.assertTrue(any("acpi_video0 appeared" in issue for issue in added))
        removed = pm.brightness_unchanged(
            {
                "intel_backlight": dict(base),
                "acpi_video0": dict(base),
            },
            {"intel_backlight": dict(base)},
        )
        self.assertTrue(any("acpi_video0 disappeared" in issue for issue in removed))

    def test_wakeup_delta_filters_zero_and_negative(self) -> None:
        start = {
            "active": {"active_count": 10, "event_count": 10, "wakeup_count": 1,
                       "expire_count": 0, "total_time": 10, "prevent_suspend_time": 0},
            "idle": {"active_count": 5, "event_count": 5, "wakeup_count": 0,
                     "expire_count": 0, "total_time": 5, "prevent_suspend_time": 0},
            "reset": {"active_count": 8, "event_count": 8, "wakeup_count": 2,
                      "expire_count": 0, "total_time": 8, "prevent_suspend_time": 0},
        }
        end = {
            "active": {"active_count": 15, "event_count": 20, "wakeup_count": 2,
                       "expire_count": 0, "total_time": 20, "prevent_suspend_time": 0},
            "idle": {"active_count": 5, "event_count": 5, "wakeup_count": 0,
                     "expire_count": 0, "total_time": 5, "prevent_suspend_time": 0},
            "reset": {"active_count": 2, "event_count": 1, "wakeup_count": 0,
                      "expire_count": 0, "total_time": 1, "prevent_suspend_time": 0},
        }
        rows = pm.wakeup_delta(start, end)
        self.assertEqual([row["name"] for row in rows], ["active"])

    def test_hdparm_receives_device_node_path(self) -> None:
        write(self.machine.sys / "block/sda/device/model", "TESTDISK")
        write(self.root / "dev/sda", "")
        calls = []

        def fake_run(cmd, **kwargs):
            calls.append(cmd)
            return subprocess.CompletedProcess(cmd, 0, stdout="ok", stderr="")

        def fake_which(name):
            return "/usr/bin/hdparm" if name == "hdparm" else None

        with mock.patch.object(pm.shutil, "which", side_effect=fake_which), \
                mock.patch.object(pm.subprocess, "run", side_effect=fake_run):
            captured = pm.capture_commands(self.paths)
        device = str(self.root / "dev/sda")
        self.assertEqual(
            calls,
            [
                ["/usr/bin/hdparm", "-B", device],
                ["/usr/bin/hdparm", "-C", device],
            ],
        )
        self.assertIn(device, captured["files"]["hdparm.txt"])

    def test_zero_wifi_radios_passes_with_inactive_note(self) -> None:
        shutil.rmtree(self.machine.sys / "class/rfkill/rfkill0")
        static = pm.capture_static(self.paths, commands=False)
        start = pm.capture_dynamic(self.paths)
        self.assertEqual(start["rfkill"]["wifi_devices"], [])
        self.assertEqual(start["rfkill"]["wifi_state"], "inactive")
        self.assertIn("no Wi-Fi radio", start["rfkill"]["wifi_note"])
        self.assertEqual(pm.validate_preflight(start, static), [])
        summary = self._summary()
        self.assertIn("Wi-Fi: inactive (no wlan radio found)", summary)

    def test_snapshot_requires_root_without_test_root(self) -> None:
        out = self.root / "out"
        err = io.StringIO()
        with mock.patch.object(pm.os, "geteuid", return_value=1000), \
                contextlib.redirect_stderr(err), contextlib.redirect_stdout(io.StringIO()):
            code = pm.main(
                [
                    "snapshot",
                    "--sysfs-root",
                    str(self.machine.sys),
                    "--proc-root",
                    str(self.machine.proc),
                    "--out",
                    str(out),
                ]
            )
        self.assertEqual(code, 2)
        self.assertIn("must be run as root", err.getvalue())
        with mock.patch.object(pm.os, "geteuid", return_value=1000), \
                contextlib.redirect_stdout(io.StringIO()):
            code = pm.main(
                [
                    "snapshot",
                    "--sysfs-root",
                    str(self.machine.sys),
                    "--proc-root",
                    str(self.machine.proc),
                    "--root",
                    str(self.root),
                    "--out",
                    str(out),
                ]
            )
        self.assertEqual(code, 0)

    def _release_root(self) -> Path:
        root = self.root / "release-root"
        session = root / "etc/systemd/system/carrel-session.service"
        write(session, "[Service]\nExecStart=/usr/bin/cage -d -- /usr/bin/carrel-shell\n")
        getty = root / "etc/systemd/system/getty@.service"
        getty.parent.mkdir(parents=True, exist_ok=True)
        getty.symlink_to("/dev/null")
        write(root / "var/lib/dpkg/status", "")
        return root

    def test_check_image_release_dropins_and_execstart(self) -> None:
        root = self._release_root()
        failures: list[str] = []
        ci.check_root_slot(root, "test", False, failures)
        self.assertEqual(failures, [])

        dropin = root / "usr/lib/systemd/system/carrel-session.service.d/evil.conf"
        write(dropin, "[Service]\nExecStart=/bin/true\n")
        failures = []
        ci.check_root_slot(root, "test", False, failures)
        self.assertTrue(any("drop-in in /usr/lib/systemd/system" in f for f in failures))
        dropin.unlink()
        dropin.parent.rmdir()

        session = root / "etc/systemd/system/carrel-session.service"
        write(
            session,
            "[Service]\n"
            "ExecStart=/usr/bin/cage -d -- /usr/bin/carrel-shell\n"
            "ExecStart=/usr/bin/cage -s -d -- /usr/bin/carrel-shell\n",
        )
        failures = []
        ci.check_root_slot(root, "test", False, failures)
        self.assertTrue(any("enables cage -s" in f for f in failures))
        write(
            session,
            "[Service]\n"
            "ExecStart=/usr/bin/cage -d -- /usr/bin/carrel-shell\n"
            "ExecStart=/bin/false\n",
        )
        failures = []
        ci.check_root_slot(root, "test", False, failures)
        self.assertTrue(any("final ExecStart is not the release one" in f for f in failures))

    def test_check_image_release_filename_scan(self) -> None:
        root = self._release_root()
        write(root / "usr/share/power_measure.py", "")
        write(root / "usr/bin/check-image", "")
        failures: list[str] = []
        ci.check_root_slot(root, "test", False, failures)
        joined = "\n".join(failures)
        self.assertIn("power_measure.py", joined)
        self.assertIn("check-image", joined)

    def test_powertop_failure_recorded_in_summary(self) -> None:
        result = pm.run_powertop(self.root / "powertop", 0)
        self.assertFalse(result["available"])
        self.assertIn("--powertop-seconds 0", result["error"])
        directory = self.root / "pt"
        directory.mkdir()
        with mock.patch.object(pm.shutil, "which", return_value="/usr/bin/powertop"), \
                mock.patch.object(
                    pm.subprocess,
                    "run",
                    return_value=subprocess.CompletedProcess([], 1),
                ):
            failed = pm.run_powertop(directory, 30)
        self.assertTrue(failed["available"])
        self.assertIn("exited with code 1", failed["error"])
        summary = self._summary(
            powertop_result={
                "available": True,
                "requested_seconds": 30,
                "error": "powertop exited with code 1",
            }
        )
        self.assertIn("Powertop post-window (30 s): FAILED - powertop exited with code 1", summary)
        disabled = self._summary(
            powertop_result={
                "available": False,
                "requested_seconds": 0,
                "error": "disabled (--powertop-seconds 0)",
            }
        )
        self.assertIn("Powertop post-window: not run (disabled", disabled)

    def test_cli_snapshot_writes_json_and_summary(self) -> None:
        out = self.root / "out"
        buffer = io.StringIO()
        with contextlib.redirect_stdout(buffer):
            code = pm.main(
                [
                    "snapshot",
                    "--sysfs-root",
                    str(self.machine.sys),
                    "--proc-root",
                    str(self.machine.proc),
                    "--root",
                    str(self.root),
                    "--out",
                    str(out),
                    "--label",
                    "test",
                ]
            )
        self.assertEqual(code, 0)
        snapshots = list(out.glob("snapshot-*-test"))
        self.assertEqual(len(snapshots), 1)
        self.assertTrue((snapshots[0] / "snapshot.json").is_file())
        self.assertTrue((snapshots[0] / "snapshot.txt").is_file())
        self.assertTrue((snapshots[0] / "wakeup-sources.txt").is_file())


if __name__ == "__main__":
    unittest.main()
