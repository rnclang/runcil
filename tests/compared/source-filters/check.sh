#!/bin/sh
# A filter on src must choose the same bytes as Ansible before embedding.
set -eu
r=$1
d=$(mktemp -d)
cd "$d"
trap 'rm -rf "$d"' EXIT
export ANSIBLE_HOME="$d/home" ANSIBLE_CONFIG="$d/ansible.cfg" ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >ansible.cfg
mkdir -p roles/show/tasks roles/show/files roles/show/templates
for kind in files templates; do
    printf '%s empty\n' "$kind" >"roles/show/$kind/$kind-.txt"
    printf '%s fallback\n' "$kind" >"roles/show/$kind/$kind-other.txt"
    printf '%s original\n' "$kind" >"roles/show/$kind/$kind-blue.txt"
    printf '%s word\n' "$kind" >"roles/show/$kind/$kind-False.txt"
    printf '%s number\n' "$kind" >"roles/show/$kind/$kind-0.txt"
done
printf '%s\n' '- hosts: localhost' '  gather_facts: false' '  roles: [show]' >site.yml
cat >roles/show/tasks/main.yml <<YML
- copy:
    src: "files-{{ choice | default('other', boolean=true) }}.txt"
    dest: '$d/a'
  vars: {choice: ''}
- template:
    src: "templates-{{ choice | default(default_value='other', boolean=true) }}.txt"
    dest: '$d/b'
  vars: {choice: ''}
- copy:
    src: "files-{{ choice | default('other') }}.txt"
    dest: '$d/c'
  vars: {choice: ''}
- template:
    src: "templates-{{ choice | basename | default('other', true) }}.txt"
    dest: '$d/d'
  vars: {choice: 'dir/'}
- template:
    src: "templates-{{ choice | d('other', true) | basename }}.txt"
    dest: '$d/e'
  vars: {choice: 'dir/blue'}
- copy:
    src: "files-{{ choice | default('other', true) }}.txt"
    dest: '$d/f'
  vars: {choice: false}
- template:
    src: "templates-{{ choice | default('other', true) }}.txt"
    dest: '$d/g'
  vars: {choice: 'False'}
- template:
    src: "templates-{{ choice | default('other', true) }}.txt"
    dest: '$d/h'
  vars: {choice: 0}
- copy:
    src: "files-{{ choice | default('other') }}.txt"
    dest: '$d/i'
  vars: {choice: 0}
YML
"$r" convert site.yml -o output
"$r" check output/site.rcl
cat >want <<'TXT'
files fallback
templates fallback
files empty
templates fallback
templates original
files fallback
templates word
templates fallback
files number
TXT
for engine in ansible direct exported; do
    case "$engine" in
        ansible) set -- ansible-playbook -i localhost, -c local site.yml ;;
        direct) set -- "$r" run site.yml ;;
        exported) set -- "$r" run output/site.rcl ;;
    esac
    "$@" >log 2>&1 || { cat log; exit 1; }
    cat a b c d e f g h i >got
    cmp want got
    mkdir "results-$engine"
    mv a b c d e f g h i "results-$engine/"
done

# A text default and a Boolean override can look the same when printed.
mkdir -p roles/show/defaults
printf '%s\n' "choice: 'False'" >roles/show/defaults/main.yml
cat >roles/show/tasks/main.yml <<YML
- copy:
    src: "files-{{ choice | default('other', true) }}.txt"
    dest: '$d/selected'
YML
printf '%s\n' '- hosts: localhost' '  gather_facts: false' \
    '  roles: [{role: show, choice: false}]' >override.yml
ansible-playbook -i localhost, -c local override.yml >log 2>&1 || { cat log; exit 1; }
cmp roles/show/files/files-other.txt selected
mv selected from-ansible
for engine in direct convert; do
    case "$engine" in
        direct) set -- "$r" run override.yml ;;
        convert) set -- "$r" convert override.yml -o mixed ;;
    esac
    if "$@" >log 2>&1 || test -e selected; then
        cat log
        exit 1
    fi
    grep -q 'choice' log && grep -q 'type' log || { cat log; exit 1; }
done

# The same spelling as text still selects the file for that word.
printf '%s\n' '- hosts: localhost' '  gather_facts: false' \
    "  roles: [{role: show, choice: 'False'}]" >text.yml
"$r" convert text.yml -o words
for engine in ansible direct exported; do
    case "$engine" in
        ansible) set -- ansible-playbook -i localhost, -c local text.yml ;;
        direct) set -- "$r" run text.yml ;;
        exported) set -- "$r" run words/text.rcl ;;
    esac
    "$@" >log 2>&1 || { cat log; exit 1; }
    cmp roles/show/files/files-False.txt selected
    mv selected "results-$engine/"
done

# A caller can compute a text. Check the actual file for each value.
cat >computed.yml <<'YML'
- hosts: localhost
  gather_facts: false
  vars: {base: blue, enabled: true}
  tasks:
    - include_role: {name: show}
      vars: {choice: "{{ base }}"}
    - include_role: {name: show}
      vars: {choice: "{{ base }}-copy"}
    - include_role: {name: show}
      vars: {choice: "{{ 'other' if enabled else 'blue' }}"}
    - include_role: {name: show}
      vars: {choice: "{{ item }}"}
      loop: [one, two]
YML
for id in blue-copy one two; do
    printf '%s\n' "$id" >"roles/show/files/files-$id.txt"
done
cat >roles/show/tasks/main.yml <<YML
- copy:
    src: "files-{{ choice }}.txt"
    dest: '$d/selected-{{ choice }}'
YML
"$r" convert computed.yml -o computed
for engine in ansible direct exported; do
    case "$engine" in
        ansible) set -- ansible-playbook -i localhost, -c local computed.yml ;;
        direct) set -- "$r" run computed.yml ;;
        exported) set -- "$r" run computed/computed.rcl ;;
    esac
    "$@" >log 2>&1 || { cat log; exit 1; }
    for id in blue blue-copy other one two; do
        cmp "roles/show/files/files-$id.txt" "selected-$id"
        mv "selected-$id" "results-$engine/"
    done
    test ! -e selected-False
done

# Even a real file must stay unused when the filter rejects the arguments.
cat >roles/show/tasks/main.yml <<YML
- copy:
    src: "files-{{ choice | basename(strip=true) }}.txt"
    dest: '$d/unexpected'
  vars: {choice: dir/blue}
YML
for engine in ansible direct convert; do
    case "$engine" in
        ansible) set -- ansible-playbook -i localhost, -c local site.yml ;;
        direct) set -- "$r" run site.yml ;;
        convert) set -- "$r" convert site.yml -o rejected ;;
    esac
    if "$@" >log 2>&1 || test -e unexpected; then
        cat log
        exit 1
    fi
    grep -Eq 'basename|src|source' log || { cat log; exit 1; }
done
