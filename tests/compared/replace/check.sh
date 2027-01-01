#!/bin/sh
# Exercise the read, every match, the change report and the write as one task.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export ANSIBLE_HOME=$work/ahome ANSIBLE_CONFIG=$work/ansible.cfg
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >ansible.cfg
cat >site.yml <<'YAML'
- hosts: localhost
  connection: local
  gather_facts: false
  tasks:
    - ansible.builtin.replace:
        path: "{{ out }}/link"
        regexp: '^(option=)old($|[ \t]+#)'
        replace: '\g<1>new$\2'
      register: edit
      notify: Record edit
    - replace:
        name: "{{ out }}/multi"
        regexp: '^(section:\s*\n\s*enabled:\s*)false'
        replace: '\1true'
      register: multi
    - replace: {path: "{{ out }}/drop", regexp: '^remove.*\n'}
      register: drop
    - replace: {path: "{{ out }}/same", regexp: '^(option=)old', replace: '\1old'}
      register: same
    - replace: {path: "{{ out }}/clear", regexp: 'missing', replace: 'found'}
      register: clear
    - debug:
        msg: "updated={{ edit.changed }} multi={{ multi.changed }} drop={{ drop.changed }} same={{ same.changed }} clear={{ clear.changed }}"
  handlers:
    - name: Record edit
      debug: {msg: observed-edit}
YAML
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl

run() {
    flag=
    if [ "$entry" = ansible ]; then
        if [ "$phase" = preview ]; then flag=--check; fi
        ansible-playbook -c local -i localhost, site.yml -e "out=$out" $flag
    else
        if [ "$phase" = preview ]; then flag=--dry-run; fi
        "$runcil" run "$entry" --out "$out" $flag "$@"
    fi
}

snapshot() {
    python3 - "$out" <<'PY'
from pathlib import Path
import sys
for p in sorted(Path(sys.argv[1]).iterdir()):
    s = p.lstat()
    print(p.name, s.st_ino, s.st_uid, s.st_gid, s.st_mode, s.st_mtime_ns,
          p.readlink() if p.is_symlink() else p.read_bytes())
PY
}

mkdir input expected
printf 'option=old\r\noption=old # note\rprivate-file-marker' >input/plain
printf 'option=new$\noption=new$ # note\nprivate-file-marker' >expected/plain
# Python matches both nonbreaking space and the file separator as white space.
printf 'section:\n\302\240enabled:\034false\n' >input/multi
printf 'section:\n\302\240enabled:\034true\n' >expected/multi
printf 'remove first\nkeep\nremove last\n' >input/drop
printf 'keep\n' >expected/drop
printf 'option=old\r\n' >input/same
: >input/clear
cp input/same input/clear expected/
ln -s plain input/link
ln -s plain expected/link
chmod 0640 input/plain

for entry in ansible site.yml export/site.rcl; do
    out=$work/target
    cp -Rp input "$out"
    snapshot >before
    for phase in preview apply repeat; do
        run >log 2>&1 || { cat log; exit 1; }
        if grep -Fq private-file-marker log; then exit 1; fi
        changed=True
        count=1
        if [ "$phase" = repeat ]; then changed=False; count=0; fi
        grep -Fq "updated=$changed multi=$changed drop=$changed same=False clear=False" log ||
            { cat log; exit 1; }
        test "$(grep -c observed-edit log || true)" = "$count" || { cat log; exit 1; }
        snapshot >after
        if [ "$phase" = apply ]; then
            diff -r expected "$out"
            test "$(readlink "$out/link")" = plain
            test -n "$(find "$out/plain" -type f -user "$(id -un)" -group "$(id -gn)" -perm 0640 -print)"
            grep -E '^(same|clear|link) ' before >untouched
            grep -E '^(same|clear|link) ' after | cmp untouched -
            cp after before
        else
            cmp before after
        fi
        if [ "$entry" != ansible ] && [ "$phase" = preview ]; then
            run --events json >events 2>&1 || { cat events; exit 1; }
            if grep -Fq private-file-marker events; then exit 1; fi
            snapshot | cmp before -
        fi
    done
    rm -f "$out/plain"
    for kind in missing invalid; do
        if [ "$kind" = invalid ]; then printf 'option=old\n\377' >"$out/plain"; fi
        snapshot >before
        for phase in preview apply; do
            if run >log 2>&1; then echo "$entry accepted a $kind target"; exit 1; fi
            snapshot | cmp before -
        done
    done
    rm -rf "$out"
done
echo "Substitutions matched during preview, apply and repeat"
