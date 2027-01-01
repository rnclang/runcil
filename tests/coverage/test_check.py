"""Exercise the release decision with four independent reports."""

import copy
import hashlib
import unittest

from check import HOSTS, verify, verify_inventory


class Coverage(unittest.TestCase):
    def setUp(self):
        names = ["run/build.yaml\tbuild on Arm", "run/all.yaml\tordinary"]
        data = "".join(name + "\n" for name in sorted(names)).encode()
        self.required = {
            "stages": {"run": {"count": 2, "sha256": hashlib.sha256(data).hexdigest()}},
            "targets": {names[0]: "darwin/arm64"},
        }
        self.reports = []
        for host in HOSTS:
            self.reports.append({
                "host": host, "stage": "run", "commit": "c" * 40, "spec": "d" * 40,
                "cases": [
                    [names[0], "passed" if host == "darwin/arm64" else "other-target"],
                    [names[1], "passed"],
                ],
            })

    def score(self, reports):
        return verify(self.required, reports, "c" * 40, "d" * 40)

    def test_one_result_per_identity(self):
        self.assertEqual(self.score(reversed(self.reports)), 2)

    def test_inventory_preserves_originals_and_requires_every_addition(self):
        names = {name for name, _ in self.reports[0]["cases"]}
        added = "run/new.yaml\tone more"
        targets = self.required["targets"]
        verify_inventory(self.required, {"run": names}, targets)
        with self.assertRaises(ValueError):
            verify_inventory(self.required, {"run": names | {added}}, targets)
        self.required["additions"] = {added: None}
        verify_inventory(self.required, {"run": names | {added}}, targets)
        for observed in (names, (names - {"run/all.yaml\tordinary"}) | {added, "run/other.yaml\tother"}):
            with self.subTest(observed=observed), self.assertRaises(ValueError):
                verify_inventory(self.required, {"run": observed}, targets)
        with self.assertRaises(ValueError):
            verify_inventory(self.required, {"run": names | {added}, "new": set()}, targets)

    def test_inventory_rejects_retargeting_an_original_or_an_addition(self):
        original, ordinary = (name for name, _ in self.reports[0]["cases"])
        added = "run/new.yaml\tone more"
        self.required["additions"] = {added: "linux/arm64"}
        stages = {"run": {original, ordinary, added}}
        targets = {original: "darwin/arm64", added: "linux/arm64"}
        verify_inventory(self.required, stages, targets)
        for name in (original, ordinary, added):
            with self.subTest(name=name), self.assertRaises(ValueError):
                verify_inventory(self.required, stages, {**targets, name: "linux/amd64"})
        with self.assertRaises(ValueError):
            verify_inventory(self.required, stages, {original: "darwin/arm64"})
        with self.assertRaises(ValueError):
            self.score([])

    def test_absent_skipped_or_replayed_host(self):
        for reports in ([], self.reports[:-1], self.reports + self.reports[:1],
                        self.reports[:-1] + self.reports[:1]):
            with self.assertRaises(ValueError):
                self.score(reports)

    def test_reports_must_share_both_revisions(self):
        for key in ("commit", "spec", "host", "stage"):
            with self.subTest(key=key), self.assertRaises(ValueError):
                reports = copy.deepcopy(self.reports)
                reports[0][key] = "e" * 40
                self.score(reports)

    def test_no_case_can_hide_behind_another_host(self):
        for result in ("failed", "skipped", "other-target", "unknown", "known-failure"):
            with self.subTest(result=result), self.assertRaises(ValueError):
                reports = copy.deepcopy(self.reports)
                reports[0]["cases"][1][1] = result
                self.score(reports)

    def test_targeted_cases_run_on_the_exact_host(self):
        for host in HOSTS:
            with self.subTest(host=host), self.assertRaises(ValueError):
                reports = copy.deepcopy(self.reports)
                report = next(item for item in reports if item["host"] == host)
                report["cases"][0][1] = "other-target" if host == "darwin/arm64" else "passed"
                self.score(reports)

    def test_missing_repeated_or_renamed_case(self):
        original = self.reports[0]["cases"]
        changes = [original[:1], original * 2, original[:1] * 2,
                   original[:1] + [["run/other.yaml\tordinary", "passed"]]]
        for cases in changes:
            with self.assertRaises(ValueError):
                reports = copy.deepcopy(self.reports)
                reports[0]["cases"] = cases
                self.score(reports)

    def test_missing_case_from_every_report(self):
        for report in self.reports:
            report["cases"].pop()
        with self.assertRaises(ValueError):
            self.score(self.reports)

    def test_new_examples_are_additional_and_cannot_replace_baseline_cases(self):
        new = "run/new.yaml\tnew unit case"
        self.required["additions"] = {new: None}
        with self.assertRaises(ValueError):
            self.score(self.reports)
        for report in self.reports:
            report["cases"].append([new, "passed"])
        self.assertEqual(self.score(self.reports), 3)
        self.reports[0]["cases"][1][0] = "run/new.yaml\tdifferent"
        with self.assertRaises(ValueError):
            self.score(self.reports)

    def test_additional_target_is_required_on_its_host(self):
        new = "run/new.yaml\tnew targeted case"
        self.required["additions"] = {new: "linux/arm64"}
        for report in self.reports:
            report["cases"].append([new, "other-target"])
        with self.assertRaises(ValueError):
            self.score(self.reports)
        self.reports[1]["cases"][-1][1] = "passed"
        self.assertEqual(self.score(self.reports), 3)
        self.reports[0]["cases"][-1][1] = "passed"
        with self.assertRaises(ValueError):
            self.score(self.reports)

    def test_additional_case_cannot_move_a_baseline_target(self):
        self.required["additions"] = {"run/build.yaml\tbuild on Arm": "darwin/arm64"}
        with self.assertRaises(ValueError):
            self.score(self.reports)

    def test_unrelated_target_override(self):
        self.required["targets"]["run/other.yaml\tunknown"] = "darwin/amd64"
        with self.assertRaises(ValueError):
            self.score(self.reports)


if __name__ == "__main__":
    unittest.main()
