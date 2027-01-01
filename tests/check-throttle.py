#!/usr/bin/env python3
"""Compare a task limit across three local Ansible hosts and three Runcil iterations."""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile


HOSTS = ("one", "two", "three")


def peak(trace):
    # A host owns its slot through both items, including the gap between them.
    events = {host: [] for host in HOSTS}
    active = set()
    high = 0
    for line in trace.splitlines():
        action, host, item = line.split()
        events[host].append((action, item))
        if (action, item) == ("begin", "a"):
            active.add(host)
        assert host in active, trace
        high = max(high, len(active))
        if (action, item) == ("end", "b"):
            active.remove(host)
    for seen in events.values():
        assert seen == [("begin", "a"), ("end", "a"), ("begin", "b"), ("end", "b")], trace
    assert not active, trace
    return high


def compare(binary, work, limit):
    base = work / str(limit)
    shutil.copytree(Path(__file__).parent / "throttle", base)
    config = base / "ansible.cfg"
    config.write_text("[defaults]\nretry_files_enabled = False\n")
    env = dict(os.environ, RUNCIL_HISTORY="off", RUNCIL_OFFLINE="1", ANSIBLE_CONFIG=str(config),
               ANSIBLE_HOME=str(work / "ansible"), ANSIBLE_NOCOLOR="1",
               ANSIBLE_NOCOWS="1", ANSIBLE_RETRY_FILES_ENABLED="false")

    def run(*cmd):
        result = subprocess.run(cmd, cwd=base, env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=300)
        output = result.stdout + result.stderr
        assert result.returncode == 0, (cmd, output.decode(errors="replace")[-1400:])

    site = base / "site.yml"
    template = site.read_text()
    assert template.count("throttle: 1") == 1
    site.write_text(template.replace("throttle: 1", f"throttle: {limit}"))
    expected = limit or len(HOSTS)
    (base / "expected").write_text(str(expected))
    recorder = str(base / "record.py")
    inventory = {h: {"unit": h, "ansible_connection": "local"} for h in HOSTS}
    (base / "hosts.yml").write_text(json.dumps({"all": {"hosts": inventory}}))
    values = {"ansible_python_interpreter": sys.executable, "recorder": recorder}
    trace = base / "trace"
    run("ansible-playbook", "-f", "3", "-i", "hosts.yml", "site.yml", "-e", json.dumps(values))
    reference = peak(trace.read_text())
    assert reference == expected, trace.read_text()

    run(binary, "convert", "site.yml", "-o", "out")
    run(binary, "check", "all.rcl")
    for mode in ("merged", "objects"):
        trace.write_text("")
        run(binary, "run", "--link", mode, "all.rcl", "--recorder", recorder)
        got = peak(trace.read_text())
        assert got == reference, (mode, got, reference, trace.read_text())
        print(f"throttle={limit} {mode} peak={got} matches Ansible", flush=True)


if __name__ == "__main__":
    if not __debug__:
        raise SystemExit("Run without -O")
    cli = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as tmp:
        for throttle in (1, 2, 0):
            compare(cli, Path(tmp).resolve(), throttle)
