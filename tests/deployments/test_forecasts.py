"""Reproduce the reference forecasts on synthetic local files only."""

import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
import unittest

import check


class Forecasts(unittest.TestCase):
    def test_every_review_has_a_reproducer(self):
        folder = check.HERE / "forecasts"
        projects = check.manifest()
        ids = {p.stem for p in folder.glob("*.json")}
        self.assertEqual(ids, {p.stem for p in folder.glob("*.yml")})
        self.assertTrue(ids.issubset(projects))
        self.assertEqual({"test_" + item for item in ids}, {
            name for name in dir(self) if re.fullmatch("test_p[0-9]+", name)
        })

    def test_p0445(self):
        # The disposable files stand in for an upgrade, an unused dependency
        # and a residual configuration. No package command is involved.
        folder = check.HERE / "forecasts"
        review = json.loads((folder / "p0445.json").read_bytes(),
                            object_pairs_hook=check.unique)
        self.assertEqual(set(review), {"server"})
        expected = review["server"]
        check.forecast("p0445", "server", check.change_log(expected["preview"]),
                       check.change_log(expected["apply"]))
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            shutil.copyfile(folder / "p0445.yml", root / "site.yml")
            (root / "ansible.cfg").write_text("[defaults]\n")
            (root / "hosts").write_text("server ansible_connection=local\n")
            env = dict(os.environ, ANSIBLE_CONFIG=str(root / "ansible.cfg"),
                       ANSIBLE_HOME=str(root / "ansible"), ANSIBLE_NOCOLOR="1")
            targets = [root / name for name in ("version", "unused", "residual/config")]
            (root / "residual").mkdir()
            initial = [b"1", b"dependency", b"configuration"]
            for path, data in zip(targets, initial):
                path.write_bytes(data)
                path.chmod(0o600)
            final = [b"2", None, None]
            for flags, events, state in (
                (["--check"], expected["preview"], initial),
                ([], expected["apply"], final),
                ([], [], final),
            ):
                proc = subprocess.run(
                    ["ansible-playbook", "-i", "hosts", *flags, "site.yml"],
                    env=env, cwd=root, capture_output=True, text=True, timeout=120,
                )
                self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
                result = re.findall(r"^TASK \[([^\]]+)\].*\nchanged: \[server\]",
                                    proc.stdout, re.MULTILINE)
                self.assertEqual(result, events)
                self.assertRegex(proc.stdout, rf"server +: .*changed={len(events)} +unreachable=0 +failed=0")
                self.assertEqual([p.read_bytes() if p.exists() else None for p in targets], state)
                self.assertRegex(proc.stdout, r"TASK \[Find residual configurations\].*\n" +
                                 ("skipping" if flags else "ok") + r": \[server\]")


if __name__ == "__main__":
    unittest.main()
