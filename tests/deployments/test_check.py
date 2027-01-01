"""Black-box checks of the Linux deployment report and release decision."""

from collections import Counter
import copy
import csv
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
COMMAND = [sys.executable, "-B", str(HERE / "check.py")]
MANIFEST = HERE / "projects.tsv"


def run(*args, command=COMMAND):
    return subprocess.run(command + list(args), cwd=ROOT, capture_output=True, text=True)


def digest(s):
    return hashlib.sha256(s.encode()).hexdigest()


def proof(item, count, revision, blob):
    hosts = [f"node-{n}" for n in range(count)]
    machine = {}
    for host in hosts:
        # State and intended changes can differ from host to host.
        before, after = digest("before" + host), digest("after" + host)
        delta, empty = digest("delta" + host), digest("")
        machine[host] = {
            "preview": [before, before, delta, 0],
            "apply": [before, after, delta, 0],
            "repeat": [after, after, empty, 0],
        }
    return {
        "id": item, "blob": blob, "status": "measured", "hosts": hosts,
        "revision": revision,
        "ansible": machine, "direct": copy.deepcopy(machine),
        "converted": copy.deepcopy(machine),
        "unresolved": [], "omitted": [],
    }


class Delivery(unittest.TestCase):
    def test_selected_cases_were_screened_before_conversion(self):
        def read(name):
            with (HERE / name).open() as source:
                return list(csv.DictReader(source, delimiter="\t"))

        screened = read("screen.tsv")
        projects = read("projects.tsv")
        self.assertEqual(len(screened), 545)
        self.assertEqual(len(set(row["id"] for row in screened)), len(screened))
        self.assertEqual(len(set(row["source"] for row in screened)), len(screened))
        selected = [row for row in screened if row["decision"] == "selected"]
        self.assertEqual(len(selected), len(projects))
        self.assertEqual([r["decision"] for r in screened[280:]], ["reserve"] * 265)
        owners, families = set(), Counter()
        for decision, project in zip(selected, projects):
            for field in ("id", "group", "goal"):
                self.assertEqual(decision[field], project[field])
            source = "\t".join(project[k] for k in ("project", "revision", "playbook", "blob"))
            self.assertEqual(decision["source"], digest(source))
            owners.add(project["project"].split("/")[0].lower())
            families[project["group"], project["goal"]] += 1
        self.assertEqual(len(owners), len(projects))
        self.assertLessEqual(max(families.values()), 4)

    def test_release_plan_requires_the_report(self):
        workflow = (ROOT / ".github/workflows/release.yml").read_text()
        plan = workflow.split("\n  plan:", 1)[1].split("\n  signature:", 1)[0]
        check = "python3 -B tests/deployments/check.py --require"
        guard = "if: github.event_name == 'push' && github.ref == 'refs/tags/v0.1.0'"
        self.assertIn(guard + "\n        run: " + check, plan)
        self.assertLess(plan.index(check), plan.index("id: parts"))
        self.assertNotIn("continue-on-error", plan)
        self.assertIn("python3 -B tests/deployments/test_check.py",
                      (ROOT / ".github/workflows/ci.yml").read_text())

    def test_report_is_bound_to_the_source(self):
        path = "tests/deployments/"
        with tempfile.TemporaryDirectory() as work:
            checkout = Path(work)
            harness = checkout / path
            harness.mkdir(parents=True)
            test = harness / "check.py"
            test.write_bytes((HERE / "check.py").read_bytes())

            def git(*args):
                subprocess.run(["git", *args], cwd=work, check=True)

            def stamp():
                git("add", ".")
                return subprocess.check_output(
                    [sys.executable, "-B", str(test), "--inputs"], cwd=work
                )

            git("init", "-q")
            initial = stamp()
            (harness / "evidence.json").write_text("{}")
            self.assertEqual(stamp(), initial)
            (checkout / "toolchain.lock").write_text("new parts")
            self.assertNotEqual(stamp(), initial)


