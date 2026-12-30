#!/usr/bin/env python3
"""Compare literal replacement data and failures in both forms of a playbook."""

from pathlib import Path
import subprocess
import sys
import tempfile


def run(*args, fail=False):
    result = subprocess.run(args, text=True, capture_output=True, stdin=subprocess.DEVNULL)
    output = result.stdout + result.stderr
    if (result.returncode != 0) != fail:
        raise AssertionError(f"{args[0]} exited with {result.returncode}\n{output}")
    return output


def check(runcil, work):
    play = Path("tests/compared/rewrite/playbook.yml").resolve()
    run(runcil, "convert", play, "-o", work / "generated")
    original = "one=service://localhost:9000\ntwo=service://localhost:9000\nkeep=none\n"
    for entry in [play, work / "generated/playbook.rcl"]:
        out = work / entry.suffix
        out.mkdir()
        program = work / "rewrite"
        run(runcil, "build", "-o", program, entry)
        base = [program, "--out", out]
        run(*base, fail=True)
        run(*base, "--bypass", "--endpoint", r"skip\1")
        value = "node-$0-$1-$" + "{2}-$$-é"
        args = [*base, "--endpoint", value]
        run(*args, "--dry-run")
        if list(out.iterdir()):
            raise AssertionError("an invalid, skipped or previewed step wrote a file")
        run(*args)
        clients = out / "clients"
        expected = original.replace("localhost:9000", value + ":8443")
        if clients.read_text() != expected or (out / "other").read_text() != original:
            raise AssertionError("replacement data was expanded or an unrelated line changed")
        if (out / "groups").read_text() != "j,a0,${1}":
            raise AssertionError("an indexed group or a literal dollar changed")
        if " 0 changed," not in run(*args):
            raise AssertionError("repeat application changed a file")
        clients.write_text("unchanged\n")
        for value in [r"\1", r"node\g<1>", r"$\n", "tail\\"]:
            for flags in [["--dry-run"], []]:
                log = run(*base, "--endpoint", value, *flags, fail=True)
                if "RCL4005" not in log or clients.read_text() != "unchanged\n":
                    raise AssertionError(log)
        print(f"{entry.name} kept replacement text literal and rejected dynamic escapes")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as name:
        check(Path(sys.argv[1]).resolve(), Path(name))
