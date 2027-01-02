"""Exercise inventory connections against the disposable servers of run-over-hosts.sh."""

import json
import os
from pathlib import Path
import subprocess
import sys
import time


runcil = Path(sys.argv[1]).resolve()
work = Path(sys.argv[2]).resolve()
online, late = (int(port) for port in sys.argv[3:5])
start_server = sys.argv[5:]
os.umask(0o077)
here = work / ("connect-" + os.environ["RUNCIL_LINK"])
here.mkdir()
os.chdir(here)
# Only the CLI should see the fixture's home and empty agent. Starting
# the second server needs the original Docker context and environment.
client = dict(
    os.environ,
    HOME=str(work / "home"),
    RUNCIL_CACHE=str(work / "cache"),
    RUNCIL_HISTORY="off",
    SSH_AUTH_SOCK="",
)

inventory = f"""defaults: {{user: rcl}}
hosts:
  online: {{address: 127.0.0.1, port: {online}}}
  late: {{address: 127.0.0.1, port: {late}}}
"""
Path("hosts.yaml").write_text(inventory)
local = """param self: Host

local.exec ["touch", self.name]
"""
remote = """
facts as machine

exec.read ["id", "-un"] as who

output: [machine.output.kernel, who.text]
"""
hosts = ("online", "late")


def run(source, *args, status=0, start=False, entry="site.rcl", hosts_file="hosts.yaml"):
    for name in hosts:
        Path(name).unlink(missing_ok=True)
    if source is not None:
        Path(entry).write_text(source)
    cmd = [
        runcil, "run", "--inventory", hosts_file, "--verify", "new",
        "--identity-file", work / "keys/id_ed25519", "--events", "json",
        *args, entry,
    ]
    with open("out", "w") as out, open("log", "w") as log:
        with subprocess.Popen(cmd, stdout=out, stderr=log, env=client) as process:
            try:
                if start:
                    # No clock-based guess about when the scenario starts.
                    deadline = time.monotonic() + 90
                    while not Path("late").exists() and process.poll() is None:
                        if time.monotonic() >= deadline:
                            raise TimeoutError("local preparation did not run")
                        time.sleep(0.05)
                    if Path("late").exists():
                        subprocess.run(start_server, check=True, timeout=30)
                        Path("ready").touch()
                process.wait(timeout=90)
            finally:
                if process.poll() is None:
                    process.kill()
    messages = Path("log").read_text()
    assert process.returncode == status, (cmd, process.returncode, messages)
    return [json.loads(line) for line in messages.splitlines() if line.startswith("{")]


def openings(events):
    return [event for event in events if event["event"] == "opening"]


def position(event):
    return event["at"], event["path"]


def check_failure(events, outcome):
    assert any(
        event["event"] == "host"
        and event["name"] == "late"
        and event["outcome"] == outcome
        and event["error"]["code"] == "RCL5301"
        for event in events
    ), events


# A local operation followed by a skipped remote read needs no SSH session.
only_local = local + '\nexec.read ["id"]:\n    when: false\n'
events = run(only_local, status=1)
check_failure(events, "notReached")
assert not any(Path(host).exists() for host in hosts)
for options in (("--connect", "lazy"), ()):
    if not options:
        Path("runcil.yaml").write_text("language: 1\ninventory: {connect: lazy}\n")
    events = run(only_local, *options)
    assert not openings(events)
    assert all(Path(host).is_file() for host in hosts)
events = run(only_local, "--connect=eager", status=1)
check_failure(events, "notReached")
assert not any(Path(host).exists() for host in hosts)

# An unsuccessful connection belongs to the operation, including its retries.
events = run(local + remote, "--limit=late", status=1)
check_failure(events, "failed")
assert Path("late").exists()
facts, = [e for e in events if e["event"] == "started" and e.get("operation") == "facts"]
assert facts["at"].endswith("site.rcl:5:1")
assert [position(e) for e in openings(events)] == [position(facts)] * 3

