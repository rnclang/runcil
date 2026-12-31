#!/bin/sh
# A required refresh can only succeed after the broken source disappears.
set -eu
cp /etc/apt/sources.list /effects/wanted
echo 'deb [signed-by=/usr/share/keyrings/old.gpg] file:///obsolete stable main' >>/etc/apt/sources.list
printf '%s\n' 'APT::Update::Pre-Invoke { "echo update >>/srv/apt-requests"; };' >/etc/apt/apt.conf.d/99-log-refresh
sha256sum /etc/apt/sources.list >/effects/before
