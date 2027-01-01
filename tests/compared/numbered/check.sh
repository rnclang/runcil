#!/bin/sh
# A second run of the source can leave exactly the same files as a run of
# the exported scenarios. Check the actual calls as well.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/compared"
cp "$here/../../compare-ansible.sh" "$work/"
cp -R "$here/book" "$work/compared/"
export REAL_RUNCIL="$1" CALLS="$work/calls"
cat >"$work/record" <<'SH'
#!/bin/sh
set -eu
if [ "$1" = run ]; then
    for flag; do
        case $flag in
            --flavor=*) printf '%s %s\n' "${2##*/}" "$flag" >>"$CALLS" ;;
        esac
    done
fi
exec "$REAL_RUNCIL" "$@"
SH
chmod +x "$work/record"

sh "$work/compare-ansible.sh" "$work/record" book
while read -r row; do
    for name in site-1.rcl site-2.rcl site-1.rcl site-2.rcl site.yml site.yml; do
        printf '%s --%s\n' "$name" "$row"
    done
done <"$here/book/runs" | diff -u - "$CALLS"
