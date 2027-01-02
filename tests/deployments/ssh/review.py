"""Independent expectations for the measured p0070 deployment."""

import base64
from collections import Counter
import hashlib
import json
import re

import check
from check import require
from ssh import controller

PHASES = ("preview", "apply", "repeat")
HOST = "test_server"
USERS = ("fixturea", "fixtureb")
ACCOUNT = "ensure authorized users exist"
DIRECTORY = "create SSH config directories for authorized users (~/.ssh)"
KEY = "add SSH public keys for authorized users (~/.ssh/authorized_keys)"
CONFIG = "configure SSH server (/etc/ssh/sshd_config)"
RESTART = "restart sshd"
CONFIG_PATH = "/etc/ssh/sshd_config"
ORIGINAL = "aa099d5fafcce25ca97151ba6f81b295f765d01f4b11b65bb9ed794712c80852"
RENDERED = "9ec366a7834fd68fcf6c5d2082f968f699334c6ede076f525601809f0e4349bf"
KEYS = ("39157373dee7589c7a64b6bf33dd220eb78c26cb678adf598613cdea3eceb81b",
        "4478d14024a0586301a3c25575afaff37edb90f7947370fcb085885e56860ad1")


def tasks(phase):
    """The three loops expand in order. Only the first two phases notify."""
    items = [(title, i) for title in (ACCOUNT, DIRECTORY, KEY) for i in range(2)]
    items.append((CONFIG, None))
    if phase != "repeat":
        items.append((RESTART, None))
    return items


def state(text, phase):
    lines = []
    applied = phase in ("apply", "repeat")
    for i, user in enumerate(USERS):
        if not applied:
            lines.append(f"absent {user}")
            continue
        uid = 1000 + i
        home = "/home/" + user
        lines.extend([
            f"{user}:x:{uid}:{uid}::{home}:/bin/sh",
            f"{user}:x:{uid}:",
            f"directory 2755 {user} {user} {home}",
            f"directory 700 {user} {user} {home}/.ssh",
            f"regular file 400 {user} {user} {home}/.ssh/authorized_keys",
            f"{KEYS[i]}  {home}/.ssh/authorized_keys",
        ])
    lines.extend(["regular file 644 root root " + CONFIG_PATH,
                  f"{RENDERED if applied else ORIGINAL}  {CONFIG_PATH}", "service started"])
    require(text == "\n".join(lines) + "\n", f"unexpected SSH state at {phase}")
    return hashlib.sha256(text.encode()).hexdigest()


def ansible(text, phase):
    """Read the real item labels. The recap counts each loop as one task."""
    status = "ok" if phase == "repeat" else "changed"
    results = []
    headings = []
    for line in text.splitlines():
        task = re.fullmatch(r"(TASK|RUNNING HANDLER) \[(.*?)\] \*+", line)
        if task:
            headings.append(task.groups())
        elif re.match(r"^(ok|changed|fatal|failed|skipping|unreachable):", line):
            require(headings, "result before a task")
            item = re.fullmatch(r"(ok|changed): \[test_server\](?: => \(item=\{'key': '([^']+)', .+\))?", line)
            require(item, "unexpected Ansible result")
            results.append((headings[-1][1], *item.groups()))
    titles = ["sshd : " + title for title in (ACCOUNT, DIRECTORY, KEY, CONFIG)]
    expected = [("TASK", title) for title in ["Gathering Facts", *titles]]
    if phase != "repeat":
        expected.append(("RUNNING HANDLER", "sshd : " + RESTART))
    require(headings == expected, "Ansible task order or handler changed")
    items = tasks(phase)
    changes = [("sshd : " + title, status, USERS[i] if i is not None else None) for title, i in items]
    require(results == [("Gathering Facts", "ok", None), *changes], "wrong Ansible item order or result")
    recap = re.findall(r"^test_server\s+: (.+)$", text, re.M)
    count = 0 if phase == "repeat" else 5
    summary = f"ok={len(expected)} changed={count} unreachable=0 failed=0 skipped=0 rescued=0 ignored=0"
    require(len(recap) == 1 and " ".join(recap[0].split()) == summary, "unexpected Ansible recap")
    return items if count else []


def operation(title, index):
    if title == ACCOUNT:
        return "ensureAccount", {"name": USERS[index]}
    if title == DIRECTORY:
        user = USERS[index]
        return "directory", dict(path=f"/home/{user}/.ssh", state="present",
                                 group=user, owner=user, fullMode=0o700)
    if title == KEY:
        user = USERS[index]
        return "file", dict(path=f"/home/{user}/.ssh/authorized_keys", state="present",
                            group=user, owner=user, mode=0o400, content=KEYS[index])
    if title == CONFIG:
        return "file", dict(path=CONFIG_PATH, state="present", content=RENDERED)
    require(title == RESTART, "unexpected task")
    return "service.restart", {"name": "sshd", "manager": None}


