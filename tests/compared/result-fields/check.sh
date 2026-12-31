#!/bin/sh
# A command that Ansible skips only in preview still has one result per item.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
cd "$work"
cat >site.yml <<'YAML'
- hosts: localhost
  gather_facts: false
  connection: local
  tasks:
    - name: Check both paths
      stat:
        path: "{{ out }}/{{ item }}"
      loop: [present, absent, present]
      register: probes
    - name: Run a command for each name
      command:
        argv: ["/usr/bin/printf", "%s", "{{ item }}"]
      loop: [alpha, beta, alpha]
      changed_when: false
      register: words
    - name: Record the two results
      copy:
        content: "{{ words.results | map(attribute='stdout') | list | join('/') }}"
        dest: "{{ out }}/chosen"
        mode: "0600"
      when: "probes.results | map(attribute='stat.exists') | list == [true, false, true] and words['results'] | map(attribute='rc') | list == [0, 0, 0]"
    - name: Show the observations
      debug:
        msg: "{{ words.results | map(attribute='stdout') | list | join('/') }}"
YAML
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl
for side in ansible direct converted; do
    out="$work/$side"
    mkdir "$out"
    printf 'sample' >"$out/present"
    entry=site.yml
    if [ "$side" = converted ]; then entry=export/site.rcl; fi
    for phase in preview apply repeat; do
        changes=1
        expected=alpha/beta/alpha
        flag=
        if [ "$phase" = preview ]; then expected=//; fi
        if [ "$phase" = repeat ]; then changes=0; fi
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, site.yml -e "out=$out" $flag >log ||
                { cat log; exit 1; }
            grep -F "\"msg\": \"$expected\"" log
            grep -E "changed=$changes .*failed=0" log
        else
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$entry" --out "$out" $flag >log 2>&1 ||
                { cat log; exit 1; }
            if [ "$phase" = preview ]; then
                grep -Eq '^ *[+]//$' log || { cat log; exit 1; }
                grep -F 'Dry run: 1 operation planned, 0 steps unknown' log
            else
                grep -Fx "$expected" log
                grep -F ", $changes changed," log
            fi
        fi
        test ! -e "$out/absent"
        printf 'sample' | cmp - "$out/present"
        if [ "$phase" = preview ]; then
            test ! -e "$out/chosen"
        else
            printf '%s' "$expected" | cmp - "$out/chosen"
            diff -r "$work/ansible" "$out"
        fi
    done
    echo "$side kept the position of every path and command"
done
