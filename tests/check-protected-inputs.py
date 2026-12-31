#!/usr/bin/env python3
"""Check file effects and diagnostics using inert inputs instead of decryption."""
from pathlib import Path
import os
import shutil
import stat
import subprocess
import sys
import tempfile


def check(binary, work):
    base = work / "play"
    shutil.copytree(Path(__file__).parent / "protected-inputs", base)
    canary = work / "called"
    fake = work / "sops"
    fake.write_text('#!/bin/sh\ntouch "$CALLED"\nexit 1\n')
    fake.chmod(0o700)
    env = dict(os.environ, PATH=str(work) + os.pathsep + os.environ["PATH"],
               CALLED=str(canary), RUNCIL_HISTORY="off", RUNCIL_OFFLINE="1")
    source = base / "playbook.yml"
    names = ["registry_token"] + [
        "sops_agents_" + key + "_" + field
        for key in ["north", "south"] for field in ["client", "issuer"]
    ]
    values = {k: "hidden-fixture-" + str(i) + "-$1" for i, k in enumerate(names)}

    def run(*cmd, fails=False):
        result = subprocess.run(cmd, cwd=base, env=env, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=120)
        output = result.stdout + result.stderr
        if canary.exists() or b"EXCLUDE" in output or b"hidden-fixture-" in output:
            raise AssertionError("decryption or disclosure while processing a protected input")
        if (result.returncode != 0) != fails:
            raise AssertionError(output.decode(errors="replace")[-800:])
        return output

    def inspect(path):
        data = path.read_bytes()
        if b"EXCLUDE" in data or b"hidden-fixture-" in data or b"ENC[AES" in data:
            raise AssertionError("an artifact contains part of a protected value")

    exported = work / "exported"
    run(binary, "convert", source, "-o", exported)
    for artifact in exported.rglob("*"):
        if artifact.is_file():
            inspect(artifact)
    program = exported / "playbook.rcl"
    text = program.read_text()
    assert all(f"secret {n}: string" in text for n in names)
    assert "param registry_token:" not in text
    role = (exported / "roles/client/client.rcl").read_text()
    # Only the two inputs used by one copy travel to its operation. Values
    # marked secret stay secret at this boundary, including the no_log case.
    for n in names:
        if n.startswith("sops_agents_"):
            assert role.count(f"secret {n}: string") == 2, n
            assert f"param {n}:" not in role
            assert role.count(f"{n}: {n}") == 1
    assert role.count("    using:\n") == 2
    assert role.count("sensitive: true") >= 2
    assert "settings.sops.yml [agents][south][client]" in text
    assert "settings.sops.yml [registry_token]" in text
    manifest = exported / "runcil.yaml"
    assert not manifest.exists() or "command:" not in manifest.read_text()
    for entry in [source, program]:
        run(binary, "check", entry)
        target = work / ("run-" + entry.suffix[1:])
        run(binary, "build", "-o", target, entry)
        inspect(target)
        dest = work / ("files-" + entry.suffix[1:])
        dest.mkdir()
        args = [target, "--out", dest]
        expected = {}
        for n in names:
            path = work / n
            path.write_text(values[n])
            args.extend(["--secret-file", f"{n}={path}"])
        for key in ["north", "south"]:
            for field, perm in [("client", 0o600), ("issuer", 0o640)]:
                expected[f"{key}.{field}"] = (values[f"sops_agents_{key}_{field}"], perm)
        expected["service"] = ("registry=" + values["registry_token"] + "\n", 0o600)

        run(*args[:-2], fails=True)
        # A failed first item must not leak its input or cancel the next
        # item. A partially successful task must not notify its handler.
        partial = dest.with_name(dest.name + "-partial")
        partial.mkdir()
        (partial / "south.client").mkdir()
        run(target, "--out", partial, *args[3:], "--events", "json", fails=True)
        assert (partial / "north.client").read_text() == values["sops_agents_north_client"]
        assert not (partial / "events").exists()
        run(*args, "--dry-run")
        assert not list(dest.iterdir())
        run(*args)
        for name, (body, mode) in expected.items():
            f = dest / name
            assert f.read_text() == body, name
            assert stat.S_IMODE(f.stat().st_mode) == mode
        events = dest / "events"
        assert events.read_text() == "reload\n"
        assert b" 0 changed," in run(*args)
        (work / "sops_agents_north_client").write_text("hidden-fixture-rotated")
        orig = {item.name: item.read_bytes() for item in dest.iterdir()}
        run(*args, "--dry-run")
        assert all((dest / k).read_bytes() == v for k, v in orig.items())
        run(*args)
        assert events.read_text() == "reload\nreload\n"
        assert (dest / "north.client").read_text() == "hidden-fixture-rotated"
        assert all((dest / k).read_bytes() == v for k, v in orig.items()
                   if k not in ["north.client", "events"])
        assert b" 0 changed," in run(*args)
        print(f"{entry.name} passed missing input, preview, apply, repeat and one-field change")

    # Each invalid form must be visible to both entry points. No original
    # value or encryption metadata belongs in a diagnostic or an artifact.
    model = source.read_text()
    data = base / "settings.sops.yml"
    original = data.read_text()
    tasks = base / "roles/client/tasks/main.yml"
    contents = tasks.read_text()
    index = 0

    def rejected(label, *, play=model, content=contents, body=original):
        nonlocal index
        index += 1
        source.write_text(play)
        tasks.write_text(content)
        if body is not None:
            data.write_text(body)
        folder = work / f"manual-{index}"
        for cmd in [
            (binary, "check", "--os", "linux", source),
            (binary, "convert", source, "-o", folder),
        ]:
            try:
                run(*cmd, fails=True)
            except AssertionError as error:
                raise AssertionError(f"{label} ({cmd[1]})") from error
        for artifact in folder.rglob("*"):
            if artifact.is_file():
                inspect(artifact)

    rejected("missing field", content=contents.replace("item.value.client", "item.value.unknown"))
    rejected("default is not an encrypted group",
             content=contents.replace("item.value.client", "item.key"))
    rejected("scalar replaced by task vars", content=contents.replace(
        "  template:", "  vars: {registry_token: plain}\n  template:"))
    rejected("generated name replaced by task vars", content=contents.replace(
        "  copy:", "  vars: {sops_agents_south_client: plain}\n  copy:"))
    rejected("registered data", content=contents.replace(
        "  no_log: true", "  register: writes\n  no_log: true"))
    rejected("non-default loop variable", content=contents.replace(
        "  no_log: true", "  loop_control: {loop_var: other}\n  no_log: true"))
    rejected("unrelated field", content=contents.replace("item.key }}.issuer", "item.value.client }}.issuer"))
    rejected("task var", play=model.replace("  roles:", "  vars: {registry_token: plain}\n  roles:"))
    rejected("invalid suffix", body=original.replace("type:str]", "type:bytes]", 1))
    rejected("missing metadata", body=original.split("\nsops:")[0])
    rejected("unencrypted field", body=original.replace(
        "ENC[AES256_GCM,data:EXCLUDEAA,iv:unused,tag:unused,type:str]", "EXCLUDE-raw"))
    rejected("duplicate key", body=original.replace("north:", "south:"))
    rejected("invalid label", body=original.replace("north:", "bad'name:"))
    rejected("unsafe label", body=original.replace("north:", "..:"))
    rejected("ambiguous encoding", body=original.replace(
        "north:", "one.two:").replace("south:", "one_dot_two:"))
    rejected("mixed data", body=original.replace("agents:", "ignored: [EXCLUDE]\nagents:"))
    rejected("unknown metadata type", body=original.replace("mac: ENC", "mac: XENC"))
    rejected("empty group", body=original.replace("agents:", "other: {}\nagents:"))
    rejected("unsupported option", play=model.replace("        file:", "        name: nested\n        file:"))
    rejected("different module", play=model.replace("community.sops.", "another.sops."))
    rejected("conditional load", play=model.replace("  roles:", "      when: ready\n  roles:"))
    rejected("dynamic path", play=model.replace("settings.sops.yml", "'{{ file }}'"))
    rejected("escape", play=model.replace("settings.sops.yml", "../play/settings.sops.yml"))
    rejected("absolute path", play=model.replace("settings.sops.yml", str(data)))
    rejected("another play", play=model + "\n- hosts: all\n  tasks: []\n")
    rejected("unused inputs", play=model.split("  roles:")[0] + "  tasks: []\n")
    # Resolve literal public vars_files before comparing names. A distinct
    # value can be used alongside the protected names.
    (base / "extra.yml").write_text("ordinary: true\n")
    with_vars = model.replace("  roles:", "  vars_files: extra.yml\n  roles:")
    source.write_text(with_vars)
    run(binary, "check", "--os", "linux", source)
    run(binary, "convert", source, "-o", work / "with-vars")
    program_vars = (work / "with-vars" / "playbook.rcl").read_text()
    assert all(f"secret {n}: string" in program_vars for n in names)
    (base / "extra.yml").write_text("registry_token: plain\n")
    rejected("vars_files collision", play=with_vars)
    rejected("two reads", play=model.replace("  roles:", model[model.index("    - name: Load"):model.index("  roles:")] + "  roles:"))
    data.unlink()
    rejected("absent", body=None)
    other = base / "other.yml"
    other.write_text(original)
    data.symlink_to(other.name)
    rejected("symbolic link", body=None)
    data.unlink()
    alt = base / "vars"
    alt.mkdir()
    shadow = alt / data.name
    shadow.write_text(original)
    rejected("two possible paths")
    shadow.unlink()
    shadow.symlink_to(other)
    rejected("shadowing link")
    print(f"Rejected {index} unsupported configurations without disclosing any values")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as path:
        check(Path(sys.argv[1]).resolve(), Path(path).resolve())
