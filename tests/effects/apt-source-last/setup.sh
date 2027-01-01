#!/bin/sh
# A stale list remains from the local repository in the test image.
set -eu
test -n "$(find /var/lib/apt/lists -maxdepth 1 -name '*_Packages*' -print -quit)"
echo 'deb [signed-by=/usr/share/keyrings/old.gpg] file:///obsolete stable main' >/etc/apt/sources.list
printf '%s\n' 'APT::Update::Pre-Invoke { "echo update >>/srv/apt-requests"; };' >/etc/apt/apt.conf.d/99-log-refresh
sha256sum /etc/apt/sources.list /var/lib/apt/lists/*_Packages* >/effects/before
