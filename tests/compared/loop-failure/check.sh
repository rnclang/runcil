#!/bin/sh
# The last item must run even when the first one fails.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$(dirname "$0")/inputs/." "$work/"
cd "$work"
export ANSIBLE_HOME="$work/ansible" ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off

make_play() {
    cat <<'PLAY'
- hosts: localhost
  connection: local
  gather_facts: false
  tasks:
    - block:
        - name: Process the entire list
          command: >-
            /bin/sh -c 'echo {{ part }} >> {{ out }}/observed; test {{ part }} = second'
          loop: [first, skipped, second]
          loop_control: {loop_var: part}
          when: part != 'skipped'
PLAY
    if [ "$scenario" = policy ]; then
        cat <<'PLAY'
          register: status
          ignore_errors: "{{ tolerate }}"
        - copy: {content: failed, dest: "{{ out }}/status", mode: "0600"}
          when: status is failed
PLAY
    elif [ "$scenario" = rescued ]; then
        cat <<'PLAY'
      rescue:
        - copy: {content: rescued, dest: "{{ out }}/status", mode: "0600"}
PLAY
    fi
    echo '    - copy: {content: continued, dest: "{{ out }}/done", mode: "0600"}'
}

run_play() {
    flag=
    if [ "$engine" = ansible ]; then
        if [ "$phase" = preview ]; then flag=--check; fi
        ansible-playbook -c local -i localhost, $flag "$scenario.yml" \
            -e "{\"tolerate\":$allowed,\"break_loop\":$broken,\"enabled\":$enabled}" -e "out=$out"
    else
        src=$scenario.yml
        if [ "$engine" = converted ]; then src=$scenario/$scenario.rcl; fi
        if [ "$phase" = preview ]; then flag=--dry-run; fi
        set --
        case "$scenario" in
            policy) set -- "--tolerate=$allowed";;
            notify) set -- "--tolerate=$allowed" "--break-loop=$broken";;
            registered) set -- "--enabled=$enabled";;
        esac
        "$runcil" run "$src" --out "$out" $flag "$@"
    fi
}

# Preview must leave every file untouched. Count source tasks and generated
# operations separately. A registered group can also plan a summary file.
preview() {
    test "$code" = 0
    test "$(find "$out" -type f | wc -l)" -eq "$existing"
    case "$scenario" in
        writes) tasks=1; steps=2;;
        grouped) tasks=1; steps=3;;
        registered)
            if [ "$enabled" = true ]; then tasks=2; steps=4; else tasks=1; steps=1; fi;;
        notify) tasks=1; steps=1;;
        *) if [ "$engine" != ansible ]; then grep -Fq '0 steps unknown' log; fi; return 0;;
    esac
    if [ "$engine" = ansible ]; then
        grep -Fq "changed=$tasks " log
    else
        grep -Eq "Dry run: $steps operations? planned, 0 steps unknown" log
    fi
}

