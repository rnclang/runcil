"""Reproduce the reviewed p0445 deployment on disposable Debian targets."""

from pathlib import Path
import subprocess

from capture import arguments, dependencies, git_blob, record
import check
from check import require
from upgrade.review import observation

FIXTURE = Path(__file__).resolve().parent / "upgrade"
IMAGE = "docker.io/library/python@sha256:e7eb637a371cde6969075753238611dfda78dc9eeea4b5790708ebf4f1addee7"


def inputs(playbook, packages):
    source = playbook.read_bytes()
    require(git_blob(source) == check.manifest()["p0445"]["blob"], "expected the pinned p0445 playbook")
    return {"upgrade.yml": source, **dependencies(FIXTURE, packages, ".deb")}


def review_notes(text):
    expected = [
        "playbooks/upgrade.yml:12: note: apt.refresh records each update attempt in "
        "/var/lib/apt/runcil-refresh on the managed machine. Preview only reads this file. "
        "A failed mirror stops the update.",
        "playbooks/upgrade.yml:17: note: Ansible completes the distribution upgrade before "
        "autoclean, so the task does not clean the cache",
    ]
    require(text.splitlines() == expected, "review the new conversion report before measuring")


def main():
    args = arguments(__doc__, "--playbook")
    files = inputs(args.playbook, args.packages)
    sources = {"playbooks/upgrade.yml": files["upgrade.yml"]}
    record(args, "p0445", IMAGE, files, sources, review_notes, observation)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Could not capture p0445. {error}") from error
