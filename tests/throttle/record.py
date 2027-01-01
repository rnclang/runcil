#!/usr/bin/env python3
"""Record the two items executed by one local host."""
from pathlib import Path
import sys
import time


root = Path(__file__).resolve().parent
trace = root / "trace"
host, item = sys.argv[1:]


def note(event):
    with trace.open("a") as out:
        out.write(f"{event} {host} {item}\n")


note("begin")
if item == "a":
    # The first wave must fill all available slots. Slow machines can take
    # their time. A scheduler that serializes an unlimited task must fail.
    count = int((root / "expected").read_text())
    deadline = time.monotonic() + 30
    while sum(line.startswith("begin ") and line.endswith(" a")
              for line in trace.read_text().splitlines()) < count:
        if time.monotonic() >= deadline:
            raise SystemExit("too few concurrent hosts: " + trace.read_text())
        time.sleep(0.01)
note("end")
