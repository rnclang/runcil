#!/bin/sh
# A failed probe can leave a marker only when the effective policy permits it.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export ANSIBLE_HOME="$work/ansible" ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off

make_play() {
    echo '- hosts: localhost'
    echo '  connection: local'
    echo '  gather_facts: false'
    case "$scope" in
        play|override) echo '  ignore_errors: "{{ tolerate }}"' ;;
    esac
    cat <<'PLAY'
  tasks:
    - block:
        - command: /usr/bin/false
          check_mode: false
          register: status
          changed_when: false
PLAY
    case "$scope" in
        task) echo '          ignore_errors: "{{ tolerate }}"' ;;
        block) echo '      ignore_errors: "{{ tolerate }}"' ;;
        override) echo '          ignore_errors: false' ;;
    esac
    cat <<'PLAY'
    - copy: {content: continued, dest: "{{ out }}/marker", mode: "0600"}
      when: status is failed
PLAY
}

run_play() {
    flag=
    case "$engine" in
        ansible)
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, $flag "$scope.yml" \
                -e "{\"tolerate\":$allowed}" -e "out=$out"
            ;;
        *)
            source=$scope.yml
            if [ "$engine" = converted ]; then source=$scope/$scope.rcl; fi
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$source" --out "$out" "--tolerate=$allowed" $flag
            ;;
    esac
}

compare() {
    code=0
    run_play >log 2>&1 || code=$?
    if [ "$allowed" = false ] || [ "$scope" = override ]; then
        test "$code" -ne 0 || return 1
        test ! -e "$out/marker" || return 1
        if [ "$engine" = ansible ]; then
            test "$code" = 2 && grep -q 'failed=1 ' log
        else
            grep -q '1 failed' log
        fi
        return
    fi
    test "$code" = 0 || return 1
    changed=1
    if [ "$phase" = preview ]; then
        test ! -e "$out/marker" || return 1
    else
        test "$(cat "$out/marker")" = continued || return 1
        if [ "$phase" = repeat ]; then changed=0; fi
    fi
    if [ "$engine" = ansible ]; then
        grep -q "changed=$changed .*failed=0 .*ignored=1" log
    elif [ "$phase" = preview ]; then
        grep -q '1 operation planned, 0 steps unknown' log
    else
        grep -q "^Success: .* $changed changed, .* 1 failed" log
    fi
}

for scope in task block play override; do
    make_play >"$scope.yml"
    "$runcil" convert "$scope.yml" -o "$scope"
    for engine in ansible direct converted; do
        for allowed in true false; do
            out="$work/$scope-$engine-$allowed"
            mkdir "$out"
            for phase in preview apply repeat; do
                compare || {
                    echo "$scope $engine $allowed $phase" >&2
                    cat log >&2
                    exit 1
                }
            done
        done
    done
    echo "$scope matched on both paths in preview, apply and repeat"
done
