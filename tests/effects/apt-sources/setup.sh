#!/bin/sh
# Use no index or key. Each source refers to one absent test keyring.
set -eu
umask 022
mv /etc/apt/sources.list /effects/original.list
cd /etc/apt/sources.list.d
cat >packages.list <<'LIST'
# Shared file
# deb [arch=amd64 signed-by=/usr/share/keyrings/one.gpg] https://packages.example.invalid/archive stable main # retained
deb [signed-by=/usr/share/keyrings/old.gpg] https://old.example.invalid stable main
# deb [signed-by=/usr/share/keyrings/old.gpg] https://old.example.invalid stable main
deb [signed-by=/usr/share/keyrings/old.gpg] https://old.example.invalid testing main
LIST
echo 'deb [signed-by=/usr/share/keyrings/last.gpg] https://last.example.invalid stable main' >obsolete.list
printf '%s\n' 'APT::Update::Pre-Invoke { "echo update >>/srv/apt-requests"; };' >/etc/apt/apt.conf.d/99-log-refresh
sha256sum packages.list obsolete.list >/effects/before
