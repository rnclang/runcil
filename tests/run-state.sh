#!/bin/bash
# Runs the state operations of the prelude on real systems: package,
# package.upgrade, user and user.group in containers with every package
# manager, std/system and std/iptables in containers of the same systems,
# std/postgres and std/mysql with real servers, and service in a
# container with OpenRC and, with SYSTEMD=1, on this machine. The conformance
# cases answer these calls with recorded texts, so only this test notices that
# a tool takes other options or prints something else. After each step the
# system itself is asked what is true.
#
# usage: run-state.sh runcil target
#
# runcil is the command, with RUNCIL_TOOLCHAIN set, and target the build
# target of the containers, such as linux/amd64. DOCKER is the docker command.
# SYSTEMD=1 installs a unit on this machine with sudo and removes it again.
set -euo pipefail
runcil=$1
target=$2
docker=${DOCKER:-docker}
sources=$(cd "$(dirname "$0")/state" && pwd)
work=$(mktemp -d)
prefix=runcil-state-$$
unit=/etc/systemd/system/runcil-state.service

# Image, package manager, and the package with useradd. The images are old
# where a tag for that exists, so that their packages have newer versions. An
# image with a server has the name of its test instead of a package manager.
systems="debian:12.5 apt passwd
debian:13 apt passwd
ubuntu:noble-20240423 apt passwd
rockylinux:8 dnf shadow-utils
rockylinux:9 dnf shadow-utils
fedora:43 dnf shadow-utils
amazonlinux:2 yum shadow-utils
opensuse/leap:15.6 zypper shadow
alpine:3.20.0 apk shadow
alpine:3.22.0 apk shadow
archlinux:base pacman shadow
postgres:13 postgres
postgres:18-alpine postgres
mysql:8.0 mysql
mysql:8.4 mysql
mysql:9 mysql
mariadb:10.6 mysql
mariadb:10.11 mysql
mariadb:11.8 mysql
mariadb:12 mysql"

old_tree=https://archive.archlinux.org/packages/t/tree/tree-2.2.1-1-x86_64.pkg.tar.zst

cleanup() {
    $docker ps -aq --filter "name=^$prefix-" | while read -r id; do
        $docker rm -f "$id" >/dev/null 2>&1 || true
    done
    if [ -n "${SYSTEMD:-}" ] && [ -e "$unit" ]; then
        sudo systemctl disable --now runcil-state >/dev/null 2>&1 || true
        sudo rm -f "$unit" /run/runcil-state.log
        sudo systemctl daemon-reload || true
    fi
    rm -rf "$work"
}
trap cleanup EXIT

for name in package upgrade users service machine postgres mysql; do
    "$runcil" build --target "$target" -o "$work/$name" "$sources/$name.rcl"
done
"$runcil" build --target "$target" -o "$work/account-direct" "$sources/account.yml"
"$runcil" convert "$sources/account.yml" -o "$work/export"
"$runcil" build --target "$target" -o "$work/account-converted" "$work/export/account.rcl"

# The functions below run in a subshell for each system, with these set:
# box, the container, or nothing for this machine; programs, the directory of
# the programs there; tool, the package manager; dir, for the files of the
# test.
fail() {
    # In $(...) the exit ends only the substitution, so want looks at a file.
    : >"$dir/failed"
    echo "FAILED: $1" >&2
    [ ! -s "$dir/err" ] || tail -n 40 "$dir/err" >&2
    exit 1
}
inside() {
    if [ -n "$box" ]; then $docker exec "$box" "$@"; else sudo "$@"; fi
}

