#!/bin/sh
# Runs only in the pinned linux/amd64 Python image with no network or mounts.
# stdout is the compressed archive for a disposable Alpine test machine.
set -eu
test "$PWD" = /tmp
test "$(id -u)" = 65534
test "$(ls /sys/class/net)" = lo
umask 022
mkdir input lab py38 py38/lib py38/site py38/gnu
tar xf - -C input
cd input
sha256sum -c SHA256SUMS >&2
python -m pip --disable-pip-version-check install --no-index --no-deps --no-compile \
    --no-cache-dir --target /tmp/py38/site ./*.whl >&2
# The source distributions contain the CLI and the bundled collections.
# Do not install extra build dependencies or let pip resolve other versions.
mkdir core community
tar -xzf ansible-core-2.11.12.tar.gz -C core --strip-components=1 --no-same-owner
tar -xzf ansible-4.2.0.tar.gz -C community --strip-components=1 --no-same-owner
cp -a core/lib/ansible community/ansible_collections ../py38/site/
cd ..
cp -a /usr/local/lib/python3.8 py38/lib/
cp -a /usr/local/bin/python3.8 py38/bin38
# Run this Python with its own dynamic loader. Leave the target libc,
# interpreter and package database alone.
cp -L /lib64/ld-linux-x86-64.so.2 py38/gnu/
cp -a /usr/lib/locale/C.utf8 py38/
find py38/lib py38/site -type f -name '*.so*' -print | grep -v 'ansible_collections/' >extensions
{ echo /usr/local/bin/python3.8; cat extensions; } |
    xargs -n1 ldd | awk '$2 == "=>" && $3 ~ /^\// {print $3}' | sort -u >libraries
while read -r file; do cp -L "$file" py38/gnu/; done <libraries
chmod -R u+rwX,go+rX py38
tar c --sort=name --mtime=@1609459200 --owner=0 --group=0 -zf - py38
