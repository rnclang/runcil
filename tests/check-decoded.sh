#!/bin/sh
# A decoded field can be missing, null, Boolean, or another type of data.
# Ansible requires a Boolean result, even if an intermediate test does not.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export RUNCIL_HISTORY=off

check() {
    kind=$1
    condition=$2
    shift 2
    cat >guard.yml <<YAML
- hosts: localhost
  gather_facts: false
  connection: local
  tasks:
    - name: Record a true condition
      copy: {dest: "{{ out }}/marker", content: selected}
      vars:
        doc: "{{ payload | from_json }}"
      when: $condition
YAML
    "$runcil" convert guard.yml -o "$kind"
    for entry in guard.yml "$kind/guard.rcl"; do
        "$runcil" build -o program "$entry"
        n=0
        for data in '{}' '{"flag":true}' '{"flag":false}' '{"flag":null}' \
            '{"flag":""}' '{"flag":"no"}' '{"flag":"true"}' '{"flag":0}' \
            '{"flag":1}' '{"flag":1.25}' '{"flag":[]}' '{"flag":{}}' \
            '{"flag":["v"]}' '{"flag":{"k":1}}'; do
            n=$((n + 1))
            expected=$(printf '%s\n' "$*" | cut -d ' ' -f "$n")
            rm -f marker
            actual=skip
            if ./program --out="$work" --payload="$data" >log 2>&1; then
                if test -f marker; then
                    test "$(cat marker)" = selected
                    actual=yes
                fi
            else
                test ! -f marker
                grep -q RCL4006 log || { cat log >&2; exit 1; }
                actual=fail
            fi
            if test "$expected" != "$actual"; then
                echo "$condition ($entry, $data) gave $actual, expected $expected" >&2
                cat log >&2
                exit 1
            fi
        done
    done
}

# One observation per input, in the same order as the loop.
check direct 'doc.flag'                 fail yes skip fail fail fail fail fail fail fail fail fail fail fail
check fallback 'doc.flag | default(true)' yes yes skip fail fail fail fail fail fail fail fail fail fail fail
check negate 'not doc.flag'             fail skip yes yes yes skip skip yes skip skip yes yes skip skip
check either 'doc.flag or true'         fail yes yes yes yes fail fail yes fail fail yes yes fail fail
check both 'doc.flag and false'         fail skip skip fail fail skip skip fail skip skip fail fail skip skip
echo 'Decoded guards agree for all 70 cases in each mode.'
