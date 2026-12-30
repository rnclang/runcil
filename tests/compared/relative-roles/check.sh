#!/bin/sh
# A literal role path can lead to two different directories. Compare
# selection and convergence against Ansible inside an isolated project.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\nroles_path=./vendor\n' >"$ANSIBLE_CONFIG"
mkdir -p "$work/project/plays"
cd "$work/project"
cat >plays/site.yml <<'YAML'
- hosts: localhost
  gather_facts: false
  roles:
    - ../roles/web
    - ../roles/web
YAML

role() {
    mkdir -p "$1/web/tasks" "$1/web/meta" "$1/base/tasks"
    printf 'dependencies: [base]\n' >"$1/web/meta/main.yml"
    for name in web base; do
        cat >"$1/$name/tasks/main.yml" <<YAML
- copy:
    dest: "{{ out }}/$name"
    content: "$2-$name"
    mode: '0600'
YAML
    done
}

trial() {
    out="$work/$1-$2"
    mkdir "$out"
    case $2 in
        ansible) set -- ansible-playbook -c local -i localhost, plays/site.yml -e "out=$out"; preview=--check; unchanged='changed=0' ;;
        direct) set -- "$runcil" run --project-root . plays/site.yml --out "$out"; preview=--dry-run; unchanged=', 0 changed,' ;;
        generated) set -- "$runcil" run "$work/$1/site.rcl" --out "$out"; preview=--dry-run; unchanged=', 0 changed,' ;;
    esac
    "$@" "$preview" >"$work/preview" 2>&1 || { cat "$work/preview"; exit 1; }
    test -z "$(find "$out" -mindepth 1 -print -quit)"
    "$@"
    "$@" >"$work/repeat" 2>&1 || { cat "$work/repeat"; exit 1; }
    grep -q "$unchanged" "$work/repeat"
}

for location in project near; do
    case $location in
        project) role roles project ;;
        near) role plays/roles near ;;
    esac
    "$runcil" convert --project-root . plays/site.yml -o "$work/$location"
    trial "$location" ansible
    for name in web base; do
        test "$(cat "$work/$location-ansible/$name")" = "$location-$name"
    done
    for engine in direct generated; do
        trial "$location" "$engine"
        diff -r "$work/$location-ansible" "$work/$location-$engine"
    done
    echo "$location role and dependency match through preview, application and repeat"
done