# Deferring the connection keeps argument validation ahead of all effects.
Path("hosts.yaml").write_text(inventory.replace(
    f"port: {online}", f"port: {online}, vars: {{count: 2}}"
))
events = run("param count: int\n" + local, status=1)
assert not openings(events)
assert not any(Path(host).exists() for host in hosts)
assert any(
    e["event"] == "host" and e["name"] == "late" and e["error"]["code"] == "RCL6103"
    for e in events
)
Path("hosts.yaml").write_text(inventory)
Path("runcil.yaml").unlink()

# Direct and exported playbooks use the same timing without a CLI option.
Path("hosts.ini").write_text(
    f"[web]\nlate ansible_host=127.0.0.1 ansible_port={late} ansible_user=rcl\n"
)
marker = Path.cwd() / "delegated"
options = {"content": "ready", "dest": str(marker), "mode": "0600"}
delegated = {"copy": options, "delegate_to": "localhost"}
for name, gather, task in (
    ("local", False, delegated),
    ("gather", True, delegated),
    ("shorthand", False, {"local_action": "ansible.builtin.copy", "args": options}),
    ("mapping", True, {"local_action": {"module": "copy", **options}}),
):
    play = {"hosts": "all", "tasks": [task]}
    if not gather:
        play["gather_facts"] = False
    Path("site.yml").write_text(json.dumps([play]) + "\n")
    target = Path(name)
    subprocess.run(
        [runcil, "convert", "site.yml", "hosts.ini", "-o", target],
        check=True, timeout=60, env=client,
    )
    for entry, hosts_file in (
        ("site.yml", "hosts.ini"),
        (target / "site.rcl", target / "hosts.yaml"),
    ):
        for flags in ((), ("--dry-run",)):
            events = run(None, *flags, entry=entry, hosts_file=hosts_file, status=int(gather))
            if gather:
                check_failure(events, "failed")
                step, = [e for e in events if e["event"] == "started" and e.get("operation") == "facts"]
                assert [position(e) for e in openings(events)] == [position(step)] * 3
            else:
                assert not openings(events)
            if not gather and not flags:
                assert marker.read_text() == "ready"
                marker.unlink()
            else:
                assert not marker.exists()
        if not gather:
            events = run(None, "--connect=eager", entry=entry, hosts_file=hosts_file, status=1)
            check_failure(events, "notReached")
            assert not marker.exists()

# An implicit gather follows the play tags. A task may still run without
# it. With no play tags the gather has always, even with no task tags.
for name, play_tags, task_tags, flags in (
    ("deploy", ["deploy"], ["prepare"], ("--tags", "prepare")),
    ("untagged", [], [], ("--skip-tags", "always")),
):
    task = {"copy": {"content": "ready", "dest": str(marker), "mode": "0600"},
            "delegate_to": "localhost"}
    play = {"hosts": "all", "tasks": [task]}
    if play_tags:
        play["tags"] = play_tags
        task["tags"] = task_tags
    Path("site.yml").write_text(json.dumps([play]) + "\n")
    target = Path(name)
    subprocess.run(
        [runcil, "convert", "site.yml", "hosts.ini", "-o", target],
        check=True, timeout=60, env=client,
    )
    for entry, hosts_file in (
        ("site.yml", "hosts.ini"),
        (target / "site.rcl", target / "hosts.yaml"),
    ):
        events = run(None, *flags, entry=entry, hosts_file=hosts_file)
        assert not openings(events)
        assert marker.read_text() == "ready"
        marker.unlink()

# Only let the second server start after its local step runs. The other
# host can keep going independently. Both reuse the session for exec.read.
Path("prepare").write_text("""set -eu
touch "$1"
if [ "$1" = late ]; then
    for attempt in $(seq 1 60); do
        [ ! -f ready ] || exit 0
        sleep 1
    done
    exit 1
fi
""")
prepare = local.replace('"touch"', '"sh", "./prepare"')
events = run(prepare + remote, "--connect=lazy", start=True)
assert json.loads(Path("out").read_text()) == {name: ["Linux", "rcl"] for name in hosts}
assert all(Path(host).exists() for host in hosts)
assert len(openings(events)) == 2
assert sum(e["event"] == "closed" for e in events) == 2
for i in range(2):
    started, = [
        e for e in events if e["event"] == "started" and e.get("operation") == "facts"
        and e["path"][0]["index"] == i
    ]
    assert [position(e) for e in openings(events)].count(position(started)) == 1
