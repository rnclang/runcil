"""Black-box checks of the Linux deployment report and release decision."""

from collections import Counter
import copy
import csv
import hashlib
import json
from pathlib import Path
import shutil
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


def synthetic_pins(harness, cases):
    folder = harness / "controllers"
    folder.mkdir()
    for case in cases:
        pin = {key: case[key] for key in ("id", "revision", "blob")}
        pin.update(basis="latest-compatible", core="2.22.1", python="3.13.18",
                   dependencies={"fixture": digest("pinned files")}, reason="test only",
                   limitations="Synthetic controller")
        if case["id"] == "p0088":
            pin["unsupported"] = ["The fixture dependency requires another core"]
        raw = json.dumps(pin)
        (folder / (case["id"] + ".json")).write_text(raw)
        case["controller"] = {"core": pin["core"], "pin": digest(raw)}
        if "unsupported" in pin:
            case["controller"]["unsupported"] = pin["unsupported"]
            case["validation"] = {
                "original": True, "dependencies": pin["dependencies"],
                "warnings": ["Synthetic version warning"], "log": digest("original execution"),
                "checks": "Review installed files, permissions and service state on every host",
                "expected": {h: p["apply"][1] for h, p in case["ansible"].items()},
            }


def stage(checkout):
    subprocess.run(["git", "add", "."], cwd=checkout, check=True)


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


