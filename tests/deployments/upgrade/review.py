"""Review one link mode against the Ansible log. Only matching complete runs produce an observation."""

import hashlib
import json
import re

import check
from check import require

PHASES = ("preview", "apply", "repeat")
DISK = "Check available disk space"
UPGRADE = "Perform dist upgrade"
REMOVE = "Autoremove unused packages"
FIND = "Find residual kernel packages"
PURGE = "Purge residual kernel packages"
TASKS = (DISK, "Update APT package cache", UPGRADE, REMOVE, FIND, PURGE,
         "Check if reboot is required", "Display upgrade summary")
SKIPS = ((DISK, FIND, PURGE), (), (PURGE,))
CHANGES = ((UPGRADE, REMOVE), (UPGRADE, REMOVE, PURGE), ())
SUMMARY = ("packages_upgraded", "autoremove_executed", "kernels_purged", "reboot_required")


def one(pattern, text):
    matches = re.findall(pattern, text, re.M)
    require(len(matches) == 1, f"expected one match for {pattern}")
    return matches[0]


def transactions(side, index, text):
    """Distinguish a simulation or index request from an actual package change."""
    actions = []
    for line in text.splitlines():
        if line == "index-update":
            actions.append("index")
        if not line.startswith("apt-get "):
            continue
        words = line.split()
        action = one(r"\b(update|dist-upgrade|autoremove|remove)\b", " ".join(
            word for word in words if not word.startswith("-")
        ))
        if action in ("autoremove", "remove"):
            require("--purge" in words, "expected purge")
        if action == "remove":
            require(words[-1].split(":")[0] == "linux-image-daily-fixture", "wrong purge")
        actions.append(("simulate " if "--simulate" in words else "") + action)
    simulate = ["simulate dist-upgrade", "simulate autoremove"]
    if index == 0:
        expected = simulate
    elif side == "ansible":
        expected = ["index", "dist-upgrade", "autoremove"]
    else:
        expected = ["update", "index", simulate[0], simulate[1]]
        if index == 1:
            expected = ["update", "index", simulate[0], "dist-upgrade", simulate[1], "autoremove"]
    if index == 1:
        expected.append("remove")
    require(actions == expected, f"{side} {PHASES[index]} package transactions differ")


def changes(side, index, text):
    """Check all step outcomes, including the three skipped in Ansible check mode."""
    skipped, changed = SKIPS[index], CHANGES[index]
    transactions(side, index, text)
    if side == "ansible":
        names = ("Gathering Facts", *TASKS[:-1], "Build upgrade summary", TASKS[-1])
        actual = re.findall(r"^TASK \[([^\]]+)\].*\n(\w+): \[server\]", text, re.M)
        expected = [(n, "skipping" if n in skipped else "changed" if n in changed else "ok")
                    for n in names]
        require(len(re.findall(r"^TASK ", text, re.M)) == len(names), "extra or missing task")
        counts = one(r"^server +: ok=(\d+) +changed=(\d+) +unreachable=0 +failed=0 "
                     r"+skipped=(\d+) +rescued=0 +ignored=0\s*$", text)
        require(tuple(map(int, counts)) == (len(names) - len(skipped), len(changed), len(skipped)),
                "wrong Ansible recap")
        summary = one(r'"upgrade_summary": (\{[^{}]*\})', text)
    else:
        status = "planned" if index == 0 else "changed"
        expected = [(n, status if n in changed else "ok") for n in TASKS if n not in skipped]
        actual = [(n, s) for s, n in re.findall(r"^(\w+) {2,}(.+)$", text, re.M)]
        # The recap includes the play's initial facts. The step has no title.
        count = 1 + len(expected) - len(changed)
        applied = 0 if index == 0 else len(changed)
        recap = f"Success: {count} ok, {applied} changed, {len(skipped)} skipped, 0 failed"
        if index == 0:
            recap += ", 2 planned, 0 unknown"
            one(r"^Dry run: 2 operations planned, 0 steps unknown$", text)
        one(f"^{recap} in ", text)
        summary = one(r"^upgrade_summary: (.+)$", text)
    require(actual == expected, f"{side} {PHASES[index]} step order or result differs")
    values = json.loads(summary, object_pairs_hook=check.unique)
    require(isinstance(values, dict) and set(values) == set(SUMMARY) and
            all(values[k] is (i < len(changed)) for i, k in enumerate(SUMMARY)),
            f"{side} {PHASES[index]} wrong summary")
    return check.change_log([task for task, result in actual if result in ("changed", "planned")])


def read(side, log):
    for tool in ("tool apt=2.6.2", "tool python3-apt=2.6.0", "tool sudo=1.9.13p3-1+deb12u4",
                 "ansible-playbook [core 2.22.1]"):
        one(f"^{re.escape(tool)}$", log)
    frames = ["begin state initial", "end state initial"]
    for phase in PHASES:
        frames.extend([f"begin {side} {phase}", f"status {phase} 0",
                       f"begin state {phase}", f"end state {phase}"])
    require(re.findall(r"^(?:begin |end state |status ).*$", log, re.M) == frames,
            f"{side} incomplete or reordered phases")
    states = re.findall(r"^begin state (\w+)\n(.*?)^end state \1$", log, re.M | re.S)
    require([name for name, _ in states] == ["initial", *PHASES], "incomplete state history")
    hashes = []
    for i, (_, state) in enumerate(states):
        packages = re.findall(r"^pkg ((?:charts-|linux-image-)\S+) (\S+) (\S+) ", state, re.M)
        wanted = [("charts-core", "1", "installed"), ("charts-tool", "1" if i < 2 else "2", "installed")]
        if i < 2:
            wanted += [("charts-unused", "1", "installed"), ("linux-image-daily-fixture", "1", "config-files")]
        require(packages == wanted, f"{side} unexpected package state")
        release = "1" if i < 2 else "2"
        one(r"^absent /var/run/reboot-required$", state)
        one(r"^/opt/charts-release 0 0 644 2$", state)
        digest = hashlib.sha256(f"{release}\n".encode()).hexdigest()
        one(f"^{digest}  /opt/charts-release$", state)
        one(r"^[0-9a-f]{64}  /var/lib/apt/lists/\S+_Packages.lz4$", state)
        hashes.append(hashlib.sha256(state.encode()).hexdigest())
    phases = re.findall(r"^begin (\w+) (\w+)\n(.*?)^status \2 (\d+)$", log, re.M | re.S)
    require([(s, p, rc) for s, p, _, rc in phases] == [(side, p, "0") for p in PHASES],
            f"{side} failed or missing phase")
    return {p: [hashes[i], hashes[i + 1], changes(side, i, text), int(rc)]
            for i, (_, p, text, rc) in enumerate(phases)}


def observation(logs):
    project = check.manifest()["p0445"]
    record = {k: project[k] for k in ("id", "revision", "blob")}
    record["controller"] = {
        "core": "2.22.1",
        "pin": "2cffe752b26f549208d72d78a226455a05e4478c963ec2b2d0cf58a604758ec5",
    }
    record.update(status="measured", hosts=["server"], unresolved=[], omitted=[])
    for side in check.SIDES:
        record[side] = {"server": read(side, logs[side])}
    check.workflow(record, project)
    return record
