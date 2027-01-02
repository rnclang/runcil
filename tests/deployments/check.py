"""Verify complete deployments of Linux servers and applications for 0.1."""

import argparse
from collections import Counter
import csv
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PROJECTS = "projects.tsv"
PIN = "4acbeffeff8356f7fdbab70a40ac380ebf20d88d3c4149424317525d588a2423"
GROUPS = ("server", "fleet", "app", "rollout")
PRIORITIES = ("plan", "stretch", "nice", "ideal")
WEIGHTS = (70, 20, 5, 5)
SIDES = ("ansible", "direct", "converted")
EMPTY = hashlib.sha256(b"").hexdigest()
EVIDENCE = HERE / "evidence.json"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(value):
    return isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value)


def inputs():
    """Bind all tracked files and modes except the observations themselves."""
    listing = subprocess.check_output(
        ["git", "ls-files", "-s", "-z", "--", ".", ":(exclude)tests/deployments/evidence.json"],
        cwd=ROOT,
    )
    require(listing, "missing source tree")
    return hashlib.sha256(listing).hexdigest()


def manifest():
    content = (HERE / PROJECTS).read_bytes()
    require(hashlib.sha256(content).hexdigest() == PIN, "project selection changed")
    rows = list(csv.DictReader(io.StringIO(content.decode()), delimiter="\t"))
    for name in ("id", "project", "blob"):
        require(len({row[name] for row in rows}) == len(rows), f"duplicate {name}")
    require(Counter(row["group"] for row in rows) == {k: 20 for k in GROUPS}, "wrong group sizes")
    for row in rows:
        minimum = 2 if row["group"] in ("fleet", "rollout") else 1
        require(int(row["minimum_hosts"]) >= minimum, "missing hosts in the project plan")
    return {row["id"]: row for row in rows}


