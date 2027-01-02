"""Build the two Runcil paths and replay them on independent offline targets."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess
import tarfile

import check
from check import require

MODES = ("merged", "objects")


def git_blob(data):
    return hashlib.sha1(f"blob {len(data)}\0".encode() + data).hexdigest()


def dependencies(fixture, packages, extension, *, wheels=True):
    files = {"target.sh": (fixture / "target.sh").read_bytes()}
    for line in (fixture / "files.sha256").read_text().splitlines():
        digest, name = line.split("  ")
        require(Path(name).name == name and name.endswith((extension, ".whl")), "bad dependency name")
        if not wheels and name.endswith(".whl"):
            continue
        data = (packages / name).read_bytes()
        require(hashlib.sha256(data).hexdigest() == digest, f"wrong content for {name}")
        files[f"deps/{name}"] = data
    return files


def capture(context, image, shell, files, side, log):
    """Stream only the reviewed inputs. Do not mount any host directory."""
    require(context.strip(), "name an explicit Docker context")
    command = ["docker", "--context", context, "run", "--rm", "-i", "--network", "none",
               "--pull", "never", "--platform", "linux/amd64", "--hostname", "localhost",
               "--pids-limit", "256", "--cpus", "2", "--memory", "1600m",
               "-w", "/case", image, shell, "-ec",
               'tar xf - && exec "$1" target.sh "$2"', "run", shell, side]
    with log.open("xb") as stream, subprocess.Popen(
        command, stdin=subprocess.PIPE, stdout=stream, stderr=subprocess.STDOUT
    ) as child:
        with child.stdin, tarfile.open(fileobj=child.stdin, mode="w|") as archive:
            for name, data in files.items():
                entry = tarfile.TarInfo(name)
                entry.mode = 0o755 if name == side else 0o644
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
        require(child.wait() == 0, f"{side} failed, see {log}")


def record(args, case, image, files, sources, review_notes, observation, *,
           options=(), shell="bash", review=None, reference_files=None):
    """Never execute a playbook or a resulting program on the controller."""
    root = args.out.absolute()
    cli = args.cli.resolve(strict=True)
    root.mkdir(mode=0o700)
    stamp = check.inputs()
    cli_hash = hashlib.sha256(cli.read_bytes()).hexdigest()
    binaries = {}
    book = Path(check.manifest()[case]["playbook"])
    for name, data in sources.items():
        path = root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(data)
    env = dict(os.environ, RUNCIL_OFFLINE="1", RUNCIL_HISTORY="off")

    def run(*command, **kwargs):
        subprocess.run([cli, *command], cwd=root, env=env, check=True, **kwargs)

    with (root / "conversion.log").open("xb") as report:
        run("convert", "--project-root", ".", *options, book, "-o", "exported", stderr=report)
    review_notes((root / "conversion.log").read_text())
    logs = {"ansible": root / "ansible.log"}
    capture(args.context, image, shell, {**files, **(reference_files or {})}, "ansible", logs["ansible"])
    results = []
    for mode in MODES:
        folder = root / mode
        folder.mkdir()
        env["RUNCIL_LINK"] = mode
        for side, source in [("direct", book), ("converted", f"exported/{book.stem}.rcl")]:
            binary = folder / side
            flags = options if side == "direct" else ()
            run("build", "--project-root", ".", "--target", "linux/amd64", *flags, source, "-o", binary)
            logs[side] = folder / f"{side}.log"
            data = binary.read_bytes()
            binaries[f"{mode}/{side}"] = hashlib.sha256(data).hexdigest()
            capture(args.context, image, shell, {**files, side: data}, side, logs[side])
        results.append(observation({k: p.read_text() for k, p in logs.items()}))
    require(results[0] == results[1], "the two link modes disagree")
    require(stamp == check.inputs(), "the index changed during capture")
    require(cli_hash == hashlib.sha256(cli.read_bytes()).hexdigest(), "the CLI changed during capture")
    details = dict(inputs=stamp, image=image, cli=cli_hash, programs=binaries)
    if review is not None:
        details["review"] = review
    (root / "run.json").write_text(json.dumps(details, indent=2) + "\n")
    (root / f"{case}.json").write_text(json.dumps(results[0], indent=2) + "\n")
    print(f"{case} matched Ansible in preview, apply and repeat in both link modes.")


def arguments(description, source, *, current=False):
    parser = argparse.ArgumentParser(description=description)
    if current:
        parser.add_argument("--current", action="store_true",
                            help="observe the current controller separately, without migration credit")
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--context", required=True, help="Docker context for disposable targets")
    parser.add_argument(source, type=Path, required=True)
    parser.add_argument("--packages", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="a new directory for the logs")
    args = parser.parse_args()
    require(args.context.strip(), "name an explicit Docker context")
    return args
