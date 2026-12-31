#!/bin/sh
# Every line matters. A disabled duplicate stays disabled on removal.
set -eu
cd /etc/apt/sources.list.d
cmp - packages.list <<'LIST'
# Shared file
deb [arch=amd64 signed-by=/usr/share/keyrings/one.gpg] https://packages.example.invalid/archive stable main # retained
# deb [signed-by=/usr/share/keyrings/old.gpg] https://old.example.invalid stable main
deb [signed-by=/usr/share/keyrings/old.gpg] https://old.example.invalid testing main
deb [signed-by=/etc/apt/keyrings/two.asc] https://tools.example.invalid/stable bookworm tools
LIST
echo 'deb [signed-by=/usr/share/keyrings/one.gpg] https://packages.example.invalid/archive stable contrib' |
    cmp - packages_example_invalid_archive.list
test "$(find . -type f | wc -l)" = 2
for f in packages.list packages_example_invalid_archive.list; do
    test "$(stat -c '%u:%g:%a:%h' "$f")" = 0:0:644:1
done
test ! -e obsolete.list
test ! -e alternate.list
test ! -e /etc/apt/keyrings/two.asc
test ! -e /usr/share/keyrings/one.gpg
test ! -e /srv/apt-requests
test ! -e /var/lib/apt/runcil-refresh

# After comparing both runs, exercise conditions under which a real edit
# would be unsafe. Keep the saved fixture outside APT's source directory.
if [ "$2" != 2 ]; then exit; fi
export RUNCIL_HISTORY=off TMPDIR=/effects/tmp
mv packages.list /effects/saved.list
for mask in 0022 0027 0077 0000; do
    (
        umask "$mask"
        if [ "$1" = ansible ]; then
            export ANSIBLE_HOME=/effects/tmp/ansible ANSIBLE_LOCAL_TEMP=/effects/tmp/local
            export ANSIBLE_REMOTE_TEMP=/effects/tmp/remote ANSIBLE_NOCOLOR=1
            export ANSIBLE_PYTHON_INTERPRETER=/usr/bin/python3 PYTHONDONTWRITEBYTECODE=1
            /opt/ansible/bin/ansible-playbook -i localhost, -c local /effects/case/playbook.yml > /effects/tmp/mode.log 2>&1 ||
                { cat /effects/tmp/mode.log; exit 1; }
        elif [ "$mask" = 0000 ]; then
            for flag in --dry-run ""; do
                status=0
                /effects/program $flag > /effects/tmp/mode.log 2>&1 || status=$?
                test "$status" = 1
                grep -q 'umask' /effects/tmp/mode.log
                test ! -e alternate.list
                test ! -e packages.list
            done
            exit
        else
            /effects/program >/effects/tmp/mode.log 2>&1 || { cat /effects/tmp/mode.log; exit 1; }
        fi
        case "$mask" in
            0022) mode=644 ;;
            0027) mode=640 ;;
            0077) mode=600 ;;
            0000) mode=666 ;;
        esac
        for f in alternate.list packages.list; do
            test "$(stat -c %a "$f")" = "$mode"
            rm "$f"
        done
    )
done
mv /effects/saved.list packages.list
if [ "$1" = ansible ]; then exit; fi
# A refusal must happen before the first change in the task.
refuse() {
    for flag in --dry-run ""; do
        status=0
        /effects/program $flag >/effects/tmp/refusal.log 2>&1 || status=$?
        test "$status" = 1
        grep -Fq "$1" /effects/tmp/refusal.log
        cmp /effects/expected.list packages.list
        test ! -e alternate.list
    done
}
mv packages.list /effects/complete.list
sed 's/^deb \[arch/# deb [arch/' /effects/complete.list >/effects/saved.list
chmod 0644 /effects/saved.list
cp /effects/saved.list /effects/expected.list
ln -s /effects/saved.list packages.list
refuse 'regular file'
rm packages.list
ln /effects/saved.list packages.list
refuse 'one link'
rm packages.list
cp -p /effects/saved.list packages.list
cp packages.list duplicate.list
refuse 'more than once'
rm duplicate.list
echo 'Dir::Etc::sourceparts "/effects/empty";' >/etc/apt/apt.conf.d/99-custom-layout
refuse 'configured APT paths'
rm /etc/apt/apt.conf.d/99-custom-layout
mv /effects/complete.list packages.list
