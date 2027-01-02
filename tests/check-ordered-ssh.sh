#!/bin/sh
# Run under a fresh ssh-agent after run-over-hosts.sh has accepted the
# three test servers. Use that known_hosts file for all connections.
set -eu
cli=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
work=$(cd "$2" && pwd)
zulu=$3
alpha=$4
beta=$5
export HOME="$work/home" RUNCIL_CACHE="$work/cache" RUNCIL_HISTORY=off
ssh-add -q "$work/keys/id_ed25519"
test -s "$HOME/.ssh/known_hosts"

# Check the actual remote file independently of the progress report.
inspect() {
    ssh -F /dev/null -nT -o BatchMode=yes -o IdentityFile=none -o GlobalKnownHostsFile=/dev/null \
        -o StrictHostKeyChecking=yes -o UserKnownHostsFile="$HOME/.ssh/known_hosts" \
        -o ConnectTimeout=10 -p "$1" rcl@127.0.0.1 "$2" >/dev/null
}

run_case() {
    want=$1
    shift
    status=0
    case "$kind" in
        direct) "$cli" run --inventory hosts.ini site.yml "$@" >log 2>&1 || status=$? ;;
        exported) "$cli" run --inventory out/hosts.yaml out/site.rcl "$@" >log 2>&1 || status=$? ;;
        built) ./rollout --inventory out/hosts.yaml "$@" >log 2>&1 || status=$? ;;
    esac
    if test "$status" != "$want"; then cat log >&2; exit 1; fi
    if test "$want" = 1; then
        grep -Fq planned-stop log || { cat log >&2; exit 1; }
    fi
}

for kind in direct exported built; do
    mkdir "$work/ordered-$RUNCIL_LINK-$kind"
    cd "$work/ordered-$RUNCIL_LINK-$kind"
    path=/tmp/runcil-rollout-$RUNCIL_LINK-$kind
    cat >hosts.ini <<EOF
[web]
zulu ansible_port=$zulu flavor=silver
alpha ansible_port=$alpha flavor=gold
beta ansible_port=$beta flavor=bronze
[all:vars]
ansible_user=rcl
ansible_host=127.0.0.1
EOF
    cat >site.yml <<EOF
- hosts: web
  gather_facts: false
  serial: 1
  tasks:
    - fail: {msg: planned-stop}
      when: inventory_hostname == 'alpha'
    - copy:
        dest: $path
        content: '{{ inventory_hostname }} {{ flavor }}'
        mode: '0600'
      run_once: true
EOF
    if test "$kind" != direct; then "$cli" convert site.yml hosts.ini -o out; fi
    if test "$kind" = built; then "$cli" build out/site.rcl -o rollout; fi
    run_case 1 --dry-run
    for port in "$zulu" "$alpha" "$beta"; do inspect "$port" "test ! -e $path"; done
    run_case 1
    inspect "$zulu" "grep -qx 'zulu silver' $path"
    for port in "$alpha" "$beta"; do inspect "$port" "test ! -e $path"; done
    run_case 0 --limit beta,zulu
    inspect "$zulu" "grep -qx 'zulu silver' $path"
    inspect "$beta" "grep -qx 'beta bronze' $path"
    inspect "$alpha" "test ! -e $path"
    run_case 0 --limit beta,zulu
    grep -Eq '(^| )0 changed,' log || { cat log >&2; exit 1; }
    echo "$kind ($RUNCIL_LINK) preserves the first host, stops before beta and repeats without changes"
done
