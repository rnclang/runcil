#!/bin/sh
# Record the account chosen by each compiled entry. No call may reach a
# real sudo or execute its command.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir -p bin roles/service/defaults roles/service/tasks
cat >bin/sudo <<'SH'
#!/bin/sh
[ "$1" = -k ] && [ "$2" = -n ] && [ "$3" = -u ] && [ "$5" = -- ] || exit 99
printf '%s\n' "$4" >>"$RECORD"
exit 1
SH
chmod 700 bin/sudo
export RECORD="$work/account"
cat >site.yml <<'YAML'
- hosts: all
  gather_facts: false
  connection: local
  roles: [service]
YAML
echo 'account: runner' >roles/service/defaults/main.yml
cat >roles/service/tasks/main.yml <<'YAML'
- command: runcil-account-test
  become: true
  become_user: "{{ account }}"
YAML
"$runcil" convert site.yml -o generated

probe() {
    expected=$1
    shift
    : >"$RECORD"
    if PATH="$work/bin" ./program "$@" >out 2>err; then
        echo 'the stand-in should refuse the session' >&2
        exit 1
    fi
    if [ "$(cat "$RECORD")" != "$expected" ]; then
        cat "$RECORD" out err >&2
        echo "expected the account $expected" >&2
        exit 1
    fi
}

for entry in site.yml generated/site.rcl; do
    "$runcil" build -o program "$entry"
    probe runner
    probe builder --account builder
    echo "$entry selected both the default and the supplied user"
done
