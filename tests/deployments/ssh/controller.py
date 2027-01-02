"""Build the p0070 reference offline, in the author's Python environment."""

import hashlib
import io
import json
from pathlib import Path
import subprocess
import tarfile

from check import require

HERE = Path(__file__).resolve().parent
PIN = "46d43836f6677f8a187aef01ad4cbea34eaf0e7c1b31e14da0047281a5dd4a70"


def locked():
    data = (HERE.parent / "controllers/p0070.json").read_bytes()
    require(hashlib.sha256(data).hexdigest() == PIN, "review the SSH controller pin")
    return json.loads(data)


def inputs(packages, deps):
    """Check all the files before starting the builder. Keep the lock on the host."""
    data = {}
    manifest = []
    for name, digest in deps.items():
        if name == "python@linux/amd64":
            continue
        path = packages / name
        require(path.name == name and path.is_file() and not path.is_symlink(),
                f"expected a regular file for {name}")
        content = path.read_bytes()
        require(hashlib.sha256(content).hexdigest() == digest, f"wrong content for {name}")
        if name != "Pipfile.lock":
            data[name] = content
            manifest.append(f"{digest}  {name}\n")
    data["SHA256SUMS"] = "".join(manifest).encode()
    return data


def prepare(context, packages):
    """Return a Python interpreter, the locked CLI and its collections."""
    require(context.strip(), "name an explicit Docker context")
    deps = locked()["dependencies"]
    image = "docker.io/library/python@sha256:" + deps["python@linux/amd64"]
    source = io.BytesIO()
    with tarfile.open(fileobj=source, mode="w") as archive:
        for name, data in inputs(packages, deps).items():
            info = tarfile.TarInfo(name)
            info.size = len(data)
            archive.addfile(info, io.BytesIO(data))
    command = [
        "docker", "--context", context, "run", "--rm", "-i", "--network", "none",
        "--pull", "never", "--platform", "linux/amd64", "--user", "65534:65534",
        "--read-only", "--tmpfs", "/tmp:exec,nosuid,nodev,size=1400m,mode=1777",
        "--cap-drop=ALL", "--security-opt", "no-new-privileges", "--pids-limit", "150",
        "--memory", "1900m", "--cpus", "2", "-e", "HOME=/tmp/lab", "-e", "USER=nobody",
        "-e", "PYTHONDONTWRITEBYTECODE=1", "-w", "/tmp", image,
        "sh", "-ec", (HERE / "prepare.sh").read_text(),
    ]
    return subprocess.check_output(command, input=source.getvalue())