prepare_system() {
    inside mkdir /runcil
    case $1 in
        rockylinux:8 | rockylinux:9)
            # Use Rocky's own base URLs over HTTPS. The mirror service can
            # fail even when the packages are available. Keep a copy so an
            # upgrade of rocky-repos cannot switch the second run back.
            inside sh -ec '
                cp -r /etc/yum.repos.d /runcil/repos
                sed -Ei -e "s/^(mirrorlist|metalink)=/#&/" \
                    -e "s|^#baseurl=https?://dl[.]rockylinux[.]org/|baseurl=https://dl.rockylinux.org/|" \
                    /runcil/repos/*.repo
                echo "reposdir=/runcil/repos" >>/etc/dnf/dnf.conf
            '
            ;;
    esac
}

# want TEXT ACTUAL EXPECTED
want() {
    [ ! -e "$dir/failed" ] || exit 1
    [ "$2" = "$3" ] || fail "$1: expected $3, got $2"
}

# step PROGRAM OPTION...: the output of a program as one line of JSON.
step() {
    local program=$1
    shift
    inside "$programs/$program" "$@" >"$dir/out" 2>"$dir/err" ||
        fail "$program $*: the program failed"
    jq -cS . "$dir/out"
}
field() { jq -c ".$1" "$dir/out"; }

# plan PROGRAM OPTION...: what a dry run says it would do.
plan() {
    local program=$1
    shift
    inside "$programs/$program" --dry-run "$@" >"$dir/out" 2>"$dir/err" ||
        fail "$program --dry-run $*: the program failed"
    sed -n 's/^planned [^ ]* //p' "$dir/out" | uniq -c | sed 's/^ *//'
}

# installed NAME: the version, as the package manager writes it, or nothing.
installed() {
    # dpkg-query reads the names in braces, not the shell.
    # shellcheck disable=SC2016
    case $tool in
        apt) inside dpkg-query --show --showformat '${db:Status-Status} ${Version}\n' "$1" 2>/dev/null |
            sed -n 's/^installed //p' ;;
        apk) inside apk info --verbose 2>/dev/null | sed -n "s/^$1-\([0-9].*\)\$/\1/p" ;;
        pacman) inside pacman --query "$1" 2>/dev/null | sed -n "s/^$1 //p" ;;
        *) inside rpm --query --queryformat '%{VERSION}-%{RELEASE}\n' "$1" 2>/dev/null |
            grep -v 'not installed' ;;
    esac || true
}

# The first package with a newer version, as the package manager itself says,
# or nothing.
upgradable() {
    case $tool in
        apt) inside apt list --upgradable 2>/dev/null | sed -n 's|/.*||p' ;;
        dnf) inside dnf --quiet list --upgrades 2>/dev/null |
            sed -n 's/^\([^ ]*\)\.\(x86_64\|noarch\) .*/\1/p' ;;
        yum) inside yum --quiet list updates 2>/dev/null |
            sed -n 's/^\([^ ]*\)\.\(x86_64\|noarch\) .*/\1/p' ;;
        zypper) inside zypper --quiet list-updates 2>/dev/null |
            sed -n 's/^v *| [^|]*| \([^ ]*\) .*/\1/p' ;;
        apk) inside apk version -l '<' 2>/dev/null | sed -n 's/^\(.*\)-[0-9][^ ]*-r[0-9]* .*/\1/p' ;;
    esac | sed -n 1p || true
}

packages() {
    local version name old
    want "a dry run of an installation" "$(plan package --name tree)" "1 package (changed: true)"
    want "after the dry run" "$(installed tree)" ""
    step package --name tree --refresh >/dev/null
    want "an installation" "$(jq -cS . "$dir/out")" '{"changed":true,"installed":["tree"],"removed":[]}'
    version=$(installed tree)
    [ -n "$version" ] || fail "tree is not installed"
    inside tree --version >/dev/null || fail "tree does not run"
    want "a second installation" "$(step package --name tree)" '{"changed":false,"installed":[],"removed":[]}'
    want "latest of a new package" "$(step package --name tree --state latest)" '{"changed":false,"installed":[],"removed":[]}'
    want "a removal" "$(step package --name tree --state absent)" '{"changed":true,"installed":[],"removed":["tree"]}'
    want "after the removal" "$(installed tree)" ""
    want "a dry run of a removal without the package" "$(plan package --name tree --state absent)" ""
    want "a second removal" "$(step package --name tree --state absent)" '{"changed":false,"installed":[],"removed":[]}'
    want "an exact version" "$(step package --name tree --exact "$version")" '{"changed":true,"installed":["tree"],"removed":[]}'
    want "the exact version" "$(installed tree)" "$version"
    want "the exact version again" "$(step package --name tree --exact "$version")" '{"changed":false,"installed":[],"removed":[]}'

    name=$(upgradable)
    if [ -z "$name" ] && [ "$tool" = zypper ]; then
        # The image is up to date, but its repositories keep old versions.
        old=$(inside zypper --quiet search --details --match-exact --type package jq |
            sed -n 's/.*| jq *| package *| *\([^ ]*\) *| x86_64.*/\1/p' | tail -n 1)
        want "an old version of jq" "$(step package --name jq --exact "$old")" '{"changed":true,"installed":["jq"],"removed":[]}'
        name=jq
    fi
    if [ "$tool" = pacman ]; then
        # An upgrade of one package that others need can break them, so this
        # is an old version of one that is alone. The repositories keep none.
        inside pacman --upgrade --noconfirm "$old_tree" >/dev/null
        name=tree
    fi
    if [ -n "$name" ]; then
        old=$(installed "$name")
        want "a dry run of latest for $name" "$(plan package --name "$name" --state latest)" "1 package (changed: true)"
        want "$name after the dry run" "$(installed "$name")" "$old"
        want "latest of $name" "$(step package --name "$name" --state latest >/dev/null && field changed)" true
        [ "$(installed "$name")" != "$old" ] || fail "$name still has the version $old"
        want "latest of $name again" "$(step package --name "$name" --state latest >/dev/null && field changed)" false
        echo "$name: $old became $(installed "$name")"
        : >"$work/upgraded-${box#"$prefix"-}"
    else
        echo "no package has a newer version"
    fi
}

