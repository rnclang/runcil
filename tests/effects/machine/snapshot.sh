#!/bin/sh
# Writes every path of this machine with its metadata, and the hash of every
# regular file, to /effects/state/N.files and N.hashes. xtask/src/effects.rs
# describes the format.
#
# These paths are left out: the virtual file systems, the three files that
# Docker mounts into each container, and /effects, which holds the tools of the
# test, the temporary files of Ansible and the program.
#
# usage: snapshot.sh N
set -eu
out=/effects/state/$1

every() {
    find / -xdev \( -path /proc -o -path /sys -o -path /dev -o -path /effects \
        -o -path /etc/hosts -o -path /etc/hostname -o -path /etc/resolv.conf \) -prune \
        -o "$@"
}

every -printf '%y\t%m\t%U\t%G\t%i\t%T@\0%l\0%p\0' >"$out.files"
printf 'end\0' >>"$out.files"
every -type f -print0 >"$out.list"
xargs -0 -r sha256sum -z <"$out.list" >"$out.hashes"
rm "$out.list"
