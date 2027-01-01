"""Reproduce the reviewed p0445 deployment on disposable Debian targets."""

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
from upgrade.review import observation

FIXTURE = Path(__file__).resolve().parent / "upgrade"
IMAGE = "docker.io/library/python@sha256:e7eb637a371cde6969075753238611dfda78dc9eeea4b5790708ebf4f1addee7"
MODES = ("merged", "objects")


def inputs(playbook, packages):
    """Check all public inputs before sending anything to a container."""
    project = check.manifest()["p0445"]
    source = playbook.read_bytes()
    blob = hashlib.sha1(f"blob {len(source)}\0".encode() + source).hexdigest()
    require(blob == project["blob"], "expected the pinned p0445 playbook")
    files = {"upgrade.yml": source, "target.sh": (FIXTURE / "target.sh").read_bytes()}
    for line in (FIXTURE / "files.sha256").read_text().splitlines():
        digest, name = line.split("  ")
        require(Path(name).name == name and name.endswith((".deb", ".whl")), "bad dependency name")
        data = (packages / name).read_bytes()
        require(hashlib.sha256(data).hexdigest() == digest, f"wrong content for {name}")
        files[f"deps/{name}"] = data
    return files


def review_notes(text):
    expected = [
        "playbooks/upgrade.yml:12: note: apt.refresh records each update attempt in "
        "/var/lib/apt/runcil-refresh on the managed machine. Preview only reads this file. "
        "A failed mirror stops the update.",
        "playbooks/upgrade.yml:17: note: Ansible completes the distribution upgrade before "
        "autoclean, so the task does not clean the cache",
    ]
    require(text.splitlines() == expected, "review the new conversion report before measuring")


def capture(context, files, side, log):
    """Stream only the reviewed inputs. Do not mount any host directory."""
    command = ["docker", "--context", context, "run", "--rm", "-i", "--network", "none",
               "--pull", "never", "--platform", "linux/amd64", "--hostname", "localhost",
               "--pids-limit", "256", "--cpus", "2", "--memory", "1600m",
               "-w", "/case", IMAGE, "bash", "-ec",
               'tar xf - && exec bash target.sh "$1"', "run", side]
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


def record(cli, context, files, root):
    root.mkdir(mode=0o700)
    stamp = check.inputs()
    cli_hash = hashlib.sha256(cli.read_bytes()).hexdigest()
    binaries = {}
    book = Path("playbooks/upgrade.yml")
    (root / book.parent).mkdir()
    (root / book).write_bytes(files["upgrade.yml"])
    env = dict(os.environ, RUNCIL_OFFLINE="1", RUNCIL_HISTORY="off")

    def run(*args, **kwargs):
        subprocess.run([cli, *args], cwd=root, env=env, check=True, **kwargs)

    # Compilation and conversion can run on the controller. Only the target
    # containers run the playbook or a resulting program.
    with (root / "conversion.log").open("xb") as report:
        run("convert", "--project-root", ".", book, "-o", "exported", stderr=report)
    review_notes((root / "conversion.log").read_text())
    logs = {"ansible": root / "ansible.log"}
    capture(context, files, "ansible", logs["ansible"])
    results = []
    for mode in MODES:
        folder = root / mode
        folder.mkdir()
        env["RUNCIL_LINK"] = mode
        for side, source in [("direct", book), ("converted", "exported/upgrade.rcl")]:
            binary = folder / side
            run("build", "--project-root", ".", "--target", "linux/amd64", source, "-o", binary)
            logs[side] = folder / f"{side}.log"
            data = binary.read_bytes()
            binaries[f"{mode}/{side}"] = hashlib.sha256(data).hexdigest()
            capture(context, {**files, side: data}, side, logs[side])
        results.append(observation({k: p.read_text() for k, p in logs.items()}))
    require(results[0] == results[1], "the two link modes disagree")
    require(stamp == check.inputs(), "the index changed during capture")
    require(cli_hash == hashlib.sha256(cli.read_bytes()).hexdigest(), "the CLI changed during capture")
    details = dict(inputs=stamp, image=IMAGE, cli=cli_hash, programs=binaries)
    (root / "run.json").write_text(json.dumps(details, indent=2) + "\n")
    (root / "p0445.json").write_text(json.dumps(results[0], indent=2) + "\n")
    print("p0445 matched Ansible in preview, apply and repeat in both link modes.")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--context", required=True, help="Docker context for disposable targets")
    parser.add_argument("--playbook", type=Path, required=True)
    parser.add_argument("--packages", type=Path, required=True)
    parser.add_argument("--out", type=Path, required=True, help="a new directory for the logs")
    args = parser.parse_args()
    require(args.context.strip(), "name an explicit Docker context")
    data = inputs(args.playbook, args.packages)
    record(args.cli.resolve(strict=True), args.context, data, args.out.absolute())


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Could not capture p0445. {error}") from error