# A package from a repository that the system has and does not use.
repositories() {
    local repository=$1 name=$2
    if inside "$programs/package" --name "$name" >"$dir/out" 2>"$dir/err"; then
        fail "$name is not only in $repository"
    fi
    want "after the installation without $repository" "$(installed "$name")" ""
    want "a dry run with $repository" "$(plan package --name "$name" --repository "$repository")" "1 package (changed: true)"
    want "an installation with $repository" "$(step package --name "$name" --repository "$repository")" "{\"changed\":true,\"installed\":[\"$name\"],\"removed\":[]}"
    want "latest with $repository" "$(step package --name "$name" --repository "$repository" --state latest)" '{"changed":false,"installed":[],"removed":[]}'
    want "a removal" "$(step package --name "$name" --repository "$repository" --state absent)" "{\"changed\":true,\"installed\":[],\"removed\":[\"$name\"]}"
}

# Every package with its version.
versions() {
    case $tool in
        apt) inside dpkg-query --show ;;
        apk) inside apk info --verbose ;;
        pacman) inside pacman --query ;;
        *) inside rpm --query --all ;;
    esac | sort
}

upgrade() {
    local count changed planned before
    before=$(versions)
    planned=$(plan upgrade)
    want "the packages after a dry run of the upgrade" "$(versions)" "$before"
    step upgrade >/dev/null
    count=$(jq '.upgraded | length' "$dir/out")
    changed=$([ "$count" -gt 0 ] && echo true || echo false)
    want "changed of an upgrade of $count packages" "$(field changed)" "$changed"
    want "the dry run of that upgrade" "$planned" "1 package.upgrade (changed: $changed)"
    jq -r '.upgraded[] | "\(.name) \(.version)"' "$dir/out" | sed 's/ [0-9]*:/ /' | while read -r name version; do
        # A kernel or a key can be there in several versions.
        installed "$name" | sed 's/^[0-9]*://' | grep -qxF -- "$version" ||
            fail "$name does not have the version $version"
    done
    want "a second upgrade" "$(step upgrade)" '{"changed":false,"upgraded":[]}'
    echo "package.upgrade changed $count packages"
}

users() {
    local expected
    step package --name "$1" >/dev/null
    expected=$(jq -cS . <<'JSON'
{
  "groups": [true, false, true],
  "created": [true, false],
  "before": "runcil-app:x:1990:1990::/srv/runcil-app:/bin/sh",
  "changed": [true, false],
  "after": "runcil-app:x:1990:1990::/srv/runcil-app:/bin/false",
  "members": [":runcil-app", "runcil-app"],
  "removed": [true, false, true, false, true],
  "left": ["", ""]
}
JSON
    )
    want "a dry run of a new user" "$(plan users)" "$(printf '3 user.group (changed: true)\n4 user (changed: true)')"
    inside getent passwd runcil-app >/dev/null && fail "the dry run made a user"
    want "a user and its groups" "$(step users)" "$expected"
}