class Acceptance(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        source = run("--inputs")
        assert source.returncode == 0, source.stderr
        cases = []
        for line in MANIFEST.read_text().splitlines()[1:]:
            item, _, _, size, _, revision, _, blob = line.split("\t")
            cases.append(proof(item, int(size), revision, blob))
        cls.report = {"inputs": source.stdout.strip(), "cases": cases}

    def setUp(self):
        self.data = copy.deepcopy(self.report)
        self.cases = self.data["cases"]
        self.first = self.cases[0]
        self.multi = next(c for c in self.cases if len(c["hosts"]) > 1)

    def verify(self, *args, passed=False, fault=None, command=COMMAND):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "report.json"
            logs = path.parent / "traces"
            logs.mkdir()
            entries = []
            for case in self.cases:
                raw = json.dumps(case).encode()
                item = case["id"]
                (logs / (item + ".json")).write_bytes(raw)
                entries.append({"id": item, "log": hashlib.sha256(raw).hexdigest()})
            trace = logs / (entries[0]["id"] + ".json")
            if fault == "omit":
                trace.unlink()
            if fault == "modify":
                trace.write_bytes(trace.read_bytes() + b" ")
            if fault == "swap":
                entries[0]["log"] = entries[1]["log"]
            path.write_text(json.dumps({"inputs": self.data["inputs"], "cases": entries}))
            got = run("--evidence", str(path), "--require", *args, command=command)
        if passed:
            self.assertEqual(got.returncode, 0, got.stderr)
        else:
            self.assertNotEqual(got.returncode, 0, got.stdout)
        return got.stdout + got.stderr

    def test_each_observation_has_a_matching_file(self):
        for fault in ("omit", "modify", "swap"):
            self.verify(fault=fault)

    def test_rev_and_entry_must_both_match(self):
        self.first["revision"] = "0" * 40
        self.verify()

    def test_repeated_issue_is_not_distinct(self):
        self.residual(["fleet", "app"])
        first, second = [c for c in self.cases if c["status"] == "edge"]
        second["issue"] = first["issue"]
        self.verify()

    def test_failed_attempt_is_mandatory(self):
        self.residual(["fleet"])
        next(c for c in self.cases if c["status"] == "edge")["failure"] = ""
        self.verify()

    def test_denominator(self):
        self.assertIn("80/80", self.verify(passed=True))
        self.assertEqual(len(self.cases), 80)
        for action in ("drop", "duplicate", "foreign", "blob", "stale"):
            with self.subTest(action=action):
                self.setUp()
                if action == "drop":
                    self.cases.pop()
                elif action == "duplicate":
                    self.cases[-1] = self.first
                elif action == "foreign":
                    self.first["id"] = "alien"
                elif action == "blob":
                    self.first["blob"] = "0" * 40
                else:
                    self.data["inputs"] = "a" * 64
                self.verify()

    def test_all_phases_and_hosts(self):
        for path in ("ansible", "direct", "converted"):
            for phase in ("preview", "apply", "repeat"):
                with self.subTest(path=path, phase=phase):
                    self.setUp()
                    del self.multi[path]["node-1"][phase]
                    self.verify()
            self.setUp()
            del self.multi[path]["node-1"]
            self.verify()
        self.setUp()
        self.multi["hosts"] = ["node-0"]
        for path in ("ansible", "direct", "converted"):
            self.multi[path] = {"node-0": self.multi[path]["node-0"]}
        self.verify()

    def forecast(self):
        # The controller skips a command in check mode. Its output enables
        # the last change during apply. Both Runcil paths must do the same.
        case = next(c for c in self.cases if c["id"] == "p0445")
        case["hosts"] = ["server"]
        preview = "Perform dist upgrade\nAutoremove unused packages\n"
        apply = preview + "Purge residual kernel packages\n"
        for side in ("ansible", "direct", "converted"):
            host = case[side].pop("node-0")
            case[side]["server"] = host
            host["preview"][2] = digest(preview)
            host["apply"][2] = digest(apply)
        return case

    def test_reference_forecast_is_checked_per_phase(self):
        self.forecast()
        self.verify(passed=True)

    def test_a_documented_difference_cannot_hide_a_mismatch(self):
        for side in ("direct", "converted"):
            for phase in ("preview", "apply", "repeat"):
                with self.subTest(side=side, phase=phase):
                    self.setUp()
                    host = self.forecast()[side]["server"]
                    host[phase][2] = digest("a different change")
                    self.verify()

    def test_a_difference_needs_its_own_host_and_ordered_changes(self):
        for fault in ("project", "host", "preview", "apply", "empty"):
            with self.subTest(fault=fault):
                self.setUp()
                case = self.forecast()
                if fault == "host":
                    case["hosts"] = ["other"]
                other = next(c for c in self.cases if c is not case and len(c["hosts"]) == 1)
                for side in ("ansible", "direct", "converted"):
                    host = case[side]["server"]
                    if fault == "project":
                        other[side]["node-0"] = copy.deepcopy(host)
                    elif fault == "host":
                        case[side]["other"] = case[side].pop("server")
                    elif fault == "empty":
                        host["preview"][2] = digest("")
                    else:
                        host[fault][2] = digest("Autoremove unused packages\nPerform dist upgrade\n")
                self.verify()

    def reviewed_repeat(self):
        # The second host has the ordinary empty repeat. Do not approve
        # any project in the real checkout with these synthetic traces.
        actions = json.loads((HERE / "forecasts/examples/stable.json").read_bytes())["server"]
        apply = actions["apply"]
        repeat = actions["repeat"]
        host = "node-0"
        for side in ("ansible", "direct", "converted"):
            phases = self.multi[side][host]
            for phase in ("preview", "apply"):
                phases[phase][2] = digest("".join(action + "\n" for action in apply))
            phases["repeat"][2] = digest("".join(action + "\n" for action in repeat))
        return {host: actions}

    def verify_repeat(self, notes, *, passed=False, test="file"):
        with tempfile.TemporaryDirectory() as work:
            checkout = Path(work)
            harness = checkout / "tests/deployments"
            reviews = harness / "forecasts"
            reviews.mkdir(parents=True)
            for name in ("check.py", "projects.tsv"):
                (harness / name).write_bytes((HERE / name).read_bytes())
            stem = self.multi["id"] + ".repeat"
            (reviews / (stem + ".json")).write_text(json.dumps(notes))
            if test != "missing":
                example = HERE / "forecasts/examples/stable.yml"
                path = reviews / (stem + ".yml")
                if test == "link":
                    path.symlink_to(example)
                else:
                    path.write_bytes(example.read_bytes() if test == "file" else b"")
            for cmd in (["init", "-q"], ["add", "."]):
                subprocess.run(["git", *cmd], cwd=checkout, check=True)
            command = [sys.executable, "-B", str(harness / "check.py")]
            stamp = run("--inputs", command=command)
            self.assertEqual(stamp.returncode, 0, stamp.stderr)
            self.data["inputs"] = stamp.stdout.strip()
            self.verify(passed=passed, command=command)

    def test_reviewed_repeat_uses_the_same_final_state(self):
        self.verify_repeat(self.reviewed_repeat(), passed=True)

    def test_repeat_needs_its_own_host_and_ordered_actions(self):
        for test in ("missing", "link", "empty"):
            with self.subTest(test=test):
                self.verify_repeat(self.reviewed_repeat(), test=test)
        for key in ("host", "apply", "repeat", "reason", "empty", "extra", "omitted", "duplicate"):
            with self.subTest(key=key):
                notes = self.reviewed_repeat()
                if key == "host":
                    notes["node-1"] = notes.pop("node-0")
                elif key == "reason":
                    notes["node-0"][key] = " "
                elif key == "empty":
                    notes["node-0"]["repeat"] = []
                elif key == "extra":
                    notes["node-1"] = notes["node-0"]
                elif key == "omitted":
                    notes["node-0"]["repeat"].pop()
                elif key == "duplicate":
                    notes["node-0"]["repeat"].append("Discard")
                else:
                    notes["node-0"][key].reverse()
                self.verify_repeat(notes)

    def test_review_never_allows_drift_or_a_different_repeat(self):
        for index, value in [(0, digest("other start")), (1, digest("drift")),
                             (2, digest("wrong actions")), (2, digest("")), (3, 1)]:
            for sides in [("ansible", "direct", "converted"), ("direct",), ("converted",)]:
                with self.subTest(index=index, sides=sides):
                    self.setUp()
                    notes = self.reviewed_repeat()
                    for side in sides:
                        self.multi[side]["node-0"]["repeat"][index] = value
                    self.verify_repeat(notes)

    def test_observations(self):
        for phase, index, value in [
            ("preview", 1, digest("written")),
            ("apply", 0, digest("wrong-start")),
            ("apply", 1, digest("wrong-end")),
            ("apply", 2, digest("different-delta")),
            ("apply", 3, 1),
            ("apply", 3, False),
            ("repeat", 2, digest("changed")),
            ("repeat", 3, None),
        ]:
            with self.subTest(phase=phase, index=index):
                self.setUp()
                self.multi["direct"]["node-1"][phase][index] = value
                self.verify()

    def test_both_implementations_can_be_wrong(self):
        for error in ("preview", "repeat", "no-op", "other-start"):
            self.setUp()
            for path in ("ansible", "direct", "converted"):
                host = self.first[path]["node-0"]
                if error == "preview":
                    host["preview"][1] = digest("drift")
                elif error == "repeat":
                    host["repeat"][2] = digest("write")
                elif error == "other-start":
                    host["apply"][0] = digest("drift")
                else:
                    for phase in host:
                        host[phase] = [digest("one"), digest("one"), digest(""), 0]
            self.verify()

    def test_unmeasured_and_manual_work_cannot_disappear(self):
        for key, value in [("unresolved", ["file"]), ("omitted", ["step"]),
                           ("status", "skipped"), ("status", "unknown")]:
            self.setUp()
            self.first[key] = value
            self.verify()

    def residual(self, groups):
        rows = [s.split("\t") for s in MANIFEST.read_text().splitlines()[1:]]
        for number, group in enumerate(groups):
            index = next(i for i, row in enumerate(rows)
                         if row[1] == group and self.cases[i]["status"] == "measured")
            self.cases[index] = {
                "id": rows[index][0], "blob": rows[index][-1], "status": "edge",
                "blocker": f"special-case-{number}", "priority": "plan" if number < 3 else "stretch",
                "issue": number + 1, "revision": rows[index][5],
                "failure": "The last step did not run on the secondary server.",
            }

    def test_boundary_and_priorities(self):
        self.residual(["server", "app", "fleet", "rollout"])
        self.assertIn("76/80", self.verify(passed=True))
        gaps = [c for c in self.cases if c["status"] == "edge"]
        next(c for c in gaps if c["priority"] == "stretch")["priority"] = "plan"
        self.verify()

    def test_one_group_cannot_hide_behind_an_average(self):
        self.residual(["fleet", "fleet"])
        self.verify()

    def test_repeated_or_common_gap(self):
        self.residual(["fleet", "app"])
        gaps = [c for c in self.cases if c["status"] == "edge"]
        self.verify(passed=True)
        gaps[0]["blocker"] = gaps[1]["blocker"]
        self.verify()
        gaps[0]["status"] = "common"
        gaps[0]["blocker"] = "common-step"
        self.verify()

    def test_residual_allocation(self):
        for count, result in [(0, [0, 0, 0, 0]), (4, [3, 1, 0, 0]), (20, [14, 4, 1, 1]),
                              (40, [28, 8, 2, 2])]:
            self.assertEqual(json.loads(run("--allocate", str(count)).stdout), result)

    def test_missing_evidence(self):
        with tempfile.TemporaryDirectory() as work:
            path = str(Path(work) / "missing.json")
            self.assertNotEqual(run("--evidence", path, "--require").returncode, 0)
            report = run("--evidence", path)
            self.assertEqual(report.returncode, 0, report.stderr)
            self.assertIn("0/80", report.stdout)
            self.assertIn("unmeasured", report.stdout)


if __name__ == "__main__":
    unittest.main()