def runcil(text, phase):
    events = [json.loads(line) for line in text.splitlines() if line.startswith("{")]
    require(events and events[-1]["event"] == "end" and events[-1]["status"] == "success"
            and sum(e["event"] == "end" for e in events) == 1, "missing or failed Runcil run")
    active = phase != "repeat"
    steps = [(e["event"], e["operation"], e["depth"]) for e in events
             if e["event"] in ("started", "finished")]
    gathered = [("started", "facts", 0), ("finished", "facts", 0)]
    require(steps[:3] == gathered + [("started", "sshd", 0)],
            "expected the play to gather facts before the role")
    account = [("started", "facts", 2), ("finished", "facts", 2)]
    require([step for step in steps if step[1] == "facts"] == gathered + account * len(USERS),
            "wrong play or account fact reads")
    started, finished, changed, commands = [], [], [], []
    summary = Counter()
    for event in events:
        kind = event["event"]
        if kind in ("opening", "closed", "end"):
            continue
        op = event["operation"]
        task = event.get("title"), event.get("index")
        if kind == "started":
            args = event.get("args", {})
            if event["depth"] == 1:
                wanted, fields = operation(*task)
                if op == "file":
                    payload = base64.b64decode(args["content"]["$bytes"], validate=True)
                    args["content"] = hashlib.sha256(payload).hexdigest()
                require((op, args) == (wanted, fields), "wrong operation, identity or rendered file")
                started.append(task)
            if op == "exec":
                commands.append(args)
            continue
        require(kind == "finished", "unexpected Runcil event")
        result = event["result"]
        skipped, edited = result["skipped"], result["changed"]
        require(result["failed"] is False and result["succeeded"] is (not skipped)
                and result["attempts"] == (0 if skipped else 1), "failed or retried operation")
        require(event.get("state") == ("planned" if phase == "preview" and edited else None),
                "unexpected forecast")
        summary["skip" if skipped else "change" if edited else "ok"] += 1
        if op == "facts":
            require(not skipped and not edited, "expected a successful read of facts")
        if not skipped and event["depth"] == 1:
            require(edited is active and op == operation(*task)[0], "wrong task result")
            finished.append(task)
        if edited:
            require(not skipped, "skipped change")
            changed.append(op)

    expected = tasks(phase)
    require(started == finished == expected, "wrong task order or missing iteration")
    totals = dict(ok=7, change=13, skip=12) if active else dict(ok=17, skip=14)
    require(summary == totals, "unexpected Runcil totals")
    # Role, module calls and the groups report their children's changes too.
    # Check every one before projecting the log onto the original task items.
    operations = ["exec", "group", "ensureAccount"] * 2 + ["directory"] * 2 + ["file"] * 3
    require(changed == (operations + ["sshd", "service.restart"] if active else []),
            "unexpected nested changes")
    expected_commands = []
    for user in USERS:
        expected_commands.append(dict(cmd=["getent", "passwd", user], readOnly=True, okCodes=[0, 2]))
        if active:
            expected_commands.append(dict(cmd=["/bin/busybox", "adduser", "-D", user],
                                          readOnly=False, okCodes=[0]))
        else:
            expected_commands.append(dict(cmd=["/bin/busybox", "test", "-e", "/home/" + user]))
    require(commands == expected_commands, "unexpected account command")
    if phase == "preview":
        require(re.findall(r"^Dry run: .+$", text, re.M)
                == ["Dry run: 8 operations planned, 0 steps unknown"], "incomplete dry run")
    return finished if active else []


def read(side, log):
    markers = re.findall(r"^(?:begin |status |(?:end )?state |service ).+$", log, re.M)
    expected = ["state initial", "service started", "end state initial"]
    for ph in PHASES:
        expected.extend([f"begin {side} {ph}", f"status {ph} 0",
                         "service restarted" if ph == "apply" else "service unchanged",
                         f"state {ph}", "service started", f"end state {ph}"])
    require(markers == expected, "incomplete capture, wrong phase order or wrong restart")
    states = re.findall(r"^state (\w+)\n(.*?)^end state \1$", log, re.M | re.S)
    require([label for label, _ in states] == ["initial", *PHASES], "missing or reordered states")
    digests = [state(text, label) for label, text in states]
    phases = re.findall(r"^begin \w+ (\w+)\n(.*?)^status \1 (\d+)$", log, re.M | re.S)
    require([ph for ph, _, _ in phases] == list(PHASES), "missing phase")
    result = {}
    for i, (ph, text, rc) in enumerate(phases):
        items = (ansible if side == "ansible" else runcil)(text, ph)
        actions = [title if n is None else f"{title} [{USERS[n]}]" for title, n in items]
        result[ph] = [digests[i], digests[i + 1], check.change_log(actions), int(rc)]
    return result


def observation(logs, *, current=False):
    project = check.manifest()["p0070"]
    record = {k: project[k] for k in ("id", "revision", "blob")}
    pin = controller.locked()
    versions = "2.22.1 3.14.11" if current else f"{pin['core']} {pin['python']}"
    require(re.findall(r"^controller (.+)$", logs["ansible"], re.M) == [versions],
            "wrong or missing Ansible controller")
    record["controller"] = ({"core": "2.22.1", "pin": None} if current else
                            {"core": pin["core"], "pin": controller.PIN})
    record.update(status="measured", hosts=[HOST], unresolved=[], omitted=[])
    for side in check.SIDES:
        record[side] = {HOST: read(side, logs[side])}
    check.workflow(record, project)
    return record
