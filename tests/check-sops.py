#!/usr/bin/env python3
"""Exercise explicit provider permission with synthetic input and a stand-in."""
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile


STUB = r'''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import sys

with Path(os.environ["CALLS"]).open("a") as calls:
    calls.write("called\n")
if sys.argv[1:] != ["decrypt", "--input-type", "yaml", "--output-type", "json"]:
    sys.exit(67)
if sys.stdin.buffer.read() != Path(os.environ["INPUT"]).read_bytes():
    sys.exit(68)
print("EXCLUDE-provider-diagnostic", file=sys.stderr)
case = os.environ["REPLY"]
data = {
    "registry_token": "fixture-private-value",
    "agents": {
        name: {field: "fixture-private-" + name + "-" + field for field in ("client", "issuer")}
        for name in ("north", "south")
    }
}
if case == "changed":
    data["agents"]["south"]["issuer"] += "-changed"
if case == "missing":
    del data["agents"]["north"]["client"]
if case == "wrong":
    data["agents"]["north"]["client"] = False
if case == "extra":
    data["agents"]["east"] = {}
if case == "nested":
    data["agents"]["north"]["issuer"] = {"field": "fixture-private-other"}
if case == "large":
    data["registry_token"] *= 10000
if case == "broken":
    print("fixture-private-broken")
elif case == "duplicate":
    print(json.dumps(data).replace('"client":', '"client":"fixture-private-duplicate","client":'))
elif case == "ambiguous":
    print(json.dumps(data), json.dumps(data))
else:
    print(json.dumps(data))
if case == "error":
    sys.exit(7)
'''


def check(binary, work):
    base = work / "play"
    shutil.copytree(Path(__file__).parent / "protected-inputs", base)
    path = base / "settings.sops.yml"
    source = base / "playbook.yml"
    calls = work / "calls"
    stub = work / "sops"
    stub.write_text(STUB)
    stub.chmod(0o700)
    env = {k: v for k, v in os.environ.items() if not k.startswith("RUNCIL_SECRET_")}
    env.update(PATH=str(work) + os.pathsep + os.environ["PATH"], RUNCIL_HISTORY="off",
               RUNCIL_OFFLINE="1", CALLS=str(calls), INPUT=str(path))

    def run(*cmd, invoked=False, fails=False, reply="ok"):
        calls.write_bytes(b"")
        result = subprocess.run([binary, *cmd], cwd=base, stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=600, env=dict(env, REPLY=reply))
        text = result.stdout + result.stderr
        if b"EXCLUDE" in text or b"fixture-private-" in text or b"ENC[AES" in text:
            raise AssertionError("disclosure in the output of the tool")
        assert calls.read_text() == ("called\n" if invoked else ""), (cmd, reply, text[-400:])
        assert bool(result.returncode) == fails, (cmd, reply, text[-400:])
        return text

    run("check", source)
    run("convert", source, "-o", work / "converted")
    exported = work / "converted" / "playbook.rcl"
    run("build", "-o", work / "program", source)
    opts = ["run", "--sops-file", path]
    run(*opts, work / "program", fails=True)
    run(*opts, "--sops-file", path, source, fails=True)
    run(*opts, "--remote=local", source, fails=True)
    run("check", "--sops-file", path, source, fails=True)
    run("build", "--sops-file", path, source, fails=True)
    run("convert", "--sops-file", path, source, fails=True)
    run("lint", "--sops-file", path, source, fails=True)
    for entry in [source, exported]:
        dest = work / ("files-" + entry.suffix[1:])
        dest.mkdir()
        args = [entry, "--out", dest]
        run("run", *args, fails=True)
        run("run", *args, "--sops-file", path, fails=True)
        run(*opts, entry, "--help")
        run(*opts, entry, "--describe")
        run(*opts, entry, "--unknown", fails=True)
        run(*opts, entry, fails=True)
        run(*opts, *args, "--secret-env", "registry_token=MISSING", fails=True)
        run(*opts, *args, "--secrets-fd=0", fails=True)
        for case in ["error", "missing", "extra", "wrong", "nested", "broken",
                     "duplicate", "ambiguous", "large"]:
            error = run(*opts, *args, invoked=True, fails=True, reply=case)
            if case == "error":
                assert b"SOPS 3.10 or later" in error
            assert not list(dest.iterdir()), case
        run(*opts, *args, "--dry-run", invoked=True)
        assert not list(dest.iterdir())
        run("run", f"--sops-file={path}", *args, invoked=True)
        events = dest / "events"
        assert events.read_text() == "reload\n"
        for key in ["north", "south"]:
            for field, mode in [("client", 0o600), ("issuer", 0o640)]:
                leaf = dest / f"{key}.{field}"
                assert leaf.read_text() == f"fixture-private-{key}-{field}"
                assert stat.S_IMODE(leaf.stat().st_mode) == mode
        assert (dest / "service").read_text() == "registry=fixture-private-value\n"
        assert b" 0 changed," in run(*opts, *args, invoked=True)
        assert events.read_text() == "reload\n"
        run(*opts, *args, invoked=True, reply="changed")
        assert (dest / "south.issuer").read_text() == "fixture-private-south-issuer-changed"
        assert events.read_text() == "reload\nreload\n"
        print(entry.name, "passed provider consent, preview, apply, repeat and rotation")

    invalid = work / "bad.yml"
    for body in ["", "registry_token: EXCLUDE\n", path.read_text().replace("north:", "other:")]:
        invalid.write_text(body)
        run("run", "--sops-file", invalid, *args, fails=True)
    link = work / "link.yml"
    link.symlink_to(path)
    run("run", "--sops-file", link, *args, fails=True)
    inventory = base / "hosts.yml"
    both = work / "both"
    both.mkdir()
    inventory.write_text("all:\n  hosts:\n    builder:\n      ansible_connection: local\n"
                         f'      out: "{both}"\n')
    local = ["--allow-local-inventory", "--inventory", inventory, source]
    run("run", *local, fails=True)
    run(*opts, "--inventory", inventory, source, fails=True)
    assert not list(both.iterdir())
    run(*opts, *local, "--unknown", fails=True)
    run(*opts, *local, "--tags", "absent", fails=True)
    run(*opts, *local, "--dry-run", invoked=True)
    assert not list(both.iterdir())
    run(*opts, *local, invoked=True)
    assert (both / "service").read_text() == "registry=fixture-private-value\n"
    assert b" 0 changed," in run(*opts, *local, invoked=True)
    # The generated local argument file is rewound after validation. A
    # manifest command must not run when an option or tag is invalid.
    manifest = base / "runcil.yaml"
    manifest.write_text(
        "language: 1\nsecrets:\n"
        "  registry_token:\n"
        "    command: [sh, -c, 'echo called >> \"$CALLS\" && echo fixture-private-value']\n"
        + "".join(f"  sops_agents_{agent}_{key}: {{env: PUBLIC_STUB}}\n"
                  for agent in ("north", "south") for key in ("client", "issuer")))
    manifest.chmod(0o600)
    env["PUBLIC_STUB"] = "fixture-private-sample"
    run("run", *local, "--unknown", fails=True)
    run("run", *local, "--tags", "absent", fails=True)
    run("run", *local, "--dry-run", invoked=True)
    manifest.unlink()
    for file in [work / "program", *(work / "converted").rglob("*")]:
        if file.is_file():
            assert b"fixture-private-" not in file.read_bytes()
    print("Independent permissions and protected values verified")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as root:
        check(Path(sys.argv[1]).resolve(), Path(root).resolve())