class ControllerPolicy(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.checkout = Path(temp.name)
        self.harness = self.checkout / "tests/deployments"
        self.harness.mkdir(parents=True)
        for name in ("check.py", "projects.tsv", "current.json"):
            shutil.copyfile(HERE / name, self.harness / name)
        self.pins = self.harness / "controllers"
        self.pins.mkdir()
        self.pin = self.pins / "p0595.json"
        source = (HERE / "controllers" / self.pin.name).read_text()
        self.pin.write_text(source)
        self.data = json.loads(source)
        self.command = [sys.executable, "-B", str(self.harness / "check.py")]

    def test_controller_is_specific_to_the_frozen_source(self):
        got = run("--references", command=self.command)
        self.assertEqual(got.returncode, 0, got.stderr)
        self.assertEqual(json.loads(got.stdout), {
            "p0595": {"core": "2.13.2", "pin": digest(self.pin.read_text())}
        })
        for key, value in (("id", "p0070"), ("revision", "0" * 40), ("blob", "0" * 40),
                           ("core", "2.13"), ("core", "2.13.2rc1"), ("python", "3.10.x"),
                           ("basis", "best-result"), ("dependencies", {}), ("dependencies", {"x": ""}),
                           ("reason", " "), ("limitations", None)):
            with self.subTest(key=key):
                self.pin.write_text(json.dumps({**self.data, key: value}))
                self.assertNotEqual(run("--references", command=self.command).returncode, 0)
        self.pin.write_text(json.dumps(self.data)[:-1] + ', "core":"2.13.2"}')
        self.assertNotEqual(run("--references", command=self.command).returncode, 0)
        self.pin.unlink()
        self.pin.symlink_to(HERE / "controllers" / self.pin.name)
        self.assertNotEqual(run("--references", command=self.command).returncode, 0)

    def test_an_unsupported_reference_needs_a_specific_deviation(self):
        for value in (None, True, [], [""], [1], "reviewed"):
            self.pin.write_text(json.dumps({**self.data, "unsupported": value}))
            self.assertNotEqual(run("--references", command=self.command).returncode, 0)
        case = json.loads((HERE / "controllers/p0088.json").read_bytes())
        self.assertEqual(case["core"], "2.17.14")
        for name in ("ansible.posix-2.2.2", "community.general-14.1.0", "community.sops-2.5.2"):
            self.assertTrue(any(name in dep for dep in case["dependencies"]))
        self.assertIn("community.general", " ".join(case["unsupported"]))
        result = run("--references")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(json.loads(result.stdout)["p0088"]["unsupported"], case["unsupported"])
        self.assertNotIn("empirically validated", result.stdout)

    def test_a_pin_can_only_be_added_in_advance(self):
        def git(*args):
            return subprocess.check_output(["git", *args], cwd=self.checkout, text=True).strip()

        git("init", "-q")
        stage(self.checkout)
        # A tree suffices in this synthetic repository. CI passes the base commit.
        base = git("write-tree")

        def verify(accepted):
            stage(self.checkout)
            got = run("--verify-base", base, command=self.command)
            self.assertEqual(got.returncode == 0, accepted, got.stderr)

        verify(True)
        self.pin.write_text(json.dumps({**self.data, "core": "2.22.1"}))
        verify(False)
        self.pin.unlink()
        verify(False)
        self.pin.write_bytes((HERE / "controllers" / self.pin.name).read_bytes())
        shutil.copyfile(HERE / "controllers/p0445.json", self.pins / "p0445.json")
        verify(True)
        (self.harness / "evidence.json").write_text("{}")
        verify(False)

    def test_current_results_do_not_count_toward_migration(self):
        path = self.harness / "current.json"
        row = {key: self.data[key] for key in ("id", "revision", "blob")}
        row.update(core="2.22.1", status="passed", exits=[0, 0, 0], evidence="Synthetic full deployment")

        def current(rows):
            path.write_text(json.dumps({"core": "2.22.1", "observations": rows}))
            return run("--current", command=self.command)

        for status, codes in (("passed", [0, 0, 0]), ("failed", [0, 2]),
                              ("blocked", []), ("substituted", [0, 0, 0])):
            got = current([{**row, "status": status, "exits": codes}])
            self.assertEqual(got.returncode, 0, got.stderr)
            expected = 1 if status == "passed" else 0
            self.assertIn(f"{expected}/80 passed", got.stdout)
            self.assertIn("79 untested", got.stdout)
            self.assertNotEqual(run("--require", command=self.command).returncode, 0)
            self.assertIn("0/80 verified", run(command=self.command).stdout)
        for rows in ([row, row], [{**row, "core": "2.13.2"}], [{**row, "status": "parsed"}],
                     [{**row, "exits": [0]}], [{**row, "exits": [0, 0, 2]}],
                     [{**row, "exits": [False, 0, 0]}], [{**row, "status": "failed"}],
                     [{**row, "blob": "a" * 40}], [{**row, "evidence": " "}]):
            self.assertNotEqual(current(rows).returncode, 0)

    def test_ci_compares_with_the_first_parent_even_if_the_branch_is_old(self):
        def git(*args):
            return subprocess.check_output(
                ["git", "-c", "user.name=Test", "-c", "user.email=test@example.org", *args],
                cwd=self.checkout, text=True,
            ).strip()

        git("init", "-q")
        stage(self.checkout)
        tree = git("write-tree")
        old = git("commit-tree", tree, "-m", "Original base")
        head = git("commit-tree", tree, "-p", old, "-m", "Pull request")
        current = git("commit-tree", tree, "-p", old, "-m", "New base")
        merge = git("commit-tree", tree, "-p", current, "-p", head, "-m", "Test merge")
        git("update-ref", "HEAD", merge)
        clone = self.checkout / "clone"
        git("clone", "--quiet", "--depth=2", self.checkout.as_uri(), str(clone))
        self.assertEqual(git("-C", str(clone), "rev-parse", "HEAD^1"), current)
        command = [sys.executable, "-B", str(clone / "tests/deployments/check.py")]
        self.assertNotEqual(run("--verify-base", old, command=command).returncode, 0)
        self.assertEqual(run("--verify-base", current, command=command).returncode, 0)

        workflow = (ROOT / ".github/workflows/ci.yml").read_text()
        self.assertIn("fetch-depth: 2", workflow)
        self.assertIn('tests/deployments/check.py --verify-base "$(git rev-parse HEAD^1)"', workflow)
        self.assertIn("tests/deployments/check.py --current", workflow)


class Acceptance(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cases = []
        for line in MANIFEST.read_text().splitlines()[1:]:
            item, _, _, size, _, revision, _, blob = line.split("\t")
            cases.append(proof(item, int(size), revision, blob))
        temp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(temp.cleanup)
        checkout = Path(temp.name)
        harness = checkout / "tests/deployments"
        shutil.copytree(HERE, harness, ignore=shutil.ignore_patterns(
            "controllers", "evidence.json", "traces", "__pycache__"))
        subprocess.run(["git", "init", "-q"], cwd=checkout, check=True)
        synthetic_pins(harness, cases)
        stage(checkout)
        cls.command = [sys.executable, "-B", str(harness / "check.py")]
        source = run("--inputs", command=cls.command)
        assert source.returncode == 0, source.stderr
        cls.report = {"inputs": source.stdout.strip(), "cases": cases}

    def setUp(self):
        self.data = copy.deepcopy(self.report)
        self.cases = self.data["cases"]
        self.first = self.cases[0]
        self.multi = next(c for c in self.cases if len(c["hosts"]) > 1)

    def verify(self, *args, passed=False, fault=None, command=None):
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
            got = run("--evidence", str(path), "--require", *args, command=command or self.command)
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

    def test_a_warning_alone_cannot_validate_an_unsupported_configuration(self):
        case = next(c for c in self.cases if c["id"] == "p0088")
        label = "unsupported but empirically validated"
        self.assertIn(label + ": p0088", self.verify(passed=True))
        review = case.pop("validation")
        self.verify()
        case["validation"] = {"warnings": review["warnings"]}
        self.verify()
        for key, value in (("original", False), ("original", 1), ("dependencies", {}),
                           ("dependencies", {"fixture": digest("another version")}),
                           ("log", digest("")), ("warnings", [" "]), ("checks", " "),
                           ("expected", {}), ("expected", {"node-0": digest("wrong state")})):
            with self.subTest(key=key):
                case["validation"] = {**review, key: value}
                self.verify()
        case["validation"] = review
        for phase in ("preview", "apply", "repeat"):
            with self.subTest(phase=phase):
                for side in ("ansible", "direct", "converted"):
                    case[side]["node-0"][phase][-1] = 2
                self.assertNotIn(label, self.verify())
                for side in ("ansible", "direct", "converted"):
                    case[side]["node-0"][phase][-1] = 0
        del case["controller"]["unsupported"]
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
            synthetic_pins(harness, self.cases)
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
                "controller": self.cases[index]["controller"],
                "id": rows[index][0], "blob": rows[index][-1], "status": "edge",
                "blocker": f"special-case-{number}", "priority": "plan" if number < 3 else "stretch",
                "issue": number + 1, "revision": rows[index][5],
                "failure": "The last step did not run on the secondary server.",
            }

    def test_reference_cannot_change_after_comparison(self):
        for field in ("pin", "core", "controller"):
            for edge in (False, True):
                with self.subTest(field=field, edge=edge):
                    self.setUp()
                    if edge:
                        self.residual(["server"])
                    if field == "controller":
                        del self.cases[0][field]
                    else:
                        self.cases[0]["controller"][field] = "2.13.2" if field == "core" else digest("other")
                    self.assertIn("reference", self.verify())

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
