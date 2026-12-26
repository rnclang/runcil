"""Prints the extended attributes of the paths that it reads, which end with NUL.
An ACL is one of them. A line is the path, the name and the value in
hexadecimal digits, each with a NUL."""

import os
import sys

for path in sys.stdin.buffer.read().split(b"\0")[:-1]:
    for name in sorted(os.listxattr(path, follow_symlinks=False)):
        value = os.getxattr(path, name, follow_symlinks=False)
        # A name can have bytes that are not UTF-8.
        name = name.encode(errors="backslashreplace")
        sys.stdout.buffer.write(b"\0".join((path, name, value.hex().encode(), b"")))
