#!/usr/bin/env python3
"""Compare a single local host with Ansible without making an SSH connection."""

import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile


def check(binary, work):
    base = work / "play"
    shutil.copytree(Path(__file__).parent / "local-inputs", base)
    canary = work / "attempted-ssh"
    stub = work / "ssh"
    stub.write_text('#!/bin/sh\ntouch "$CANARY"\nexit 1\n')
    stub.chmod(0o700)
    env = dict(os.environ, PATH=str(work) + os.pathsep + os.environ["PATH"],
               RUNCIL_HISTORY="off", RUNCIL_OFFLINE="1", CANARY=str(canary),
               ANSIBLE_HOME=str(work / "ansible"), ANSIBLE_NOCOLOR="1",
               ANSIBLE_NOCOWS="1", ANSIBLE_RETRY_FILES_ENABLED="false")

    def run(*cmd, fails=False):
        result = subprocess.run(cmd, cwd=base, env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=600)
        output = result.stdout + result.stderr
        assert not canary.exists()
        assert b"EXCLUDE" not in output
        assert bool(result.returncode) == fails, output.decode(errors="replace")[-800:]
        return output

    host = base / "hosts.yml"
    play = base / "site.yml"
    inventory = host.read_text()
    original = play.read_text()
    all_values = work / "all"
    folder = work / "paired"
    note = run(binary, "convert", host, "-o", all_values)
    assert b"--args-file" in note and b"local" in note
    assert not (all_values / "hosts.yaml").exists()
    keys = "hosts.args.yaml"
    entire = (all_values / keys).read_text()
    assert "unused:" in entire and "ansible_" not in entire
    run(binary, "convert", play, host, "-o", folder)
    assert not (folder / "hosts.yaml").exists()
    args = folder / keys
    text = args.read_text()
    assert "unused" not in text and "original" not in text
    assert 'endpoint: "https://site/"' in text and "count: 6" in text
    assert "enabled: true" in text and "label: site" in text
    run(binary, "build", folder / "site.rcl", "-o", work / "render")
    expected = b"site 7 on https://site/"
    consent = "--allow-local-inventory"
    denied = work / "denied"
    def reject(*opts, entry=play):
        run(binary, "run", *opts, entry, "--output-var", denied, fails=True)
        assert not denied.exists(), opts

    run(binary, "check", "--os", "linux", play)
    reject()
    reject("--inventory", host)
    reject(consent)
    reject(consent, consent, "--inventory", host)
    reject(consent + "=true", "--inventory", host)
    reject(consent, "--inventory", host, "--inventory", host)
    reject(consent, "--inventory", host, "--args-file", args)
    reject(consent, "--inventory", host, "--limit=builder")
    reject(consent, "--inventory", host, "--forks=2")
    reject(consent, "--inventory", host, "--remote=local")
    reject(consent, "--inventory", host, entry=folder / "site.rcl")
    reject(consent, "--inventory", host, entry=work / "render")
    (base / "tasks.yml").write_text(original.split("  tasks:\n")[1])
    reject(consent, "--inventory", host, entry=base / "tasks.yml")
    # Choosing the controller for one task does not authorize an inventory
    # host to run on the controller. Check both sides with the same play.
    action = base / "action.yml"
    action.write_text("""- hosts: builder
  gather_facts: false
  tasks:
    - local_action:
        module: copy
        content: ready
        dest: "{{ output }}"
        mode: "0600"
""")
    reject("--inventory", host, entry=action)
    dest = work / "authorized"
    run(binary, "run", consent, "--inventory", host, action, "--output-var", dest)
    assert dest.read_bytes() == b"ready"

    for engine in ["ansible", "converted", "direct"]:
        dest = work / (engine + "-file")
        if engine == "ansible":
            values = {"output": str(dest), "ansible_python_interpreter": sys.executable}
            cmd = ["ansible-playbook", "-i", host, play, "-e", json.dumps(values)]
            preview = "--check"
        elif engine == "direct":
            cmd = [binary, "run", consent, "--inventory", host, play, "--output-var", dest]
            preview = "--dry-run"
        else:
            cmd = [work / "render", "--args-file", args, "--output-var", dest]
            preview = "--dry-run"
        for first in [True, False]:
            if not first:
                dest.write_bytes(b"drift")
            run(*cmd, preview)
            if first:
                assert not dest.exists()
            else:
                assert dest.read_bytes() == b"drift"
            run(*cmd)
            assert dest.read_bytes() == expected
            assert stat.S_IMODE(dest.stat().st_mode) == 0o600
            before = dest.stat().st_mtime_ns
            repeated = run(*cmd)
            assert (b"changed=0" if engine == "ansible" else b" 0 changed,") in repeated
            assert dest.read_bytes() == expected and dest.stat().st_mtime_ns == before
        print(engine, "passed preview, application, repeat and repair")

    # A pre-task can declare protected fields in a play with public arguments.
    # Neither input implies permission to run a provider.
    protected = base / "mixed"
    shutil.copytree(Path(__file__).parent / "protected-inputs", protected)
    shutil.copyfile(stub, work / "sops")
    (work / "sops").chmod(0o700)
    pair = work / "mixed-export"
    (protected / host.name).write_text(inventory + '      out: "/tmp/example"\n')
    run(binary, "convert", protected / host.name, protected / "playbook.yml", "-o", pair)
    public = (pair / keys).read_text()
    assert "out:" in public and "/tmp/example" in public
    assert "token" not in public and "sops" not in public and "unused" not in public
    program = (pair / "playbook.rcl").read_text()
    assert program.count("secret ") == 5
    assert "registry_token" in program and "sops_agents_south_client" in program
    assert "ENC[AES" not in program
    run(binary, "check", "--os", "linux", pair / "playbook.rcl")

    # A role may declare the only public input in an embedded Params record.
    # A play variable still has precedence over this inventory value.
    role = base / "roles/web"
    for subdir in ["defaults", "tasks"]:
        (role / subdir).mkdir(parents=True)
    (role / "defaults/main.yml").write_text("port: 80\n")
    (role / "tasks/main.yml").write_text('- debug:\n    msg: "port={{ port }}"\n')
    host.write_text(inventory + "      port: 8080\n")
    for pos, (selector, overrides, port) in enumerate([
        ("builder", "", 8080), ("[builder]", "", 8080),
        ("[all]", "  vars: {port: 8081}\n", 8081),
    ]):
        play.write_text(f"- hosts: {selector}\n  gather_facts: false\n{overrides}  roles: [web]\n")
        dest = work / f"role-{pos}"
        run(binary, "convert", host, play, "-o", dest)
        values = (dest / keys).read_text()
        if overrides:
            assert "port:" not in values
        else:
            assert "embed web.Params" in (dest / "site.rcl").read_text()
            assert "port: 8080" in values
        expected = f"port={port}".encode()
        assert expected in run("ansible-playbook", "-i", host, play)
        assert expected in run(binary, "run", dest / "site.rcl", "--args-file", dest / keys)
    # A host read only inside a role also comes through embedded Params.
    play.write_text("- hosts: builder\n  gather_facts: false\n  roles: [web]\n")
    (role / "tasks/main.yml").write_text(
        '- debug:\n    msg: "host={{ inventory_hostname }}"\n')
    dest = work / "role-host"
    run(binary, "convert", host, play, "-o", dest)
    assert "embed web.Params" in (dest / "site.rcl").read_text()
    assert "builder" in (dest / keys).read_text()
    assert b"host=builder" in run("ansible-playbook", "-i", host, play)
    assert b"host=builder" in run(binary, "run", consent, "--inventory", host, play)
    assert b"host=builder" in run(binary, "run", dest / "site.rcl", "--args-file", dest / keys)
    host.write_text(inventory + "      labels: [{'True': yes, '01': value}]\n")
    run(binary, "convert", host, "-o", work / "string-keys")
    labels = (work / "string-keys" / keys).read_text()
    assert '"True": true' in labels and '"01": value' in labels
    host.write_text(inventory)

    # An INI inventory and host_vars take the same route.
    (base / "local.ini").write_text("[workers]\nbuilder ansible_connection=local count=4\n")
    sub = base / "host_vars"
    sub.mkdir()
    (sub / "builder.yml").write_text("count: 9\n")
    run(binary, "convert", "local.ini", "-o", work / "ini")
    assert "count: 9" in (work / "ini/local.args.yaml").read_text()
    shutil.rmtree(sub)
    run(binary, "convert", host, "-o", all_values, fails=True)
    assert entire == (all_values / keys).read_text()
    for i, content in enumerate([
        original.replace("hosts: builder", "hosts: elsewhere"),
        original.replace("hosts: builder", "hosts: []"),
        original.replace("hosts: builder", "hosts: [builder, elsewhere]"),
        original.replace("hosts: builder", "hosts: ['{{ target }}']"),
        original.replace("hosts: builder", "hosts: builder\n  connection: ssh"),
        original + "\n- hosts: builder\n  tasks: []\n",
    ]):
        play.write_text(content)
        reject(consent, "--inventory", host)
        dest = work / f"bad-play-{i}"
        run(binary, "convert", host, play, "-o", dest, fails=True)
        assert not (dest / keys).exists()
    play.write_text(original)
    for i, content in enumerate([
        inventory + "      ansible_host: elsewhere\n",
        inventory + "      ansible_user: remote\n",
        inventory + "      ansible_password: EXCLUDE\n",
        inventory + "      labels: [{true: a, 'True': b}]\n",
        inventory + "      labels: {nested: [{10: EXCLUDE}]}\n",
        inventory + "      extra: '{{ missing }}'\n",
        inventory + "      token: !vault |\n        EXCLUDE\n",
        inventory + "      token: 'ENC[AES256_GCM,data:EXCLUDE]'\n",
        inventory + "      labels: ['EXCLUDE', '$ANSIBLE_VAULT;1.1;AES256']\n",
        inventory + "    remote:\n      ansible_connection: ssh\n",
        inventory + "    another:\n      ansible_connection: local\n",
        inventory.replace("connection: local", "connection: '{{ mode }}'"),
    ]):
        host.write_text(content)
        reject(consent, "--inventory", host)
        dest = work / f"bad-{i}"
        run(binary, "convert", host, "-o", dest, fails=True)
        assert not (dest / keys).exists()
        for path in dest.rglob("*"):
            if path.is_file():
                assert b"EXCLUDE" not in path.read_bytes()
    host.write_text(inventory.replace("connection: local", "connection: ssh"))
    reject(consent, "--inventory", host)
    run(binary, "convert", host, "-o", work / "remote")
    assert (work / "remote/hosts.yaml").exists()
    assert not (work / "remote" / keys).exists()
    print("Verified argument selection, INI, host overrides, refusals and SSH output")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as path:
        check(Path(sys.argv[1]).resolve(), Path(path).resolve())