compare() {
    case "$scenario" in
        plain|rescued|policy)
            printf 'first\nsecond\n' >>expected
            cmp expected "$out/observed"
            if [ "$scenario" = rescued ]; then
                printf rescued | cmp - "$out/status"
            elif [ "$allowed" = true ]; then
                printf failed | cmp - "$out/status"
            else
                test "$code" -ne 0
                test ! -e "$out/status"
                test ! -e "$out/done"
                if [ "$engine" = ansible ]; then test "$code" = 2; fi
                return 0
            fi
            printf continued | cmp - "$out/done"
            ;;
        writes)
            for name in one two; do printf %s "$name" | cmp - "$out/$name"; done
            if [ "$engine" = ansible ] && [ "$phase" = apply ]; then grep -Fq 'changed=1 ' log; fi
            ;;
        grouped|registered)
            if [ "$enabled" = true ]; then
                printf valid | cmp - "$out/valid/report"
                printf last | cmp - "$out/last/report"
            else
                test ! -e "$out/valid/report"
                test ! -e "$out/last/report"
            fi
            if [ "$scenario" = grouped ]; then
                printf ok | cmp - "$out/handled"
                if [ "$engine" = ansible ]; then grep -Fq 'rescued=1' log; fi
            else
                summary=False-False-True
                if [ "$enabled" = true ]; then
                    summary=True-True-False
                    if [ "$phase" = repeat ]; then summary=True-False-False; fi
                fi
                printf %s "$summary" | cmp - "$out/summary"
            fi
            ;;
        notify)
            echo one >>expected
            if [ "$broken" = true ]; then echo bad >>expected; fi
            echo last >>expected
            cmp expected "$out/log"
            printf continued | cmp - "$out/after"
            if [ "$broken" = true ]; then
                test ! -e "$out/notified"
            else
                printf notified | cmp - "$out/notified"
            fi
            if [ "$broken" = true ] && [ "$allowed" = false ]; then
                printf ok | cmp - "$out/handled"
            else
                test ! -e "$out/handled"
            fi
            ;;
    esac
    test "$code" = 0
    if [ "$phase" = repeat ] && { [ "$scenario" = writes ] || [ "$scenario" = grouped ]; }; then
        if [ "$engine" = ansible ]; then
            grep -Fq 'changed=0 ' log
        else
            grep -Fq ', 0 changed,' log
        fi
    fi
}

exercise() {
    allowed=$1
    broken=$2
    enabled=$3
    for engine in ansible direct converted; do
        out="$work/$scenario-$engine-$allowed-$broken-$enabled"
        mkdir "$out"
        : >expected
        existing=0
        if [ "$scenario" = grouped ] || [ "$scenario" = registered ]; then
            mkdir "$out/valid" "$out/existing" "$out/last"
            printf original >"$out/existing/report"
            existing=1
        fi
        for phase in preview apply repeat; do
            echo "$scenario $engine $phase tolerate=$allowed broken=$broken enabled=$enabled"
            code=0
            run_play >log 2>&1 || code=$?
            if [ "$existing" = 1 ]; then
                test ! -e "$out/absent"
                printf original | cmp - "$out/existing/report"
            fi
            if [ "$phase" = preview ]; then preview; else compare; fi
        done
    done
}

for scenario in plain rescued policy writes grouped registered notify; do
    case "$scenario" in plain|rescued|policy) make_play >"$scenario.yml";; esac
    "$runcil" check "$scenario.yml"
    "$runcil" convert "$scenario.yml" -o "$scenario"
    "$runcil" check "$scenario/$scenario.rcl"
    exercise false true true
    case "$scenario" in
        policy) exercise true true true;;
        registered) exercise false true false;;
        notify)
            exercise true true true
            exercise false false true
            exercise true false true
            ;;
    esac
done

# Read host facts once in the calling play. Include a protected task so
# that both the outer invocation and the repeated file retain no_log.
"$runcil" check host.yml
"$runcil" convert host.yml -o host
"$runcil" check host/host.rcl
for engine in ansible direct converted; do
    out="$work/host-$engine"
    mkdir "$out"
    for phase in preview apply repeat; do
        case "$engine" in
            ansible)
                flag=
                if [ "$phase" = preview ]; then flag=--check; fi
                ansible-playbook -c local -i localhost, $flag host.yml -e "out=$out" >log 2>&1 || { cat log; exit 1; }
                ;;
            *)
                flag=
                if [ "$phase" = preview ]; then flag=--dry-run; fi
                src=host.yml
                if [ "$engine" = converted ]; then src=host/host.rcl; fi
                "$runcil" run "$src" --out "$out" $flag >log 2>&1 || { cat log; exit 1; }
                ;;
        esac
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            test "$(cat "$out/machine")" = "$(uname -n | cut -d. -f1)"
            test "$(cat "$out/family")" = "$(uname -s)"
            test "$(cat "$out/recorded")" = yes
        fi
        if [ "$phase" = repeat ]; then
            if [ "$engine" = ansible ]; then grep -q 'changed=0 ' log
            else grep -q ' 0 changed,' log
            fi
        fi
        echo "host $engine $phase"
    done
done