def allocate(count):
    """Use largest remainders for whole cases, in priority order for ties."""
    require(count >= 0, "negative number of cases")
    sizes = [count * weight // 100 for weight in WEIGHTS]
    order = sorted(range(4), key=lambda i: count * WEIGHTS[i] % 100, reverse=True)
    for index in order[:count - sum(sizes)]:
        sizes[index] += 1
    return sizes


def unique(items):
    result = {}
    for key, value in items:
        require(key not in result, "duplicate JSON field")
        result[key] = value
    return result


def same_keys(data, keys, message):
    require(isinstance(data, dict) and set(data) == set(keys), message)


def stable_version(value):
    return isinstance(value, str) and re.fullmatch(r"(?:0|[1-9]\d*)(?:\.(?:0|[1-9]\d*)){2}", value)


def descriptions(value):
    return isinstance(value, list) and all(isinstance(s, str) and s.strip() for s in value)


def references(projects):
    """Only a reviewed, project-specific reference can earn deployment credit."""
    folder = HERE / "controllers"
    require(folder.is_dir() and not folder.is_symlink(), "missing reference controllers")
    pins = {}
    for path in sorted(folder.iterdir()):
        item = path.stem
        require(item in projects and path.name == item + ".json" and
                path.is_file() and not path.is_symlink(), f"unexpected reference {path.name}")
        raw = path.read_bytes()
        pin = json.loads(raw, object_pairs_hook=unique)
        fields = {"id", "revision", "blob", "basis", "core", "python", "dependencies",
                  "reason", "limitations"}
        controller = {"pin": hashlib.sha256(raw).hexdigest()}
        if isinstance(pin, dict) and "unsupported" in pin:
            require(descriptions(pin["unsupported"]) and pin["unsupported"],
                    f"{item} document each unsupported version constraint")
            fields.add("unsupported")
            controller["unsupported"] = pin["unsupported"]
        same_keys(pin, fields, f"{item} incomplete reference")
        require(pin["id"] == item and all(pin[key] == projects[item][key] for key in ("revision", "blob")),
                f"{item} reference for a different source")
        require(pin["basis"] in ("author", "latest-compatible"), f"{item} unknown reference policy")
        require(stable_version(pin["core"]) and stable_version(pin["python"]),
                f"{item} pin a stable controller and Python version")
        for field in ("reason", "limitations"):
            require(isinstance(pin[field], str) and pin[field].strip(), f"{item} document {field}")
        deps = pin["dependencies"]
        require(isinstance(deps, dict) and deps and all(
            name.strip() and digest(value) and value != EMPTY for name, value in deps.items()
        ), f"{item} pin the controller dependencies")
        controller["core"] = pin["core"]
        pins[item] = controller, deps
    return pins


def controllers(projects):
    return {key: controller for key, (controller, _) in references(projects).items()}


def check_freeze(base):
    """A new controller needs a separate review before the comparison."""
    require(re.fullmatch("[0-9a-f]{40}", base), "expected the base commit")
    changes = subprocess.check_output(
        ["git", "diff", "--cached", "--no-renames", "--name-status", "-z", base, "--",
         "tests/deployments/controllers", "tests/deployments/evidence.json"], cwd=ROOT,
    ).decode().split("\0")
    changed = dict(zip(changes[1::2], changes[:-1:2], strict=True))
    evidence = changed.pop("tests/deployments/evidence.json", None)
    require(all(status == "A" for status in changed.values()), "a frozen reference changed")
    require(not changed or evidence in (None, "D"), "freeze references before reporting results")


def current_status(projects):
    """Compatibility of original sources with the current controller is independent."""
    data = json.loads((HERE / "current.json").read_bytes(), object_pairs_hook=unique)
    same_keys(data, ("core", "observations"), "invalid current version report")
    require(stable_version(data["core"]), "pin the current controller")
    seen, counts = set(), Counter()
    require(isinstance(data["observations"], list), "invalid observation list")
    for result in data["observations"]:
        same_keys(result, ("id", "revision", "blob", "core", "status", "exits", "evidence"),
                  "invalid observation")
        item, status = result["id"], result["status"]
        require(item in projects and item not in seen, "unknown or duplicate observation")
        require(result["core"] == data["core"], f"{item} wrong current controller")
        require(all(result[key] == projects[item][key] for key in ("revision", "blob")),
                f"{item} changed current source")
        require(status in ("passed", "failed", "blocked", "substituted"),
                f"{item} unknown current status")
        codes = result["exits"]
        require(isinstance(codes, list) and len(codes) <= 3 and
                all(type(c) is int and 0 <= c <= 255 for c in codes), f"{item} invalid phase exits")
        if status == "blocked":
            require(not codes, f"{item} blocked before any phase")
        elif status == "failed":
            require(codes and codes[-1] != 0 and not any(codes[:-1]), f"{item} expected first failure")
        else:
            require(codes == [0, 0, 0], f"{item} expected three successful phases")
        require(isinstance(result["evidence"], str) and result["evidence"].strip(),
                f"{item} missing current evidence")
        seen.add(item)
        counts[status] += 1
    return (f"Original sources on ansible-core {data['core']}: {counts['passed']}/{len(projects)} passed, "
            f"{counts['failed']} failed, {counts['blocked']} blocked, "
            f"{counts['substituted']} with substituted data, {len(projects) - len(seen)} untested")


def change_log(actions):
    require(isinstance(actions, list) and all(
        isinstance(s, str) and s.strip() and "\n" not in s and "\r" not in s for s in actions
    ), "invalid list of changes")
    return hashlib.sha256("".join(s + "\n" for s in actions).encode()).hexdigest()


def review_files(stem):
    folder = HERE / "forecasts"
    return folder / (stem + ".json"), folder / (stem + ".yml")


def reference(stem):
    note, test = review_files(stem)
    require(not note.parent.is_symlink() and all(
        f.is_file() and not f.is_symlink() and f.stat().st_size for f in (note, test)
    ), "the Ansible reference needs a review and a test")
    notes = json.loads(note.read_bytes(), object_pairs_hook=unique)
    require(isinstance(notes, dict) and notes, "empty Ansible review")
    return notes


def match_actions(entry, **observed):
    same_keys(entry, ("reason", *observed), "incomplete action review")
    require(isinstance(entry["reason"], str) and entry["reason"].strip(), "missing review reason")
    for phase, log in observed.items():
        require(change_log(entry[phase]) == log,
                f"the Ansible {phase} differs from the reviewed example")


def forecast(item, host, plan, changes):
    """Match the two distinct reference logs to a reviewed, tested forecast."""
    if plan == changes:
        return
    notes = reference(item)
    require(host in notes, "unreviewed host forecast")
    match_actions(notes[host], preview=plan, apply=changes)


def repeat_actions(item, runs):
    """Require a project-specific test for any work reported on a stable repeat."""
    changed = {host for host, phases in runs.items() if phases["repeat"][2] != EMPTY}
    stem = item + ".repeat"
    if not changed and not any(p.exists() or p.is_symlink() for p in review_files(stem)):
        return
    notes = reference(stem)
    same_keys(notes, changed, "the hosts reporting repeat actions differ from the review")
    for host in sorted(changed):
        phases = runs[host]
        match_actions(notes[host], apply=phases["apply"][2], repeat=phases["repeat"][2])


def host_run(phases):
    same_keys(phases, ("preview", "apply", "repeat"), "incomplete run")
    for observation in phases.values():
        require(isinstance(observation, list) and len(observation) == 4, "incomplete observation")
        require(all(digest(s) for s in observation[:3]), "invalid digest")
        require(type(observation[3]) is int and observation[3] == 0, "failed command")
    start, preview, _, _ = phases["preview"]
    before, end, changes, _ = phases["apply"]
    again, final, _, _ = phases["repeat"]
    require(start == preview == before, "preview wrote to the host or apply started elsewhere")
    require(end == again == final, "repeat changed the host")
    require((start == end) == (changes == EMPTY), "state and change log disagree")
    return start != end


def validate_original(review, runs, dependencies):
    """An unsupported stack must deliver the reviewed outcome on every host."""
    same_keys(review, ("original", "dependencies", "warnings", "log", "checks", "expected"),
              "incomplete original run review")
    require(review["original"] is True, "the original sources must be unchanged")
    require(dependencies and review["dependencies"] == dependencies,
            "the observed dependencies differ from the pin")
    require(descriptions(review["warnings"]), "record the original warnings")
    require(digest(review["log"]) and review["log"] != EMPTY, "missing original execution log")
    require(isinstance(review["checks"], str) and review["checks"].strip(),
            "describe the result checks")
    same_keys(review["expected"], runs, "review the results of every host")
    for host, expected in review["expected"].items():
        require(expected != EMPTY and expected == runs[host]["apply"][1] == runs[host]["repeat"][1],
                "the original deployment did not reach the expected state")


def workflow(record, project, dependencies=None):
    fields = {"id", "revision", "blob", "controller", "status", "hosts", "unresolved", "omitted", *SIDES}
    if "unsupported" in record["controller"]:
        fields.add("validation")
    same_keys(record, fields, "incomplete evidence")
    require(record["unresolved"] == [] and record["omitted"] == [], "manual or omitted work")
    hosts = record["hosts"]
    require(isinstance(hosts, list) and all(isinstance(h, str) and h.strip() for h in hosts),
            "invalid host names")
    require(len(set(hosts)) == len(hosts) >= int(project["minimum_hosts"]), "missing or duplicate host")
    if project["group"] in ("server", "app"):
        require(len(hosts) == 1, "wrong topology")
    for side in SIDES:
        same_keys(record[side], hosts, "wrong set of hosts")
        changed = [host_run(record[side][h]) for h in hosts]
        require(any(changed), "nothing was deployed")
        require(record[side] == record["ansible"], "the host observations differ from Ansible")
    if "validation" in record:
        validate_original(record["validation"], record["ansible"], dependencies)
    repeat_actions(project["id"], record["ansible"])
    for host, phases in record["ansible"].items():
        forecast(project["id"], host, phases["preview"][2], phases["apply"][2])


def score(projects, report, traces):
    pins = references(projects)
    same_keys(report, ("inputs", "cases"), "invalid report")
    require(report["inputs"] == inputs(), "stale evidence")
    cases = report["cases"]
    require(isinstance(cases, list) and len(cases) == len(projects), "incomplete coverage")
    seen, logs, blockers, issues = set(), set(), set(), set()
    passed, residual = Counter(), Counter()
    validated = []
    for entry in cases:
        same_keys(entry, ("id", "log"), "invalid case")
        item = entry["id"]
        require(item in projects and item not in seen, "unknown or duplicate project")
        seen.add(item)
        project = projects[item]
        proof = entry["log"]
        require(digest(proof) and proof not in logs and proof != EMPTY, f"{item} needs a separate log")
        logs.add(proof)
        path = traces / (item + ".json")
        require(path.is_file() and not path.is_symlink() and not traces.is_symlink(),
                f"{item} needs a regular trace file")
        raw = path.read_bytes()
        require(hashlib.sha256(raw).hexdigest() == proof, f"{item} trace has changed")
        record = json.loads(raw, object_pairs_hook=unique)
        require(isinstance(record, dict) and record.get("id") == item, "wrong trace")
        require(record.get("revision") == project["revision"], f"{item} has a different revision")
        require(record.get("blob") == project["blob"], f"{item} has a different playbook")
        require(item in pins, f"{item} has no frozen reference")
        controller, dependencies = pins[item]
        require(record.get("controller") == controller,
                f"{item} needs a comparison on its frozen reference")
        status = record.get("status")
        if status == "measured":
            try:
                workflow(record, project, dependencies)
            except ValueError as exc:
                raise ValueError(f"{item} {exc}") from exc
            passed[project["group"]] += 1
            if "validation" in record:
                validated.append(item)
        elif status == "edge":
            same_keys(record, ("id", "revision", "blob", "controller", "failure", "status",
                               "blocker", "priority", "issue"),
                      "incomplete failure report")
            blocker, priority, issue = record["blocker"], record["priority"], record["issue"]
            require(isinstance(blocker, str) and re.fullmatch("[a-z][a-z0-9-]+", blocker),
                    "missing cause")
            require(blocker not in blockers, "a repeated blocker is not an edge case")
            require(type(issue) is int and issue > 0 and priority in PRIORITIES, "unplanned gap")
            require(issue not in issues, "a repeated issue is not an edge case")
            require(isinstance(record["failure"], str) and record["failure"].strip(),
                    "missing failure observation")
            issues.add(issue)
            blockers.add(blocker)
            residual[priority] += 1
        else:
            raise ValueError(f"{item} has a common blocker or unmeasured work")
    total = sum(passed.values())
    sizes = Counter(p["group"] for p in projects.values())
    for group, n in sizes.items():
        require(100 * passed[group] >= 95 * n, f"{group} has {passed[group]}/{n} below 95%")
    require(100 * total >= 95 * len(projects), "below 95% overall")
    require([residual[k] for k in PRIORITIES] == allocate(len(blockers)), "wrong residual priorities")
    summary = " ".join([f"{total}/{len(projects)}"] + [f"{k} {passed[k]}/{sizes[k]}" for k in GROUPS])
    if validated:
        summary += "\nunsupported but empirically validated: " + ", ".join(sorted(validated))
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--evidence", type=Path, default=EVIDENCE)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--inputs", action="store_true")
    modes.add_argument("--allocate", type=int)
    modes.add_argument("--require", action="store_true")
    modes.add_argument("--references", action="store_true")
    modes.add_argument("--current", action="store_true")
    modes.add_argument("--verify-base", metavar="COMMIT")
    args = parser.parse_args()
    if args.inputs:
        print(inputs())
    elif args.allocate is not None:
        print(json.dumps(allocate(args.allocate)))
    elif args.references:
        pins = controllers(manifest())
        print(json.dumps(pins, sort_keys=True))
    elif args.current:
        print(current_status(manifest()))
    elif args.verify_base is not None:
        check_freeze(args.verify_base)
        controllers(manifest())
    else:
        projects = manifest()
        if not args.evidence.is_file():
            pins = controllers(projects)
            print(f"{len(pins)}/{len(projects)} reference controllers pinned")
            print(f"0/{len(projects)} verified, {len(projects)} unmeasured")
            return int(args.require)
        data = json.loads(args.evidence.read_bytes(), object_pairs_hook=unique)
        print(score(projects, data, args.evidence.parent / "traces"))
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except (OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Linux deployment evidence rejected. {error}")
