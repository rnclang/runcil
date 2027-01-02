"""Self-contained negative controls. CI reads no public playbooks or real keys."""

import base64
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import capture_ssh
from capture import git_blob
import check
from ssh import controller, review


def reference(phase):
    status = "ok" if phase == "repeat" else "changed"
    lines = ["TASK [Gathering Facts] ***", "ok: [test_server]"]
    for title in [review.ACCOUNT, review.DIRECTORY, review.KEY]:
        lines.append(f"TASK [sshd : {title}] ***")
        for user in ["fixturea", "fixtureb"]:
            lines.append(f"{status}: [test_server] => (item={{'key': '{user}', 'value': {{}}}})")
    lines += [f"TASK [sshd : {review.CONFIG}] ***", f"{status}: [test_server]"]
    if phase != "repeat":
        lines += ["RUNNING HANDLER [sshd : restart sshd] ***", "changed: [test_server]"]
    counts = "ok=5 changed=0" if phase == "repeat" else "ok=6 changed=5"
    lines.append(f"test_server : {counts} unreachable=0 failed=0 skipped=0 rescued=0 ignored=0")
    return "\n".join(lines)


def events(phase):
    """The account commands, visible actions and native accounting are checked separately."""
    active = phase != "repeat"
    log = []

    def step(op, args=None, title=None, index=None, changed=False, skipped=False, depth=2):
        fields = dict(operation=op, title=title, index=index, depth=depth)
        if not skipped and op != "sshd":
            log.append(dict(event="started", args=args or {}, **fields))
        result = dict(skipped=skipped, changed=changed, succeeded=not skipped,
                      failed=False, attempts=int(not skipped))
        state = "planned" if changed and phase == "preview" else None
        log.append(dict(event="finished", result=result, state=state, **fields))

    step("facts", depth=0)
    log.append(dict(event="started", operation="sshd", depth=0))
    step("fail", skipped=True)
    for i, user in enumerate(["fixturea", "fixtureb"]):
        step("facts")
        step("exec", dict(cmd=["getent", "passwd", user], readOnly=True, okCodes=[0, 2]))
        if active:
            step("fs.stat")
            step("exec", dict(cmd=["/bin/busybox", "adduser", "-D", user], okCodes=[0],
                              readOnly=False), changed=True)
        else:
            step("exec", dict(cmd=["/bin/busybox", "test", "-e", "/home/" + user]))
        step("group", changed=active)
        step("ensureAccount", {"name": user}, review.ACCOUNT, i, active, depth=1)
    for i, user in enumerate(["fixturea", "fixtureb"]):
        step("directory", dict(path=f"/home/{user}/.ssh", state="present", group=user,
                               owner=user, fullMode=448), review.DIRECTORY, i, active, depth=1)
    for i, user in enumerate(["fixturea", "fixtureb"]):
        content = {"$bytes": base64.b64encode(user.encode()).decode()}
        step("file", dict(path=f"/home/{user}/.ssh/authorized_keys", state="present", group=user,
                          owner=user, mode=256, content=content), review.KEY, i, active, depth=1)
    step("file", dict(path="/etc/ssh/sshd_config", state="present", content={"$bytes": "Y2Zn"}),
         review.CONFIG, changed=active, depth=1)
    step("sshd", changed=active, depth=0)
    if active:
        step("service.restart", dict(name="sshd", manager=None), review.RESTART, changed=True, depth=1)
    for _ in range(11 if active else 13):
        step("fail", skipped=True)
    log.append(dict(event="end", status="success"))
    return "\n".join(map(json.dumps, log)) + (
        "\nDry run: 8 operations planned, 0 steps unknown" if phase == "preview" else "")


def snapshot(phase):
    lines = [f"state {phase}"]
    applied = phase in ("apply", "repeat")
    for i, user in enumerate(["fixturea", "fixtureb"]):
        if not applied:
            lines.append(f"absent {user}")
            continue
        uid = 1000 + i
        lines += [f"{user}:x:{uid}:{uid}::/home/{user}:/bin/sh", f"{user}:x:{uid}:",
                  f"directory 2755 {user} {user} /home/{user}",
                  f"directory 700 {user} {user} /home/{user}/.ssh",
                  f"regular file 400 {user} {user} /home/{user}/.ssh/authorized_keys",
                  f"{review.KEYS[i]}  /home/{user}/.ssh/authorized_keys"]
    lines += ["regular file 644 root root /etc/ssh/sshd_config",
              f"{review.RENDERED if applied else review.ORIGINAL}  /etc/ssh/sshd_config",
              "service started", f"end state {phase}"]
    return "\n".join(lines)


def log(side):
    lines = [snapshot("initial")]
    if side == "ansible":
        lines.insert(0, "controller 2.11.12 3.8.20")
    for phase in ["preview", "apply", "repeat"]:
        lines += [f"begin {side} {phase}", (reference if side == "ansible" else events)(phase),
                  f"status {phase} 0", "service restarted" if phase == "apply" else "service unchanged",
                  snapshot(phase)]
    return "\n".join(lines) + "\n"


