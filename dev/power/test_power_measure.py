#!/usr/bin/env python3
"""Unit tests for dev/power/power-measure (run with python3 -m unittest)."""

from __future__ import annotations

import contextlib
import importlib.machinery
import importlib.util
import io
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).with_name("power-measure")
loader = importlib.machinery.SourceFileLoader("power_measure", str(SCRIPT))
spec = importlib.util.spec_from_loader("power_measure", loader)
pm = importlib.util.module_from_spec(spec)
loader.exec_module(pm)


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
