# The Compose module checks its inputs even in a preview. Answer only its
# version queries and record any command that gets past the check.
set -eu
r=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir bin templates
export PATH="$work/bin:$PATH" ANSIBLE_HOME="$work/ansible-home"
export ANSIBLE_CONFIG="$work/ansible.cfg" ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
fail() {
    echo "compose-inputs: $*" >&2
    cat log bin/calls >&2
    exit 1
}
cat >bin/docker <<'SH'
#!/bin/sh
set -eu
log=$(dirname "$0")/calls
test "$1" = --context && test "$2" = runcil-fixture || exit 41
shift 2
case "$1" in
    version)
        echo version >>"$log"
        echo '{"Client":{"Version":"28.0.0"},"Server":{"ApiVersion":"1.48","Version":"28.0.0"}}'
        ;;
    compose)
        if test "$2" = version; then
            echo compose-version >>"$log"
            echo '{"version":"2.32.0"}'
            exit 0
        fi
        printf '%s\n' "$@" >>"$log"
        exit 42
        ;;
    *) exit 43 ;;
esac
SH
chmod 700 bin/docker
test "$(command -v docker)" = "$work/bin/docker"
cat >site.yml <<'YML'
- hosts: all
  gather_facts: false
  connection: local
  tasks:
    - file:
        path: "{{ out }}"
        mode: "0755"
        state: directory
    - template:
        src: compose.j2
        dest: "{{ out }}/docker-compose.yml"
        mode: "0644"
    - community.docker.docker_compose_v2:
        project_src: "{{ out }}"
        cli_context: runcil-fixture
YML
printf '%s\n' 'services: {}' >templates/compose.j2
"$r" convert site.yml -o export >notes 2>&1 || { cat notes; exit 1; }
grep -Fq 'Ansible --check stops' notes || { cat notes; exit 1; }
printf '%s\n' version compose-version >versions
mkdir empty
chmod 0755 empty
for start in fresh empty; do
    target=$work/$start
    : >bin/calls
    status=0
    ansible-playbook --check -i localhost, -c local site.yml -e "out=$target" >log 2>&1 || status=$?
    test "$status" = 2 || fail "Ansible returned $status for $start"
    cmp versions bin/calls || fail "unexpected version queries for $start"
    case "$start" in
        fresh) count=3; grep -Fq 'is not a directory' log || fail "missing directory" ;;
        empty) count=2; grep -Fq 'does not contain' log || fail "missing default file" ;;
    esac
    for entry in site.yml export/site.rcl; do
        : >bin/calls
        "$r" run "$entry" --dry-run --out "$target" >log 2>&1 || { cat log; exit 1; }
        grep -Fq "$count planned" log || fail "preview of $entry for $start"
        grep -Fq 'compose.project (changed: unknown)' log || fail "Compose preview of $entry"
        test ! -s bin/calls || fail "$entry tried Docker during a preview of $start"
        test ! -e fresh
        test -z "$(ls -A empty)"
        test "$(LC_ALL=C ls -ld empty | cut -c1-10)" = drwxr-xr-x
    done
done

# One space separates two different paths. Check the names that arrive at
# Compose without starting a service.
mkdir project
touch project/a.yml project/b.yml
cat >named.yml <<'YML'
- hosts: all
  gather_facts: false
  connection: local
  tasks:
    - community.docker.docker_compose_v2:
        project_src: "{{ out }}"
        cli_context: runcil-fixture
        files: 'a.yml, b.yml'
YML
: >bin/calls
if ansible-playbook -i localhost, -c local named.yml -e "out=$work/project" >log 2>&1; then
    echo "Ansible accepted b.yml without its leading space"
    exit 1
fi
grep -Fq 'Cannot find Compose file " b.yml"' log || fail "missing file with a leading space"
cmp versions bin/calls || fail "unexpected Docker commands for a missing file"
touch 'project/ b.yml'
"$r" convert named.yml -o named >notes 2>&1 || { cat notes; exit 1; }
printf '%s\n' a.yml ' b.yml' >expected
for entry in reference named.yml named/named.rcl; do
    : >bin/calls
    status=0
    if test "$entry" = reference; then
        ansible-playbook -i localhost, -c local named.yml -e "out=$work/project" >log 2>&1 || status=$?
    else
        "$r" run "$entry" --out "$work/project" >log 2>&1 || status=$?
    fi
    test "$status" != 0 || fail "$entry accepted the failed command"
    awk '$0 == "--file" {getline; print} $0 == "up" {exit}' bin/calls >seen
    cmp expected seen || fail "file arguments of $entry"
done

# The converter also has to preserve a trailing comma supplied at run time.
sed "s/'a.yml, b.yml'/'{{ pair | default(\"a.yml,b.yml\") }}'/" named.yml >variable.yml
"$r" convert variable.yml -o variable >notes 2>&1 || { cat notes; exit 1; }
for entry in variable.yml variable/variable.rcl; do
    : >bin/calls
    if "$r" run "$entry" --out "$work/project" --pair 'a.yml,' >log 2>&1; then
        fail "$entry ignored an empty file name"
    fi
    grep -Fq 'is empty or starts with a hyphen' log || fail "$entry missed the empty name"
    test ! -s bin/calls || fail "$entry ran Docker with an empty name"
done
