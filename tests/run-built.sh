#!/bin/sh
# Runs a program that `runcil build` wrote with `runcil run` (spec/tool.md,
# section "A program that was built before"): without a toolchain, and with the
# secrets of the manifest beside the program.
#
# usage: run-built.sh runcil
#
# runcil is the full path of the command, with RUNCIL_TOOLCHAIN set.
set -eu
runcil=${1:?pass the full path of runcil}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export RUNCIL_HISTORY=off
case=build

fail() {
    echo "run-built.sh: $case: $1" >&2
    cat "$work/out" "$work/err" >&2
    exit 1
}

# Runs the command in the directory of the program, and compares its status.
expect() {
    want=$1
    shift
    got=0
    (cd "$work/app" && "$@") >"$work/out" 2>"$work/err" </dev/null || got=$?
    [ "$got" = "$want" ] || fail "the status is $got and not $want"
}

says() {
    grep -F -- "$2" "$work/$1" >/dev/null || fail "$1 does not have: $2"
}

mkdir -p "$work/app/bin" "$work/other"
cat >"$work/deploy.rcl" <<'END'
param force: bool = false
primary param release: string
secret token: string
secret key: string
secret password: string

exec ["sh", "-c", 'test "$TOKEN$KEY$PASSWORD" = "from a filexfrom a command"']:
    env:
        TOKEN: token
        KEY: key
        PASSWORD: password

output: release
END
expect 0 "$runcil" build -o "$work/app/bin/deploy" "$work/deploy.rcl"
unset RUNCIL_TOOLCHAIN
export XDG_STATE_HOME="$work/state"
# The cache is empty too, so a build would need the network.
export RUNCIL_CACHE="$work/cache"

cat >"$work/app/runcil.yaml" <<END
language: 1
secrets:
  token: {file: token}
  password: {command: ["sh", "-c", "echo ran >> '$work/ran'; printf 'from a command'"]}
  key: {env: DEPLOY_KEY}
  unknown: {command: ["false"]}
END
printf 'from a file' >"$work/app/token"
export DEPLOY_KEY=x

case="the secrets of the manifest"
expect 0 "$runcil" run bin/deploy v2
says out v2
expect 0 "$runcil" run --history off bin/deploy --force v3
says out v3
[ "$(cat "$work/ran")" = "ran
ran" ] || fail "the command did not run once for each run"

case="a program in the current directory"
cp "$work/app/bin/deploy" "$work/app/deploy"
expect 0 "$runcil" run deploy v4
says out v4

case="a run that outlives its terminal"
# The unit of systemd that runs this script is not the subject.
mkdir "$work/bin"
printf '#!/bin/sh\necho KillMode=process\n' >"$work/bin/systemctl"
printf '#!/bin/sh\necho Linger=yes\n' >"$work/bin/loginctl"
chmod +x "$work/bin/systemctl" "$work/bin/loginctl"
expect 0 env PATH="$work/bin:$PATH" "$runcil" run --remote=local bin/deploy v4
says out v4
expect 0 "$runcil" attach local
says out v4

case="another root"
mv "$work/app/runcil.yaml" "$work/app/token" "$work/other/"
expect 0 "$runcil" run --project-root "$work/other" bin/deploy v5
says out v5

case="no manifest"
expect 2 "$runcil" run --secret-env password=DEPLOY_KEY --secret-env key=DEPLOY_KEY bin/deploy v6
says err token

case="a wrong command line starts no command"
rm "$work/ran"
expect 2 "$runcil" run --project-root "$work/other" bin/deploy --unknown v7
says err --unknown
[ ! -e "$work/ran" ] || fail "the command ran"

case="the program shows facts of itself"
expect 0 "$runcil" run --project-root "$work/other" bin/deploy --describe
says out '"secrets"'
expect 0 "$runcil" run --project-root "$work/other" bin/deploy --help
says out --release
[ ! -e "$work/ran" ] || fail "the command ran"

case="an option that needs a scenario"
for option in --no-cache --offline --link=merged --remote=host --max-file-size=1MiB --become; do
    expect 2 "$runcil" run "$option" bin/deploy v8
    says err "${option%%=*} needs a scenario"
done

case="a program that is not from runcil"
expect 2 "$runcil" run "$runcil" v9
says err "does not describe itself with --describe"
echo "run-built.sh: all cases passed"
