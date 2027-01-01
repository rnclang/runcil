#!/bin/sh
# Runs each playbook of tests/compared/ with Ansible, and with Runcil converted
# and as it is. All have to end alike and leave the same files with the same
# modes.
# The playbooks run on this machine and write only below a temporary directory.
#
# A case is a directory. Each .yml file in it that starts with a play is a
# playbook, unless another one imports it, and gets the directory for its files
# in the variable out. Start each play with "- hosts:". Each numbered
# scenario of a converted playbook gets the same arguments and directory.
#   check.sh additional comparisons that need their own project layout,
#            given the absolute path of runcil. A case may have only this file.
#   runs     one variable for each run, such as flag=true
#   playbook-dir  pass the absolute directory of the entry to Runcil
#   systems  if it exists, a run for each system of the list below, whose names
#            both tools get in place of the facts of this machine
#   NAME.rcl if it exists, the scenario to run for the playbook NAME.yml. It
#            imports the files of Ansible, and nothing is converted before
#   direct   if it exists, Runcil runs the playbook only as it is, because
#            for instance if it uses host variables or imports other plays
#   bin/     programs that stand in for those of the system. OUT is the
#            directory out
#
# usage: compare-ansible.sh runcil [case...]
#
# runcil is the command as a full path, with RUNCIL_TOOLCHAIN set.
set -eu
runcil=$1
shift
cases=$(cd "$(dirname "$0")/compared" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

export RUNCIL_HISTORY=off
export ANSIBLE_HOME="$work/ansible" ANSIBLE_LOCAL_TEMP="$work/ansible/local"
export ANSIBLE_REMOTE_TEMP="$work/ansible/remote" ANSIBLE_CONFIG="$work/ansible.cfg"
# tar of macOS adds no files for extended attributes.
export COPYFILE_DISABLE=1
export ANSIBLE_NOCOLOR=1 ANSIBLE_PYTHON_INTERPRETER=auto_silent
echo '[defaults]' >"$ANSIBLE_CONFIG"

# The names of Ansible (distribution, family), the version, its first number,
# and the names of Runcil (id, family).
systems='Debian Debian 12 12 debian debian
Ubuntu Debian 24.04 24 ubuntu debian
Raspbian Debian 11 11 raspbian debian
Rocky RedHat 9 9 rocky redhat
AlmaLinux RedHat 8 8 almalinux redhat
Alpine Alpine 3 3 alpine alpine'

fail() {
    echo "compare-ansible.sh: $1" >&2
    exit 1
}

# The paths below a directory, with the modes and the targets of links. A
# target below the directory is written as "$OUT/...".
list() {
    (cd "$1" && find . -mindepth 1 | sort | while read -r path; do
        if [ -L "$path" ]; then
            to=$(readlink "$path")
            case $to in "$1"/*) to="\$OUT${to#"$1"}" ;; esac
            echo "link $path $to"
        else
            # BSD stat separates special bits from the low nine.
            bits=$(stat -c %a "$path" 2>/dev/null || stat -f %Mp%Lp "$path")
            printf '%o %s\n' "0$bits" "$path"
        fi
    done)
}

# with_ansible PLAYBOOK ANSIBLE-VARIABLES
with_ansible() {
    rm -rf "$work/a"
    mkdir "$work/a"
    path=$PATH
    if [ -d "$case/bin" ]; then path=$case/bin:$PATH; fi
    ansible=0
    (cd "$case" && OUT=$work/a PATH=$path ansible-playbook -i localhost, "$1" \
        -e "$2" -e "out=$work/a") >"$work/a.log" 2>&1 </dev/null || ansible=$?
    if [ -e "$case/repeat" ]; then
        [ "$ansible" -eq 0 ] || fail "$name: the first application failed"
        cp -R "$work/a" "$work/first"
        (cd "$case" && OUT=$work/a PATH=$path ansible-playbook -i localhost, "$1" \
            -e "$2" -e "out=$work/a") >"$work/a-again.log" 2>&1 </dev/null || fail "$name: the repeat failed"
        grep -q 'changed=0 ' "$work/a-again.log" || fail "$name: Ansible reported changes"
        diff -r "$work/first" "$work/a" || fail "$name: Ansible changed the repeat"
        rm -rf "$work/first"
    fi
}

# Run each play in order. A failure stops the sequence.
apply_plays() {
    log=$1
    shift
    : >"$log"
    i=1
    while [ "$i" -le "$plays" ]; do
        entry=$scenario
        if [ "$plays" -gt 1 ]; then entry=${scenario%.rcl}-$i.rcl; fi
        [ -f "$entry" ] || fail "$run: missing $entry"
        OUT=$work/b PATH=$path "$runcil" run "$entry" --out "$work/b" "$@" \
            >>"$log" 2>&1 </dev/null || return $?
        i=$((i + 1))
    done
}

# Keep the exported scenario for the next row of runs when the original
# playbook runs after it.
# compare LABEL SCENARIO [RUNCIL-OPTION], after with_ansible
compare() (
    run=$1 scenario=$2
    shift 2
    plays=1
    if [ -n "$as_it_is" ] && [ "$scenario" != "$playbook" ]; then
        plays=$(grep -c '^- hosts:' "$playbook")
    fi
    if [ -e "$case/playbook-dir" ]; then
        first=$scenario
        if [ "$plays" -gt 1 ]; then first=${scenario%.rcl}-1.rcl; fi
        if "$runcil" run "$first" --dry-run --out "$work/b" "$@" >"$work/missing" 2>&1 ||
            ! grep -Fq 'the parameter playbook_dir is required' "$work/missing"; then
            cat "$work/missing" >&2
            fail "$run: expected a required directory of the entry playbook"
        fi
        set -- "$@" --playbook-dir "$case"
    fi
    rm -rf "$work/b"
    mkdir "$work/b"
    converted=0
    apply_plays "$work/b.log" "$@" || converted=$?
    if [ -e "$case/repeat" ]; then
        [ "$converted" -eq 0 ] || fail "$run: the first application failed"
        diff -r "$work/a" "$work/b" ||
            fail "$run: the first application differs"
        apply_plays "$work/b-again.log" "$@" || fail "$run: the repeat failed"
        [ "$(grep -c ', 0 changed,' "$work/b-again.log")" -eq "$plays" ] ||
            fail "$run: Runcil changed the repeat"
    fi
    list "$work/a" >"$work/a.list"
    list "$work/b" >"$work/b.list"
    # A playbook that does nothing compares nothing.
    if [ -s "$work/a.list" ] && diff "$work/a.list" "$work/b.list" &&
        diff -r "$work/a" "$work/b" && [ $((ansible > 0)) -eq $((converted > 0)) ]; then
        echo "$run: the same"
    else
        cat "$work/a.log" "$entry" "$work/b.log" >&2
        fail "$run: Ansible ends with the status $ansible, Runcil with $converted, or the files differ"
    fi
)

# Gives the modules below a directory the names of a system in place of facts.
pretend() {
    find "$1" -name '*.rcl' | while read -r file; do
        awk -v names="{os: {id: \"$2\", family: \"$3\", version: \"$4\", major: $5}}" '
            /^facts as system$/ { print "values:\n    system: " names; next }
            { gsub(/\(system\.os\.major \?\? 0\)/, "(system.os.major)"); print }
        ' "$file" >"$file.new"
        mv "$file.new" "$file"
    done
}

if [ $# -eq 0 ]; then
    cd "$cases"
    set -- *
fi
count=0
checks=0
for name; do
    case "$name" in */*|.|..) fail "expected a case name: $name" ;; esac
    case=$cases/$name
    if [ -f "$case/check.sh" ]; then
        sh "$case/check.sh" "$runcil"
        checks=$((checks + 1))
    fi
    for playbook in "$case"/*.yml; do
        [ -f "$playbook" ] || continue
        grep -q '^- hosts:' "$playbook" || continue
        file=${playbook##*/}
        if grep -q "^- import_playbook: $file\$" "$case"/*.yml; then continue; fi
        label=$name/${file%.yml}
        out=$work/out
        rm -rf "$out"
        scenario=${playbook%.yml}.rcl
        as_it_is=
        if [ -e "$case/direct" ]; then
            scenario=$playbook
        elif [ ! -e "$scenario" ]; then
            (cd "$case" && "$runcil" convert "$file" -o "$out") 2>"$work/report" || {
                cat "$work/report" >&2
                fail "$label: the playbook does not convert as a whole"
            }
            scenario=$out/${file%.yml}.rcl
            as_it_is=yes
        fi
        if [ -e "$case/systems" ]; then
            [ -n "$as_it_is" ] ||
                fail "$label: only a converted playbook can have systems"
            echo "$systems" >"$work/systems"
            while read -r distribution family version major id short; do
                rm -rf "$work/pretend"
                cp -R "$out" "$work/pretend"
                pretend "$work/pretend" "$id" "$short" "$version" "$major"
                with_ansible "$file" "{ansible_distribution: $distribution, ansible_os_family: $family, ansible_distribution_version: '$version', ansible_distribution_major_version: '$major'}"
                compare "$label on $distribution $version" "$work/pretend/${file%.yml}.rcl"
            done <"$work/systems"
        elif [ -e "$case/runs" ]; then
            while read -r variable; do
                with_ansible "$file" "$variable"
                compare "$label with $variable" "$scenario" "--$variable"
                [ -z "$as_it_is" ] ||
                    compare "$label with $variable, not converted" "$playbook" "--$variable"
            done <"$case/runs"
        else
            with_ansible "$file" '{}'
            compare "$label" "$scenario"
            [ -z "$as_it_is" ] || compare "$label, not converted" "$playbook"
        fi
        count=$((count + 1))
    done
done
[ "$count" -gt 0 ] || [ "$checks" -gt 0 ] || fail "no playbook found"
echo "$count playbooks compared"
if [ "$checks" -gt 0 ]; then echo "$checks project comparisons"; fi