# Run only in the disposable containers that have the account tools.
converted_accounts() {
    local backend reference name home mode message program option
    if [ "$tool" = apk ]; then
        inside /bin/busybox adduser -D rcl-reference
        inside mkdir -m 0711 /home/rcl-taken
        inside ln -s /home/missing /home/rcl-link
        inside /bin/busybox adduser -D -H rcl-missing
    else
        inside useradd --create-home rcl-reference
    fi
    reference=$(inside stat -c %a /home/rcl-reference)
    for backend in direct converted; do
        name=rcl-$backend
        home=/home/$name
        program=$programs/account-$backend
        $docker cp --quiet "$work/account-$backend" "$box:$program"
        inside "$program" --no-history --login "$name" --dry-run >"$dir/out" 2>&1
        grep -Fxq 'Created account' "$dir/out" || fail "creation was not predicted"
        inside getent passwd "$name" >/dev/null && fail "the preview created $name"
        inside test ! -e "$home" || fail "the preview made $home"

        inside "$program" --no-history --login "$name" >"$dir/out" 2>&1
        grep -Fxq 'Created account' "$dir/out" || fail "creation was not reported"
        mode=$(inside stat -c '%a %U %G' "$home")
        want "the new home of $name" "$mode" "$reference $name $name"
        inside chmod 0710 "$home"
        inside "$program" --no-history --login "$name" >"$dir/out" 2>&1
        grep -Fq '0 changed,' "$dir/out" || fail "$name changed again"
        grep -Fxq 'Created account' "$dir/out" && fail "the repeat reported creation"
        want "the existing home of $name" "$(inside stat -c %a "$home")" 710

        [ "$tool" = apk ] || continue
        for name in rcl-taken rcl-link rcl-missing '../outside' '-help'; do
            case $name in
                rcl-taken | rcl-link) message="already exists" ;;
                rcl-missing) message="home is missing" ;;
                *) message="ordinary Alpine login name" ;;
            esac
            for option in --dry-run ''; do
                if inside "$program" --no-history "--login=$name" $option >"$dir/out" 2>&1; then
                    fail "expected a refusal for $name"
                fi
                grep -Fq "$message" "$dir/out" || fail "missing diagnostic for $name"
            done
        done
        inside getent passwd rcl-taken >/dev/null && fail "took over a directory"
        inside getent passwd rcl-link >/dev/null && fail "took over a link"
        inside test -L /home/rcl-link || fail "replaced a link"
        inside test ! -e /home/rcl-missing || fail "recreated a missing home"
        want "untouched directory" "$(inside stat -c '%a %u %g' /home/rcl-taken)" '711 0 0'
    done
}

# What service.rcl gives, and what its service writes.
service_output='{"actions":[["enable","start"],[],["disable","stop"],[],["stop"]],"changed":[true,false,true,true,true,false,true,true]}'
service_log="start stop start reload stop start stop"
# Nothing is started in a dry run, so nothing is there to stop either, and a
# reload would start the service.
service_plan="2 service (changed: true)
1 service.restart (changed: true)
2 service.reload (changed: true)"

services() {
    want "a dry run of a service" "$(plan service --name runcil-state)" "$service_plan"
    inside test ! -e /run/runcil-state.log || fail "the dry run started the service"
    want "a service" "$(step service --name runcil-state)" "$service_output"
    want "the actions of the service" "$(inside cat /run/runcil-state.log | paste -sd ' ' -)" "$service_log"
}

