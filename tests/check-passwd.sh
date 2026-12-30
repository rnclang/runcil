#!/bin/sh
# A failed or ambiguous lookup must stop before any file operation.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir bin home
export HOME_DIR="$work/home"
cat >bin/getent <<'SH'
#!/bin/sh
[ "$#" = 2 ] && [ "$1" = passwd ] && [ "$2" = worker ] || exit 99
case "$REPLY" in
    missing) exit 2 ;;
    short) echo worker:x ;;
    split) printf 'worker:x:33:44::%s:/bin/sh\nextra\n' "$HOME_DIR" ;;
    wrong) echo "other:x:33:44::$HOME_DIR:/bin/sh" ;;
    relative) echo 'worker:x:33:44::home:/bin/sh' ;;
    repeated) echo "worker:x:33:44::$HOME_DIR:/bin/sh"
              echo "worker:x:33:44::$HOME_DIR:/bin/sh" ;;
    found) echo "worker:x:33:44::$HOME_DIR:/bin/sh" ;;
esac
SH
chmod 700 bin/getent
cat >site.yml <<'YAML'
- hosts: all
  gather_facts: false
  connection: local
  tasks:
    - getent: {database: passwd, key: worker}
    - copy:
        dest: "{{ ansible_getent_passwd['worker'][4] }}/marker"
        content: ready
YAML
"$runcil" convert site.yml -o generated
for entry in site.yml generated/site.rcl; do
    "$runcil" build -o program "$entry"
    echo unchanged >home/marker
    for result in missing short split wrong relative repeated; do
        for mode in preview apply; do
            set --
            if [ "$mode" = preview ]; then set -- --dry-run; fi
            if REPLY=$result PATH="$work/bin" ./program "$@" >log 2>&1; then
                echo "accepted $result in $entry ($mode)" >&2
                exit 1
            fi
            grep -Eq 'getent|passwd' log
            test "$(cat home/marker)" = unchanged
        done
    done
    REPLY=found PATH="$work/bin" ./program --dry-run
    test "$(cat home/marker)" = unchanged
    REPLY=found PATH="$work/bin" ./program
    test "$(cat home/marker)" = ready
    REPLY=found PATH="$work/bin" ./program >repeat 2>&1
    grep -F ' 0 changed,' repeat
done
