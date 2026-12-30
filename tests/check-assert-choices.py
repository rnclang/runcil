#!/usr/bin/env python3
"""Exercise an assertion that actually fails, in both compiled forms."""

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
    play = Path("tests/compared/assert-choices/playbook.yml").resolve()
    choices = [
        "stable", "canary", "a,b", "O'Brien", 'a"b', "a'\"b", "end\\", "two\nlines", "é", "$5", "",
    ]
    expected = f"Unknown nightly. Expected one of {choices}."
    run(runcil, "convert", play, "-o", work / "generated")
    for entry in [play, work / "generated/playbook.rcl"]:
        program = work / "program"
        run(runcil, "build", "-o", program, entry)
        for flags in [["--dry-run"], []]:
            log = run(program, "--out", work, "--channel", "nightly", *flags, fail=True)
            if expected not in log or (work / "marker").exists():
                raise AssertionError(log)
        print(f"{entry.name} rejected the value before writing the file")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as name:
        check(Path(sys.argv[1]).resolve(), Path(name))
