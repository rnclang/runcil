"""Synthetic p0445 records only. No playbook, Docker daemon or package operation."""

import hashlib
import json
from pathlib import Path
import tempfile
import unittest

import capture_upgrade
import check
from upgrade.review import observation

TOOLS = """tool apt=2.6.2
tool python3-apt=2.6.0
tool sudo=1.9.13p3-1+deb12u4
ansible-playbook [core 2.22.1]"""
NAMES = ["Check available disk space", "Update APT package cache", "Perform dist upgrade",
         "Autoremove unused packages", "Find residual kernel packages", "Purge residual kernel packages",
         "Check if reboot is required", "Display upgrade summary"]


def state(phase):
    before = phase in ("initial", "preview")
    version = 1 if before else 2
    release = hashlib.sha256(f"{version}\n".encode()).hexdigest()
    lines = [f"begin state {phase}", "pkg charts-core 1 installed install",
             f"pkg charts-tool {version} installed install"]
    if before:
        lines += ["pkg charts-unused 1 installed install", "pkg linux-image-daily-fixture 1 config-files deinstall"]
    return lines + ["/opt/charts-release 0 0 644 2", release + "  /opt/charts-release",
                    "absent /var/run/reboot-required", "d" * 64 + "  /var/lib/apt/lists/t_Packages.lz4",
                    f"end state {phase}"]


def fixture(side):
    lines = [TOOLS, *state("initial")]
    for phase, results in [("preview", "-occ--oo"), ("apply", "ooccocoo"), ("repeat", "ooooo-oo")]:
        lines.append(f"begin {side} {phase}")
        summary = json.dumps(dict(packages_upgraded=phase != "repeat", autoremove_executed=phase != "repeat",
                                  kernels_purged=phase == "apply", reboot_required=False))
        count, skip = results.count("c"), results.count("-")
        plan = phase == "preview"
        if side == "ansible":
            my_names = ["Gathering Facts", *NAMES[:-1], "Build upgrade summary", NAMES[-1]]
            for task, result in zip(my_names, "o" + results[:-1] + "oo"):
                status = {"o": "ok", "c": "changed", "-": "skipping"}[result]
                lines.extend([f"TASK [{task}] ***", f"{status}: [server]"])
            lines += ['"upgrade_summary": ' + summary, f"server : ok={10 - skip} changed={count} "
                      f"unreachable=0 failed=0 skipped={skip} rescued=0 ignored=0"]
        else:
            for task, result in zip(NAMES, results):
                if result != "-":
                    status = "ok" if result == "o" else "planned" if plan else "changed"
                    lines.append(f"{status}  {task}")
            lines.append("upgrade_summary: " + summary)
            recap = f"Success: {9 - count - skip} ok, {0 if plan else count} changed, {skip} skipped, 0 failed"
            if plan:
                lines.append("Dry run: 2 operations planned, 0 steps unknown")
                recap += ", 2 planned, 0 unknown"
            lines.append(recap + " in 0.1s")
        if not plan:
            if side != "ansible":
                lines.append("apt-get update")
            lines.append("index-update")
        for command in ["dist-upgrade", "--purge autoremove"]:
            if plan or side != "ansible":
                lines.append("apt-get --simulate " + command)
            if not plan and (side == "ansible" or phase == "apply"):
                lines.append("apt-get " + command)
        if phase == "apply":
            lines.append("apt-get --purge remove linux-image-daily-fixture")
        lines.extend([f"status {phase} 0", *state(phase)])
    return "\n".join(lines) + "\n"


class Upgrade(unittest.TestCase):
    def setUp(self):
        self.logs = {s: fixture(s) for s in ("ansible", "direct", "converted")}

    def test_complete_comparison(self):
        record = observation(self.logs)
        self.assertEqual(record["id"], "p0445")
        self.assertEqual(record["controller"], check.controllers(check.manifest())["p0445"])
        self.assertEqual(record["ansible"], record["converted"])
        self.assertNotEqual(record["direct"]["server"]["preview"][2], record["direct"]["server"]["apply"][2])

    def test_bad_observations(self):
        for side, old, new in [
            ("ansible", "core 2.22.1", "core 2.22.2"),
            ("ansible", "skipping: [server]", "ok: [server]"),
            ("ansible", "failed=0", "failed=1"),
            ("direct", "end state initial", "end state apply"),
            ("direct", "apt-get --simulate dist-upgrade", "apt-get dist-upgrade"),
            ("direct", "index-update", "index-update\nindex-update"),
            ("direct", "0 steps unknown", "1 step unknown"),
            ("direct", "Success: 4 ok", "Success: 3 ok"),
            ("converted", "Success: 4 ok", "Success: 5 ok"),
            ("direct", "charts-tool 2", "charts-tool 1"),
            ("converted", "status repeat 0", "status repeat 1"),
            ("converted", "Perform dist upgrade", "unrelated step"),
            ("converted", "apt-get --purge remove", "apt-get remove"),
            ("converted", "skipped, 0 failed", "skipped, 1 failed"),
            ("converted", '"kernels_purged": false', '"kernels_purged": true'),
            ("converted", '"packages_upgraded": true', '"packages_upgraded": 1'),
            ("converted", "begin state apply", "begin state apply\nextra file"),
        ]:
            with self.subTest(side=side, old=old):
                self.assertIn(old, self.logs[side])
                log = self.logs[side].replace(old, new, 1)
                with self.assertRaises(ValueError):
                    observation({**self.logs, side: log})

    def test_same_wrong_result_is_no_match(self):
        with self.assertRaises(ValueError):
            observation({k: v.replace("0 0 644 2", "0 0 777 2") for k, v in self.logs.items()})

    def test_wrong_playbook_and_unreviewed_notes(self):
        with tempfile.TemporaryDirectory() as work:
            source = Path(work) / "upgrade.yml"
            source.write_text("- hosts: localhost\n")
            with self.assertRaisesRegex(ValueError, "pinned"):
                capture_upgrade.inputs(source, Path(work))
        with self.assertRaisesRegex(ValueError, "report"):
            capture_upgrade.review_notes("an extra note\n")


if __name__ == "__main__":
    unittest.main()
