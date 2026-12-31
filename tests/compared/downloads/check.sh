#!/bin/sh
# What a download does with a file that someone edited on the machine.
set -eu
runcil=$1
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
server=
trap '[ -z "$server" ] || kill "$server"; rm -rf "$work"' EXIT
cd "$work"
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
: >requests
python3 -B "$here/server.py" "$work" "$work/requests" &
server=$!
tries=0
while [ ! -e port ]; do
    tries=$((tries + 1))
    [ "$tries" -lt 100 ] || { echo "the server did not start" >&2; exit 1; }
    sleep 0.1
done
url="http://127.0.0.1:$(cat port)/tool"
printf 'the file of the server\n' >expected
sum=$(python3 -c 'import hashlib; print(hashlib.sha256(open("expected", "rb").read()).hexdigest())')

for kind in forced checked plain; do
    case $kind in
        forced) option='force: true' ;;
        checked) option="checksum: 'sha256:$sum'" ;;
        plain) option= ;;
    esac
    cat >"$kind.yml" <<YAML
- hosts: localhost
  gather_facts: false
  connection: local
  tasks:
    - get_url:
        url: "$url"
        dest: "{{ out }}/tool"
        mode: "0640"
        $option
YAML
    "$runcil" check "$kind.yml"
    "$runcil" convert "$kind.yml" -o "export-$kind"
    "$runcil" check "export-$kind/$kind.rcl"
done

# One phase of one side: its number of changes and its requests.
run() {
    : >requests
    flag=
    if [ "$side" = ansible ]; then
        [ "$1" != preview ] || flag=--check
        ansible-playbook -c local -i localhost, "$kind.yml" -e "out=$out" $flag >log 2>&1 ||
            { cat log; exit 1; }
        changes=$(sed -n 's/.*changed=\([0-9]*\) .*/\1/p' log)
    else
        entry=$kind.yml
        [ "$side" = direct ] || entry=export-$kind/$kind.rcl
        [ "$1" != preview ] || flag=--dry-run
        "$runcil" run "$entry" --out "$out" $flag >log 2>&1 || { cat log; exit 1; }
        changes=$(sed -n 's/^Success: .* \([0-9]*\) changed,.*/\1/p' log)
    fi
    echo "$1 $changes $(tr '\n' ',' <requests)"
}

for kind in forced checked plain; do
    for side in ansible direct converted; do
        out=$work/$kind-$side
        mkdir "$out"
        run preview >"$out.preview"
        test ! -e "$out/tool"
        {
            run apply
            cmp expected "$out/tool"
            run repeat
            # The edit is newer than the file of the server.
            printf 'an edit on the machine\n' >"$out/tool"
            run edited
            cat "$out/tool"
        } >"$out.result"
        # A dry run of Runcil sends no request (spec/network.md, section 9.3).
        if [ "$side" != ansible ]; then
            grep -qx 'preview 0 ' "$out.preview" || { cat "$out.preview" log; exit 1; }
        fi
    done
    cmp "$kind-direct.result" "$kind-converted.result"
    cat "$kind-ansible.result"
done

# force: true gives the same requests, changes and files.
diff "$work/forced-ansible.result" "$work/forced-direct.result"
grep -qx 'edited 1 GET 200 no-cache,' forced-direct.result

# A checksum repairs the edit on both sides, without a request on a repeat.
for side in ansible direct; do
    grep -qx 'repeat 0 ' "checked-$side.result"
    test "$(tail -1 "checked-$side.result")" = "the file of the server"
done

# The default differs, and the report says so.
test "$(tail -1 plain-ansible.result)" = "an edit on the machine"
test "$(tail -1 plain-direct.result)" = "the file of the server"
grep -qx 'edited 0 GET 304,' plain-ansible.result
grep -qx 'edited 1 GET 200,' plain-direct.result
echo "downloads keep or replace an edited file as documented"
