#!/bin/sh
# The source is created only after conversion. No data comes from the controller.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
export ANSIBLE_HOME="$work/ansible" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"
cp -R "$(dirname "$0")/inputs" "$work/project"
cd "$work/project"
mkdir files
printf 'controller\n' >files/source
"$runcil" check site.yml
"$runcil" convert site.yml -o "$work/export"
"$runcil" check "$work/export/site.rcl"
account=$(id -un)
team=$(id -gn)
printf '\000\377\012binary\000input\n' >"$work/expected"

run() {
    flag=
    case "$engine" in
        ansible)
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, $flag \
                -e "out=$out account=$account team=$team" site.yml
            ;;
        *)
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            file=site.yml
            if [ "$engine" = converted ]; then file="$work/export/site.rcl"; fi
            "$runcil" run "$file" --out "$out" --account "$account" --team "$team" $flag
            ;;
    esac
}

expect() {
    phase=$1
    run >log 2>&1 || { cat log >&2; exit 1; }
    grep -F "replaced=$2 preserved=$3 initial=$4" log >/dev/null || { cat log >&2; exit 1; }
    count=$(grep -c 'installed a new version' log || true)
    if [ "$2" = True ]; then test "$count" = 1 || { cat log >&2; exit 1; }
    else test "$count" = 0 || { cat log >&2; exit 1; }; fi
    test ! -e "$out/disabled"
}

verify() {
    cmp "$out/source" "$out/target"
    cmp "$out/source" "$out/preserved"
    cmp "$work/expected" "$out/initial"
    test -n "$(find "$out/target" -type f -user "$account" -group "$team" -perm 0640 -print)"
    test -n "$(find "$out/preserved" -type f -user "$account" -group "$team" -perm 0751 -print)"
    test -n "$(find "$out/initial" -type f -perm 0600 -print)"
}

for engine in ansible direct converted; do
    out=$work/$engine-out
    mkdir "$out"
    cp "$work/expected" "$out/source"
    chmod 0751 "$out/source"
    expect preview True True True
    test ! -e "$out/target"
    test ! -e "$out/preserved"
    test ! -e "$out/initial"
    expect apply True True True
    verify
    expect preview False False False
    expect repeat False False False
    verify
    chmod 0600 "$out/target"
    expect preview True False False
    test -n "$(find "$out/target" -perm 0600 -print)"
    expect apply True False False
    verify
    printf '\000next\376' >>"$out/source"
    expect preview True True False
    cmp "$work/expected" "$out/target"
    expect apply True True False
    expect repeat False False False
    verify
done

# Runcil explicitly rejects other file kinds. No earlier comparison may
# allow a later write after a failed prerequisite.
for engine in direct converted; do
    for kind in missing source-link source-directory target-link target-directory; do
        out=$work/$engine-$kind
        mkdir "$out"
        printf 'untouched' >"$out/sentinel"
        case "$kind" in
            missing) ;;
            source-link) ln -s "$out/sentinel" "$out/source" ;;
            source-directory) mkdir "$out/source" ;;
            target-link)
                cp "$work/expected" "$out/source"
                ln -s "$out/sentinel" "$out/target"
                ;;
            target-directory)
                cp "$work/expected" "$out/source"
                mkdir "$out/target"
                ;;
        esac
        for phase in preview apply; do
            if run >log 2>&1; then cat log >&2; exit 1; fi
            grep -q 'failed' log || { cat log >&2; exit 1; }
            test "$(cat "$out/sentinel")" = untouched
            test ! -e "$out/preserved"
            test ! -e "$out/initial"
            case "$kind" in
                target-link) test -L "$out/target" ;;
                target-directory) test -d "$out/target"; test -z "$(ls -A "$out/target")" ;;
                *) test ! -e "$out/target" ;;
            esac
        done
    done
done
