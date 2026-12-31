#!/bin/sh
# A positive prediction can notify a handler even when the file is unchanged.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export ANSIBLE_HOME="$work/ahome" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >ansible.cfg
cat >site.yml <<'YAML'
- hosts: localhost
  gather_facts: false
  connection: local
  tasks:
    - check_mode: true
      lineinfile:
        path: "{{ root }}/input"
        regexp: '^DEFAULT=[^0]'
        state: absent
      register: proposed
      notify: Record result
    - debug:
        msg: "would={{ proposed.changed }} skip={{ proposed is skipped }}"
    - lineinfile:
        path: "{{ root }}/input"
        regexp: '^ready$'
        state: absent
      check_mode: true
      register: anchored
    - lineinfile: {path: "{{ root }}/input", search_string: 'a+b', state: absent}
      check_mode: true
      register: substring
    - lineinfile: {path: "{{ root }}/input", line: 'exact', state: absent}
      check_mode: true
      register: exact
    - lineinfile: {path: "{{ root }}/input", line: 'exact', state: absent}
      check_mode: true
      when: false
      register: left_out
    - debug:
        msg: "anchored={{ anchored.changed }} literal={{ substring.changed }} exact={{ exact.changed }} skipped={{ left_out is skipped }}"
  handlers:
    - name: Record result
      debug: {msg: observed}
YAML
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl
if grep -F 'file.line ' export/site.rcl; then exit 1; fi

snapshot() {
    if [ -e "$case_dir/input" ]; then
        python3 - "$case_dir/input" <<'PY'
import os, sys
info = os.stat(sys.argv[1])
print(info.st_ino, info.st_uid, info.st_gid, info.st_mode, info.st_mtime_ns)
PY
        cksum "$case_dir/input"
    else
        echo missing
    fi
}

for sample in absent empty clear matching crlf final; do
    case_dir="$work/$sample"
    mkdir "$case_dir"
    changed=False
    extra=False
    count=0
    case $sample in
        absent) ;;
        empty) : >"$case_dir/input" ;;
        clear) printf 'readys\nnotexact\nab\nDEFAULT=0\nDEFAULT=' >"$case_dir/input" ;;
        matching)
            printf 'private-line-marker\nDEFAULT=x\nDEFAULT=2\nready\nexact\nxa+by\n' >"$case_dir/input"
            changed=True; extra=True; count=4 ;;
        crlf)
            printf 'DEFAULT=\r\nready\r\nexact\ra+b\r\n' >"$case_dir/input"
            changed=True; extra=True; count=4 ;;
        final)
            printf 'DEFAULT=1' >"$case_dir/input"
            changed=True; count=1 ;;
    esac
    before=$(snapshot)
    for entry in ansible site.yml export/site.rcl; do
        for phase in preview normal repeat; do
            flag=
            if [ "$entry" = ansible ]; then
                if [ "$phase" = preview ]; then flag=--check; fi
                ansible-playbook -c local -i localhost, site.yml -e "root=$case_dir" $flag >log 2>&1 ||
                    { cat log; exit 1; }
                grep -Eq "changed=$count .*failed=0" log || { cat log; exit 1; }
            else
                if [ "$phase" = preview ]; then flag=--dry-run; fi
                "$runcil" run "$entry" --root "$case_dir" $flag >log 2>&1 ||
                    { cat log; exit 1; }
                grep -Fq ", $count changed," log || { cat log; exit 1; }
                if [ "$phase" = preview ]; then
                    grep -Fq 'Dry run: 0 operations planned, 0 steps unknown' log || { cat log; exit 1; }
                fi
            fi
            grep -Fq "would=$changed skip=False" log || { cat log; exit 1; }
            grep -Fq "anchored=$extra literal=$extra exact=$extra skipped=True" log || { cat log; exit 1; }
            if [ "$changed" = True ]; then
                test "$(grep -c 'observed' log)" = 1
            elif grep -q 'observed' log; then
                echo "Unexpected handler for $sample"
                exit 1
            fi
            if grep -Fq 'private-line-marker' log; then
                echo "File contents appeared in the output"
                exit 1
            fi
            test "$before" = "$(snapshot)"
        done
    done
    echo "$sample matched with no edits"
done

mkdir rejected
for file in directory link; do
    if [ "$file" = link ]; then
        rmdir rejected/input
        ln -s ../matching/input rejected/input
    else
        mkdir rejected/input
    fi
    for entry in site.yml export/site.rcl; do
        if "$runcil" run "$entry" --root "$work/rejected" >log 2>&1; then
            cat log
            exit 1
        fi
        grep -Fq RCL5005 log
    done
done
