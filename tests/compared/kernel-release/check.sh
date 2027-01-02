#!/bin/sh
# The normal comparison checks the files on first use and on a repeat.
# Here no file may exist yet, even after the preview of all four calls.
set -eu
runcil=$1
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
cp -R "$here/roles" "$here/mixed.yml" .
mkdir target
export ANSIBLE_HOME=$work/ansible-home ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >ansible.cfg
export ANSIBLE_CONFIG=$work/ansible.cfg

ansible-playbook -c local -i localhost, mixed.yml -e "out=$work/target" --check >log 2>&1 ||
    { cat log >&2; exit 1; }
grep -q 'changed=4 .*failed=0' log
test -z "$(ls -A target)"

"$runcil" convert mixed.yml -o export
for source in mixed.yml export/mixed.rcl; do
    "$runcil" run "$source" --dry-run --out "$work/target" >log 2>&1 ||
        { cat log >&2; exit 1; }
    # Count file operations. A call also summarizes the changes of its steps.
    test "$(grep -c ' file on local: .*changed: true' log)" = 4 ||
        { cat log >&2; exit 1; }
    test -z "$(ls -A target)"
done

# A separate role has no play to supply the release.
"$runcil" convert roles/named -o standalone
"$runcil" check --os linux standalone/named.rcl
test "$(grep -c '^param kernelRelease: string$' standalone/named.rcl)" = 1
if grep -E '^facts |^param ansible_' standalone/named.rcl; then exit 1; fi
echo "The kernel from the caller and the four file previews agree"
