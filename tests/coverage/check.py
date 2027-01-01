"""Require a passing result on every applicable native release host."""

import argparse
import hashlib
import json
from pathlib import Path
import re

HOSTS = ("linux/amd64", "linux/arm64", "darwin/amd64", "darwin/arm64")
ROOT = Path(__file__).resolve().parents[2]


def requirements():
    baseline = (ROOT / "conformance/coverage.json").read_bytes()
    if hashlib.sha256(baseline).hexdigest() != "4bfdf4bb67c13e36cef77d22e8d346661c449a23b5ffd0ab8f136a43829152cd":
        raise ValueError("the original 4,235 case identities and targets must stay fixed")
    required = json.loads(baseline)
    required["additions"] = json.loads((ROOT / "conformance/additions.json").read_bytes())
    return required


def expected_cases(required):
    stages = required["stages"]
    additions = required.get("additions", {})
    targets = dict(required["targets"])
    new_by_stage = {stage: set() for stage in stages}
    for name, target in additions.items():
        stage = name.partition("/")[0]
        if stage not in stages or name in targets or name.count("\t") != 1:
            raise ValueError(f"invalid additional case {name!r}")
        new_by_stage[stage].add(name)
        if target is not None:
            if target not in HOSTS:
                raise ValueError(f"unknown host {target}")
            targets[name] = target
    return new_by_stage, targets


def check_stage(label, observed, baseline, additions):
    if not additions.issubset(observed):
        raise ValueError(f"{label} is missing additional cases")
    original = observed - additions
    data = "".join(name + "\n" for name in sorted(original)).encode()
    if len(original) != baseline["count"] or hashlib.sha256(data).hexdigest() != baseline["sha256"]:
        raise ValueError(f"{label} has a different set of cases")


def verify_inventory(required, stages, targets):
    """Check the pinned definitions without creating any execution reports."""
    new_by_stage, expected = expected_cases(required)
    if stages.keys() != required["stages"].keys():
        raise ValueError("the conformance stages changed")
    if targets != expected:
        raise ValueError("the conformance targets changed")
    for stage, observed in stages.items():
        check_stage(stage, observed, required["stages"][stage], new_by_stage[stage])


def verify(required, reports, commit, spec):
    stages = required["stages"]
    additions = required.get("additions", {})
    new_by_stage, targets = expected_cases(required)
    pending = {(host, stage) for host in HOSTS for stage in stages}
    passed = set()
    for report in reports:
        host, stage = report["host"], report["stage"]
        if report["commit"] != commit or report["spec"] != spec:
            raise ValueError(f"{host} {stage} has a different commit or specification")
        if (host, stage) not in pending:
            raise ValueError(f"duplicate or unknown report for {host} {stage}")
        pending.remove((host, stage))
        observed = set()
        for name, result in report["cases"]:
            if not name.startswith(stage + "/") or name in observed or "\n" in name:
                raise ValueError(f"unexpected or duplicate case {name!r} on {host}")
            observed.add(name)
            applicable = targets.get(name, host) == host
            expected = "passed" if applicable else "other-target"
            if result != expected:
                raise ValueError(f"{host} {name!r} reports {result}, expected {expected}")
            if applicable:
                passed.add(name)
        check_stage(f"{host} {stage}", observed, stages[stage], new_by_stage[stage])
    if pending:
        raise ValueError(f"missing reports for {sorted(pending)}")
    if not set(targets).issubset(passed) or len(passed) != sum(s["count"] for s in stages.values()) + len(additions):
        raise ValueError("some cases never ran on their required host")
    return len(passed)


def check(directory, commit):
    spec = re.search(r"^commit ([a-f0-9]{40})$", (ROOT / "spec.lock").read_text(), re.M)
    if not spec or not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("expected exact source and specification commits")
    exceptions = (ROOT / "conformance/expected-failures.txt").read_text().splitlines()
    if any(line.strip() and not line.startswith("#") for line in exceptions):
        raise ValueError("a release cannot have expected failures")
    required = requirements()
    reports = (json.loads(p.read_text(encoding="utf-8")) for p in sorted(directory.rglob("*.json")))
    count = verify(required, reports, commit, spec.group(1))
    added = len(required["additions"])
    if count != 4235 + added:
        raise ValueError("the release needs all original and additional cases")
    return (f"4,235/4,235 original and {added:,}/{added:,} additional cases passed "
            f"across {len(HOSTS)} hosts on {commit} with {spec.group(1)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--commit", required=True)
    args = parser.parse_args()
    print(check(args.directory, args.commit))