# The host name, the time zone and the firewall, in a container that may change
# its own kernel settings and has a network of its own.
machine() {
    local image=$1 expected own zone
    box=$prefix-machine-$(echo "$image" | tr -c 'a-z0-9.\n' '-')
    programs=/runcil
    $docker run --detach --privileged --name "$box" "$image" sleep 3600 >/dev/null
    prepare_system "$image"
    $docker cp --quiet "$work/machine" "$box:/runcil/machine"
    case $image in
        debian* | ubuntu*) inside sh -c 'apt-get -qq update && DEBIAN_FRONTEND=noninteractive apt-get -qq install iptables netbase tzdata' ;;
        rockylinux:8) inside dnf --quiet --assumeyes install iptables tzdata ;;
        rockylinux* | fedora*) inside dnf --quiet --assumeyes install iptables-nft tzdata util-linux ;;
        amazonlinux*) inside yum --quiet --assumeyes install iptables tzdata util-linux ;;
        opensuse*) inside zypper --quiet --non-interactive install iptables timezone ;;
        alpine*) inside apk add --quiet iptables tzdata ;;
        archlinux*) inside pacman --sync --refresh --noconfirm --needed iptables tzdata ;;
    esac >"$dir/out" 2>"$dir/err" || fail "the packages for the test of the machine"
    # Docker puts a file of its own over this one, which nobody can replace.
    inside umount /etc/hostname
    # The rules of another program, which have to stay.
    inside sh -c 'iptables -N other && iptables -A other -j ACCEPT && iptables -A FORWARD -j other'
    own=$(inside sh -c 'uname -n; iptables -S')
    plan machine >/dev/null
    want "the machine after a dry run" "$(inside sh -c 'uname -n; iptables -S')" "$own"
    want "a name, a time zone and rules" "$(step machine)" \
        '{"name":[true,false],"rules":[true,false,true,false,true,true],"zone":[true,false,true]}'
    want "the name of the machine" "$(inside sh -c 'uname -n; cat /etc/hostname' | paste -sd ' ' -)" \
        "runcil-1.example.com runcil-1.example.com"
    zone=$(inside env TZ=Europe/Berlin date +%z)
    want "the time zone" "$(inside date +%z)" "$zone"
    [ "$zone" != +0000 ] || fail "the test does not know the time zone"
    expected=$(cat <<'RULES'
-P INPUT DROP
-P FORWARD ACCEPT
-P OUTPUT ACCEPT
-A FORWARD -j other
-A INPUT -i lo -j ACCEPT
-A INPUT -p tcp -m tcp --dport 22 -j runcil
-A other -j ACCEPT
-A runcil -s 10.0.0.0/8 -m comment --comment "the \"office\" of $c" -j ACCEPT
-N other
-N runcil
RULES
    )
    want "the rules" "$(inside iptables -S | sort)" "$(echo "$expected" | sort)"
    want "the rules of another table" "$(inside iptables -t nat -S PREROUTING)" \
        "$(printf '%s\n' '-P PREROUTING ACCEPT' '-A PREROUTING -p tcp -m tcp --dport 80 -j REDIRECT --to-ports 8080')"
    want "the rules for IPv6" "$(inside ip6tables -S INPUT)" "$(printf '%s\n' '-P INPUT DROP' '-A INPUT -p ipv6-icmp -j ACCEPT')"
    want "the file" "$(inside sed -n '1p;$p' /etc/runcil.rules | paste -sd ' ' -)" "# Two tables. COMMIT"
}

system() {
    local image=$1 shadow=$3
    tool=$2
    programs=/runcil
    box=$prefix-$(echo "$image" | tr -c 'a-z0-9.\n' '-')
    dir=$work/files-$box
    mkdir "$dir"
    machine "$image"
    box=$prefix-$(echo "$image" | tr -c 'a-z0-9.\n' '-')
    $docker run --detach --name "$box" "$image" sleep 3600 >/dev/null
    prepare_system "$image"
    for name in package upgrade users service; do
        $docker cp --quiet "$work/$name" "$box:/runcil/$name"
    done
    packages
    case $image in
        rockylinux:8) repositories powertools ninja-build ;;
        rockylinux:9) repositories crb ninja-build ;;
        amazonlinux:2) repositories amzn2-core-debuginfo tree-debuginfo ;;
    esac
    users "$shadow"
    case $image in
        alpine:* | debian:13) converted_accounts ;;
    esac
    if [ "$tool" = apk ]; then
        inside apk add --quiet openrc
        # OpenRC makes these at boot, and a container does not boot.
        inside sh -c 'cd /run && mkdir -p openrc && cd openrc && touch softlevel &&
            mkdir -p daemons exclusive failed hotplugged inactive scheduled started starting stopping wasinactive'
        $docker cp --quiet "$sources/openrc" "$box:/etc/init.d/runcil-state"
        services
    fi
    upgrade
}

