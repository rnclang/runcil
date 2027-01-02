"""Reproduce the reviewed p0070 SSH deployment on disposable Alpine targets."""

import hashlib
from functools import partial
from pathlib import Path
import subprocess

from capture import arguments, dependencies, git_blob, record
import check
from check import require
from ssh import controller
from ssh.review import observation

FIXTURE = Path(__file__).resolve().parent / "ssh"
IMAGE = "docker.io/library/alpine@sha256:deacde40308b959536d03736c06b3d40e090189155a25fe244ec5c606cf9dc2e"
LOGIC = {
    "playbooks/discourse.yml": "7b24fb78459db126aec15e4173bce22e57235b9a",
    "roles/sshd/handlers/main.yml": "6207454334ca3c342df1c4d52b8fee8b8be0bed5",
    "roles/sshd/tasks/main.yml": "d38d1cd223a2d7a53beaf1fd4ed92d867b3a059a",
    "roles/sshd/templates/authorized_keys": "23f706f399f406eab73933f65326db8ec5fef9b1",
    "roles/sshd/templates/sshd_config": "7f6bf5ad64d0122f52453b669013e172326ca4ed",
}
DATA = "roles/sshd/vars/main.yml"
ORIGINAL = "0cfb30028468f508ec7706370ad5f4fbfb19d191"
SYNTHETIC = "780f0675d10b8d4930377af6701a772748406ed248a3ed725b7d38ace70912d9"


def sources(root):
    """Accept an exact five-file extract. Never read the original account data."""
    project = check.manifest()["p0070"]
    require(project["revision"] == "07a04d08ed6fb5ea6b51796f809581b58a82e48a"
            and LOGIC.get(project["playbook"]) == project["blob"], "review changed p0070 revision")
    require(root.is_dir() and not root.is_symlink(), "expected an isolated p0070 extract")
    found = set()
    for path in root.rglob("*"):
        require(not path.is_symlink(), "symlink in p0070 extract")
        if not path.is_dir():
            require(path.is_file() and not path.stat().st_mode & 0o111, "unexpected file type or mode")
            found.add(path.relative_to(root).as_posix())
    require(found == set(LOGIC), "provide exactly the five p0070 files without account data")
    files = {}
    for name, blob in LOGIC.items():
        data = (root / name).read_bytes()
        require(git_blob(data) == blob, f"wrong p0070 blob for {name}")
        files[name] = data
    data = (FIXTURE / "synthetic.yml").read_bytes()
    require(hashlib.sha256(data).hexdigest() == SYNTHETIC, "review the replacement identities")
    files[DATA] = data
    return files


def review_notes(text):
    expected = [
        "2: note: on Alpine, BusyBox may change an existing home: the step stops for a preexisting "
        "path without an account or a missing home of an existing account",
        "7: note: mode, owner and group of a directory do not reach the directories that the step "
        "creates above it, which get the mode 0o755, and in Ansible they do: this holds for every directory",
        "16: note: if dest is a symbolic link, the step writes the file behind it, and Ansible "
        "replaces the link: so does every get_url, and every copy and template without follow: yes",
    ]
    require(text.splitlines() == ["roles/sshd/tasks/main.yml:" + e for e in expected],
            "review the new conversion report before measuring")


def main():
    args = arguments(__doc__, "--project", current=True)
    files = sources(args.project)
    target = {**files, **dependencies(FIXTURE, args.packages, ".apk", wheels=args.current)}
    extra = {}
    if not args.current:
        extra["controller.tar.gz"] = controller.prepare(args.context, args.packages)
    review = dict(logic=LOGIC, replacement=dict(path=DATA, original_blob=ORIGINAL,
                  synthetic_sha256=SYNTHETIC, users=["fixturea", "fixtureb"]))
    review["controller"] = None if args.current else controller.PIN
    record(args, "p0070", IMAGE, target, files, review_notes, partial(observation, current=args.current),
           options=("--role-dir", "roles"), shell="sh", review=review, reference_files=extra)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        raise SystemExit(f"Could not capture p0070. {error}") from error
