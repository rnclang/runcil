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