postgres() {
    local expected secrets
    box=$prefix-$(echo "$1" | tr -c 'a-z0-9.\n' '-')
    dir=$work/files-$box
    programs=/runcil
    mkdir "$dir"
    # The server logs every statement, and its log must not have the passwords.
    $docker run --detach --name "$box" --env POSTGRES_PASSWORD=x "$1" \
        -c shared_preload_libraries=pg_stat_statements -c log_statement=all \
        -c log_min_duration_statement=0 >/dev/null
    for _ in $(seq 60); do
        # The server listens on TCP only when its setup is over.
        inside psql -h 127.0.0.1 -U postgres -c 'select 1' >/dev/null 2>&1 && break
        sleep 1
    done
    inside psql -U postgres -qc 'create extension pg_stat_statements'
    inside mkdir /runcil
    $docker cp --quiet "$work/postgres" "$box:/runcil/postgres"
    secrets=(--secret-env first=FIRST --secret-env second=SECOND)
    run() {
        $docker exec --user postgres --env FIRST="geheim-eins'" --env SECOND="geheim zwei \\" \
            "$box" /runcil/postgres "$@" "${secrets[@]}" >"$dir/out" 2>"$dir/err" ||
            fail "postgres $*: the program failed"
    }
    expected=$(jq -cS . <<'JSON'
{
  "roles": [true, false, true],
  "passwords": [true, false, true],
  "databases": [true, false, true],
  "refused": "postgres.database: app-db has the encoding UTF8, and that cannot change",
  "after": ["f|f|5", "postgres|UTF8|C"],
  "removed": [true, false, true, false]
}
JSON
    )
    run --dry-run
    want "the roles after a dry run" "$(inside psql -U postgres -XAtqc "select count(*) from pg_roles where rolname like 'App%'")" 0
    run
    want "a role, a password and a database" "$(jq -cS . "$dir/out")" "$expected"
    $docker logs "$box" >"$dir/log" 2>&1
    # In hexadecimal digits too: 67656865696d.
    want "passwords in the log" "$(grep -c 'geheim\|67656865696d' "$dir/log" || true)" 0
    want "passwords in pg_stat_statements" "$(inside psql -U postgres -XAtqc "select count(*) from pg_stat_statements where query ~ 'geheim|67656865696d'")" 0
}

