#!/bin/bash
# Installs examples/pull on this machine and lets it follow a repository, with
# the real systemd. Then it removes everything in the way that docs/pull.md
# says. It needs root, and a machine that nobody else needs, such as a runner
# of CI.
#
# usage: run-pull.sh runcil
#
# runcil is the command. RUNCIL_TOOLCHAIN names its packs and kits.
set -euo pipefail
runcil=$1
examples=$(cd "$(dirname "$0")/../examples/pull" && pwd)
service='site-pull.service'
link=/usr/local/bin/runcil
for path in /etc/site-pull /var/lib/site-pull /etc/systemd/system/$service "$link"; do
    [ ! -e "$path" ] || { echo "$path exists already" >&2; exit 1; }
done
work=$(mktemp -d)

# The commands of docs/pull.md, section "Remove it".
remove() {
    sed -n '/^## Remove it/,/^## /p' "$examples/../../docs/pull.md" |
        sed -n '/^```sh$/,/^```$/p' | sed '/^```/d' >"$work/remove.sh"
    bash -eu "$work/remove.sh"
}
cleanup() {
    remove >/dev/null 2>&1 || true
    rm -rf "/etc/systemd/system/$service.d" "$link" "$work"
}
trap cleanup EXIT

fail() {
    echo "FAILED: $case: $1" >&2
    journalctl -u "$service" -n 60 --no-pager >&2 || true
    exit 1
}

export GIT_CONFIG_GLOBAL="$work/gitconfig" GIT_CONFIG_NOSYSTEM=1
git config --global user.name test
git config --global user.email test@example.com
git config --global gpg.format ssh
for key in good bad; do ssh-keygen -q -t ed25519 -N '' -C '' -f "$work/$key"; done
# systemd would expand the percent sign and the dollar sign of a command line.
site="$work/the site 100%n \$HOME"
git init -q "$site"

# commit text [step]: a commit whose scenario writes text and performs step.
commit() {
    cat >"$site/site.rcl" <<END
param place: string

file "$work/out", content: "$1 \$place\n"
${2:-}
END
    cat >"$site/hosts.yaml" <<END
hosts:
  web02: {address: 127.0.0.1, vars: {place: rack-4}}
END
    git -C "$site" add -A
    git -C "$site" commit -qm "$1"
}
sign() { git -C "$site" -c user.signingkey="$work/$1" tag -s "$2" -m "$2" ${3:+"$3"}; }

# pull status text release: starts the service and waits for its end.
pull() {
    status=0
    # Otherwise systemd refuses the sixth start within ten seconds.
    systemctl reset-failed "$service" 2>/dev/null || true
    systemctl start "$service" 2>/dev/null || status=$?
    [ "$status" = "$1" ] || fail "the status is $status, not $1"
    [ "$(cat "$work/out")" = "$2" ] || fail "the file has '$(cat "$work/out")', not '$2'"
    [ "$(cat /var/lib/site-pull/current)" = "$3" ] ||
        fail "the release is $(cat /var/lib/site-pull/current), not $3"
}

ln -s "$runcil" "$link"
mkdir -p "/etc/systemd/system/$service.d"
# This gpg calls every signature good, as the real one does with a key of root.
mkdir "$work/bin"
printf '#!/bin/sh\ncat >/dev/null\necho "[GNUPG:] NEWSIG"\necho "[GNUPG:] GOODSIG 1 root"\n' >"$work/bin/gpg"
chmod +x "$work/bin/gpg"
printf '[Service]\nEnvironment="RUNCIL_TOOLCHAIN=%s" "PATH=%s"\n' "$RUNCIL_TOOLCHAIN" "$work/bin:$PATH" \
    >"/etc/systemd/system/$service.d/test.conf"
cat >"$work/pull.yaml" <<END
repository: $site
host: web02
signers: |
  releases@example.com namespaces="git" $(cat "$work/good.pub")
END

case="the first release"
commit one
sign good production/1
runcil run "$examples/install.rcl" --args-file "$work/pull.yaml"
systemctl is-active -q site-pull.timer || fail "the timer is not active"
systemctl is-enabled -q site-pull.timer || fail "the timer is not enabled"
# From here on only the test starts the service.
systemctl stop site-pull.timer
pull 0 'one rack-4' 1

case="a second installation changes nothing"
systemctl start site-pull.timer
runcil run --dry-run --exit-code "$examples/install.rcl" --args-file "$work/pull.yaml" ||
    fail "the installation finds work"
systemctl stop site-pull.timer

case="a change by hand"
echo changed >"$work/out"
pull 0 'one rack-4' 1

case="a release with a key that is not trusted"
commit two
sign bad production/2
echo changed >"$work/out"
pull 1 'one rack-4' 1

case="an old release under a new number"
git -C "$site" update-ref refs/tags/production/3 "$(git -C "$site" rev-parse production/1)"
pull 1 'one rack-4' 1

case="a signature of OpenPGP"
tag=$(printf 'object %s\ntype commit\ntag %s\ntagger test <test@example.com> 1700000000 +0000\n\n%s\n' \
    "$(git -C "$site" rev-parse HEAD)" production/4 \
    $'x\n-----BEGIN PGP SIGNATURE-----\n\nx\n-----END PGP SIGNATURE-----' |
    git -C "$site" hash-object -t tag -w --stdin)
git -C "$site" update-ref refs/tags/production/4 "$tag"
pull 1 'one rack-4' 1

case="a good release above the bad ones"
sign good production/10
pull 0 'two rack-4' 10

case="a new release on the old commit"
sign good production/11 'production/1^{commit}'
pull 0 'one rack-4' 11

case="a repository that does not answer"
mv "$site" "$site.away"
echo changed >"$work/out"
pull 1 'one rack-4' 11
mv "$site.away" "$site"

case="a run that fails, and the release after it"
commit three 'exec ["false"]'
sign good production/12
pull 1 'three rack-4' 12
commit four
sign good production/13
pull 0 'four rack-4' 13

case="the way back"
remove
left=$(find /etc /usr/local /var/lib /var/cache -name 'site-pull*' ! -name "$service.d" 2>/dev/null || true)
[ -z "$left" ] || fail "something is left: $left"
[ -e "$work/out" ] || fail "the file of the scenario is gone"

echo "run-pull.sh: the machine followed the repository"