class SshDeployment(unittest.TestCase):
    def setUp(self):
        digests = [hashlib.sha256(data).hexdigest() for data in (b"fixturea", b"fixtureb", b"cfg")]
        replacement = patch.multiple(review, KEYS=digests[:2], RENDERED=digests[2])
        replacement.start()
        self.addCleanup(replacement.stop)
        self.logs = {side: log(side) for side in check.SIDES}

    def test_all_items(self):
        item = review.observation(self.logs)
        self.assertEqual(item["id"], "p0070")
        self.assertEqual(item["controller"], check.controllers(check.manifest())["p0070"])
        phases = item["ansible"]["test_server"]
        self.assertEqual(phases["preview"][2], phases["apply"][2])
        self.assertNotEqual(phases["apply"][2], check.EMPTY)
        self.assertEqual(phases["repeat"][2], check.EMPTY)

    def test_facts_before_role(self):
        lines = events("apply").splitlines()
        facts, role = lines[:2], lines[2:]
        for variant in (role, facts + facts + role, role[:1] + facts + role[1:],
                        [s.replace('"facts"', '"message"') for s in facts] + role,
                        [facts[0].replace('"depth": 0', '"depth": 2'), facts[1]] + role):
            with self.subTest(first=variant[0]), self.assertRaises(ValueError):
                review.runcil("\n".join(variant), "apply")

    def test_reject_drift(self):
        for side, before, after in [
            ("ansible", "'key': 'fixturea'", "'key': 'fixtureb'"),
            ("ansible", "changed=5", "changed=4"),
            ("ansible", "RUNNING HANDLER", "TASK"),
            ("ansible", "status apply 0", "status apply 1"),
            ("direct", "service unchanged", "service restarted"),
            ("converted", "service restarted", "service unchanged"),
            ("direct", "begin direct repeat", "missing"),
            ("direct", '"index": 0', '"index": 1'),
            ("converted", '"state": "planned"', '"state": null'),
            ("direct", '"fullMode": 448', '"fullMode": 493'),
            ("converted", '"$bytes": "Y2Zn"', '"$bytes": "YmFk"'),
            ("direct", '"adduser"', '"useradd"'),
            ("converted", "8 operations planned", "7 operations planned"),
            ("direct", '"status": "success"', '"status": "failed"'),
            ("converted", "absent fixtureb", "absent fixturea"),
        ]:
            with self.subTest(side=side, before=before):
                self.assertIn(before, self.logs[side])
                with self.assertRaises(ValueError):
                    review.observation({**self.logs, side: self.logs[side].replace(before, after, 1)})
        for before in ["directory 2755", "regular file 400", review.RENDERED, review.KEYS[0]]:
            with self.subTest(all_paths=before), self.assertRaises(ValueError):
                review.observation({k: v.replace(before, "different") for k, v in self.logs.items()})

    def test_only_reviewed_inputs(self):
        self.assertEqual(len(capture_ssh.LOGIC), 5)
        project = check.manifest()["p0070"]
        self.assertEqual(capture_ssh.LOGIC[project["playbook"]], project["blob"])
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            data = {name: name.encode() for name in capture_ssh.LOGIC}
            blobs = {name: git_blob(text) for name, text in data.items()}
            for name, text in data.items():
                path = root / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(text)
            project["blob"] = blobs[project["playbook"]]
            with patch.object(capture_ssh, "LOGIC", blobs), patch.object(
                    check, "manifest", return_value={"p0070": project}):
                sources = capture_ssh.sources(root)
                self.assertEqual(set(sources), {*data, capture_ssh.DATA})
                self.assertEqual(hashlib.sha256(sources[capture_ssh.DATA]).hexdigest(), capture_ssh.SYNTHETIC)
                for name, text in data.items():
                    path = root / name
                    path.write_bytes(text + b"\n")
                    with self.assertRaisesRegex(ValueError, "wrong p0070 blob"):
                        capture_ssh.sources(root)
                    path.write_bytes(text)
                extra = root / capture_ssh.DATA
                extra.parent.mkdir()
                extra.write_text("unreviewed")
                with self.assertRaisesRegex(ValueError, "exactly"):
                    capture_ssh.sources(root)
                extra.unlink()
                extra.symlink_to(root / project["playbook"])
                with self.assertRaisesRegex(ValueError, "symlink"):
                    capture_ssh.sources(root)
        with self.assertRaisesRegex(ValueError, "report"):
            capture_ssh.review_notes("an extra note\n")

    def test_reject_a_different_or_missing_reference(self):
        for marker in ["", "controller 2.11.12 3.10.22", "controller 2.13.2 3.8.20",
                       "controller 2.11.12 3.8.20\ncontroller 2.11.12 3.8.20",
                       "controller 2.22.1 3.14.11"]:
            logs = {**self.logs, "ansible": self.logs["ansible"].replace(
                "controller 2.11.12 3.8.20", marker)}
            with self.subTest(marker=marker), self.assertRaisesRegex(ValueError, "controller"):
                review.observation(logs)
        current = review.observation(logs, current=True)
        self.assertEqual(current["controller"], {"core": "2.22.1", "pin": None})
        with self.assertRaisesRegex(ValueError, "controller"):
            review.observation(self.logs, current=True)

    def test_controller_inputs_match_the_lock(self):
        with tempfile.TemporaryDirectory() as work:
            packages = Path(work)
            deps = {"python@linux/amd64": "image"}
            for name in ("Pipfile.lock", "dependency.whl"):
                deps[name] = hashlib.sha256(name.encode()).hexdigest()
                (packages / name).write_bytes(name.encode())
            files = controller.inputs(packages, deps)
            self.assertEqual(set(files), {"dependency.whl", "SHA256SUMS"})
            self.assertEqual(files["SHA256SUMS"], f"{deps['dependency.whl']}  dependency.whl\n".encode())
            for name in ("Pipfile.lock", "dependency.whl"):
                with self.subTest(name=name):
                    path = packages / name
                    path.write_bytes(b"other")
                    with self.assertRaisesRegex(ValueError, "wrong content"):
                        controller.inputs(packages, deps)
                    path.unlink()
                    with self.assertRaisesRegex(ValueError, "regular file"):
                        controller.inputs(packages, deps)
                    path.write_bytes(name.encode())


if __name__ == "__main__":
    unittest.main()