mysql() {
    local expected socket sql
    box=$prefix-$(echo "$1" | tr -c 'a-z0-9.\n' '-')
    dir=$work/files-$box
    programs=/runcil
    mkdir "$dir"
    # The server logs every statement, and its logs must not have the
    # passwords.
    $docker run --detach --name "$box" --env MYSQL_ROOT_PASSWORD=x "$1" \
        --general-log=1 --slow-query-log=1 --long-query-time=0 --log-output=TABLE \
        --log-bin=log --server-id=1 --performance-schema=ON >/dev/null
    printf '[client]\nuser=root\npassword=x\n' >"$dir/options"
    inside mkdir /runcil
    $docker cp --quiet "$work/mysql" "$box:/runcil/mysql"
    $docker cp --quiet "$dir/options" "$box:/runcil/options"
    # What people turn on for themselves must neither show a password nor
    # change the answers.
    printf '[mysql]\nverbose\ntable\nvertical\nauto-vertical-output\nforce\nsafe-updates\n' |
        cat "$dir/options" - >"$dir/more"
    $docker cp --quiet "$dir/more" "$box:/runcil/more"
    sql() {
        inside sh -c 'c=mysql; command -v mariadb >/dev/null 2>&1 && c=mariadb; exec $c --defaults-extra-file=/runcil/options --default-character-set=utf8mb4 -r -N "$@"' sh -e "$1"
    }
    for _ in $(seq 90); do
        # The server listens on TCP only when its setup is over.
        inside sh -c 'c=mysql; command -v mariadb >/dev/null 2>&1 && c=mariadb; exec $c -h 127.0.0.1 -uroot -px -e "select 1"' >/dev/null 2>&1 && break
        sleep 1
    done
    case $1 in
    mariadb*) socket="create user socket@localhost identified via unix_socket; install soname 'auth_ed25519'; create user kept@localhost identified via ed25519 using password('one') or mysql_native_password using password('two')" ;;
    *) socket="install plugin auth_socket soname 'auth_socket.so'; create user socket@localhost identified with auth_socket; create user kept@localhost identified with sha256_password by 'one'" ;;
    esac
    sql "update performance_schema.setup_consumers set enabled = 'YES' where name like 'events_statements_%'"
    sql "create database my_app; create table my_app.t (a int); $socket"
    run() {
        $docker exec --env FIRST="geheim-eins'\\\"" --env SECOND="geheim пароль" "$box" /runcil/mysql "$@" \
            --options /runcil/more --secret-env first=FIRST --secret-env second=SECOND >"$dir/out" 2>"$dir/err" ||
            fail "mysql $*: the program failed"
    }
    login() {
        inside env MYSQL_PWD="$2" sh -c 'c=mysql; command -v mariadb >/dev/null 2>&1 && c=mariadb; exec $c "$@"' sh "-u$1" -N -e "select 'in'" 2>&1 | tail -1
    }
    expected=$(jq -cS . <<'JSON'
{
  "databases": [true, false, true, false, true, false, true],
  "users": [true, false, true, false, true, false],
  "boss": [true, false, true, false, true, false, true, true, false],
  "passwords": [true, false, true, false],
  "socket": [true, false],
  "kept": true,
  "nobody": true,
  "removed": [true, false, true, false]
}
JSON
    )
    run --dry-run
    want "the accounts after a dry run" "$(sql "select count(*) from mysql.user where user like 'App%' or user = 'boss'")" 0
    run
    want "accounts, passwords and databases" "$(jq -cS . "$dir/out")" "$expected"
    want "passwords in the output" "$(cat "$dir/out" "$dir/err" | grep -c 'geheim\|67656865696d' || true)" 0
    want "the rights" "$(sql "show grants for \`App \`\`x\`\` 'y'\`@localhost" | sed 's/ TO .*//' | sort | tr '\n' ';')" \
        'GRANT SELECT ON `my\_app`.*;GRANT SELECT, DELETE ON `my_app`.`t`;GRANT USAGE ON *.*;'
    want "a login" "$(login "App \`x\` 'y'" "geheim пароль")" in
    want "a login instead of the socket" "$(login socket "geheim-eins'\\\"")" in
    # In hexadecimal digits too: 67656865696d. The texts below do not have the
    # word themselves.
    local word="regexp concat('gehe', 'im|676568', '65696d')"
    want "statements in the logs and the history" "$(sql "select (select count(*) > 0 from mysql.general_log where argument like '%my\\_app%'), (select count(*) > 0 from mysql.slow_log where sql_text like '%my\\_app%'), (select count(*) > 0 from performance_schema.events_statements_history_long where sql_text like '%my\\_app%')" | tr '\t' ' ')" "1 1 1"
    want "passwords in the general log" "$(sql "select count(*) from mysql.general_log where convert(argument using utf8mb4) $word")" 0
    want "passwords in the slow log" "$(sql "select count(*) from mysql.slow_log where convert(sql_text using utf8mb4) $word")" 0
    want "passwords in the history" "$(sql "select count(*) from performance_schema.events_statements_history_long where sql_text $word")" 0
    inside sh -c 'cat /var/lib/mysql/log.0*' >"$dir/binary" || fail "there is no binary log"
    grep -a -q my_app "$dir/binary" || fail "the binary log has no statement"
    want "passwords in the binary log" "$(grep -a -c 'geheim\|67656865696d' "$dir/binary" || true)" 0
}

pids=
while read -r image tool shadow; do
    log=$work/log-$(echo "$image" | tr -c 'a-z0-9.\n' '-')
    if [ "$tool" = postgres ] || [ "$tool" = mysql ]; then
        ("$tool" "$image") </dev/null >"$log" 2>&1 &
    else
        (system "$image" "$tool" "$shadow") </dev/null >"$log" 2>&1 &
    fi
    pids="$pids $!:$image:$log"
done <<<"$systems"

failed=
for entry in $pids; do
    pid=${entry%%:*}
    rest=${entry#*:}
    log=${rest##*:}
    image=${rest%:*}
    if wait "$pid"; then echo "== $image"; else
        echo "== $image: FAILED"
        failed="$failed $image"
    fi
    cat "$log"
done

if [ -n "${SYSTEMD:-}" ]; then
    echo "== systemd of this machine"
    sudo cp "$sources/systemd.service" "$unit"
    sudo systemctl daemon-reload
    (box='' programs=$work dir=$work && services)
    for link in objects merged; do
        echo "== systemd.restart ($link)"
        "$runcil" build --link "$link" --target "$target" -o "$work/restart-$link" "$sources/restart.rcl"
        mkdir "$work/state-$link"
        sudo bash "$sources/check-restart.sh" "$work/restart-$link" "$work/state-$link"
    done
fi

[ -z "$failed" ] || {
    echo "run-state.sh: failed on$failed" >&2
    exit 1
}
# Some images have no newer version of a package on some days.
count=$(find "$work" -name 'upgraded-*' | wc -l)
[ "$count" -ge 5 ] || {
    echo "run-state.sh: only $count systems had a package with a newer version" >&2
    exit 1
}
echo "run-state.sh: the state operations do what they say"
