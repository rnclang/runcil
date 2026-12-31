#!/bin/sh
# A failed update must restore the file that contains the previous entries.
set -eu
mv /etc/apt/sources.list /etc/apt/sources.list.d/keep.list
echo '# Existing entry' >>/etc/apt/sources.list.d/keep.list
cp /etc/apt/sources.list.d/keep.list /effects/wanted
printf '%s\n' 'APT::Update::Pre-Invoke { "echo update >>/srv/apt-requests"; };' >/etc/apt/apt.conf.d/99-log-refresh
