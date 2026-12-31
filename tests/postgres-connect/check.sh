#!/bin/sh
# Run one compiled play on a private cluster. No TCP listener or shared data.
set -eu
program=$1
account=$2
export LC_ALL=C RUNCIL_HISTORY=off
pg=$(mktemp -d /tmp/runcil-grant.XXXXXXXX)
cleanup() {
    if [ -f "$pg/data/postmaster.pid" ]; then
        pg_ctl -D "$pg/data" -m fast -w stop >/dev/null
    fi
    rm -rf "$pg"
}
trap cleanup EXIT
export PGHOST="$pg" PGUSER=postgres PGDATABASE=postgres PGPORT=5432
unset PGSERVICE PGSERVICEFILE PGHOSTADDR PGOPTIONS
initdb -U postgres -D "$pg/data" --auth-local=trust --auth-host=reject --encoding=UTF8 --no-locale >/dev/null
pg_ctl -D "$pg/data" -l "$pg/log" -o "-h '' -k $pg" -w start >/dev/null
sql() {
    psql -XAtqw -v ON_ERROR_STOP=1 "$@"
}
sql <<'SQL'
CREATE DATABASE library;
CREATE DATABASE "Second Site";
CREATE ROLE reader;
CREATE ROLE "Night Crew";
CREATE ROLE other;
GRANT TEMPORARY ON DATABASE library TO reader;
GRANT CREATE ON DATABASE library TO other;
GRANT CONNECT ON DATABASE library TO other WITH GRANT OPTION;
SQL

state() {
    sql <<'SQL'
SELECT d.datname, pg_get_userbyid(a.grantee), a.privilege_type, a.is_grantable
 FROM pg_catalog.pg_database d CROSS JOIN LATERAL aclexplode(d.datacl) a
 WHERE d.datname IN ('library','Second Site') AND a.grantee NOT IN (0,d.datdba)
 ORDER BY 1,2,3,4;
SQL
}

apply() {
    "$program" --catalog "$catalog" --reader "$reader" "$@" >"$pg/run" 2>&1 || {
        cat "$pg/run"
        return 1
    }
    cat "$pg/run"
}

for case_name in main quoted option; do
    case "$case_name" in
        main) catalog=library; reader=reader;;
        quoted) catalog='Second Site'; reader='Night Crew';;
        option) catalog=library; reader=other;;
    esac
    before=$(state)
    apply --dry-run
    if [ "$case_name" = option ]; then
        grep -q '0 operations planned, 0 steps unknown' "$pg/run"
    else
        grep -q '1 operation planned, 0 steps unknown' "$pg/run"
    fi
    test "$(state)" = "$before"
    apply
    after=$(state)
    if [ "$case_name" = option ]; then
        grep -q '0 changed,' "$pg/run"
        test "$after" = "$before"
    else
        grep -q '1 changed,' "$pg/run"
        test "$after" != "$before"
    fi
    apply
    grep -q '0 changed,' "$pg/run"
    test "$(state)" = "$after"
done

state >"$pg/actual"
diff -u - "$pg/actual" <<'EXPECTED'
Second Site|Night Crew|CONNECT|f
library|other|CONNECT|t
library|other|CREATE|f
library|reader|CONNECT|f
library|reader|TEMPORARY|f
EXPECTED

for reader in PUBLIC 'reader,other' missing; do
    if "$program" --catalog library --reader "$reader"; then
        echo "accepted an invalid or unknown grantee" >&2
        exit 1
    fi
    state >"$pg/after"
    diff -u "$pg/actual" "$pg/after"
done

# psql must receive one literal database name, even for punctuation that
# would have meaning in a connection string.
sql <<'SQL'
CREATE DATABASE "db=O'Neil\blue";
SQL
catalog="db=O'Neil\\blue"
reader=reader
apply --dry-run
grep -q '1 operation planned, 0 steps unknown' "$pg/run"
apply
grep -q '1 changed,' "$pg/run"
apply
grep -q '0 changed,' "$pg/run"
sql <<'SQL' >"$pg/special"
SELECT pg_get_userbyid(a.grantee)
 FROM pg_catalog.pg_database d CROSS JOIN LATERAL aclexplode(d.datacl) a
 WHERE d.datname = $q$db=O'Neil\blue$q$ AND a.privilege_type = 'CONNECT'
   AND a.grantee NOT IN (0,d.datdba);
SQL
grep -Fx reader "$pg/special"


# A grant on this database requires the caller's own connection to it.
sql -c "ALTER DATABASE library ALLOW_CONNECTIONS false"
test "$(sql -c "SELECT datallowconn FROM pg_database WHERE datname = 'library'")" = f
for phase in preview apply; do
    set --
    if [ "$phase" = preview ]; then set -- --dry-run; fi
    if "$program" --catalog library --reader "Night Crew" "$@" >"$pg/blocked" 2>&1; then
        echo "accepted a closed database in $phase" >&2
        exit 1
    fi
    grep -q RCL5101 "$pg/blocked" || { cat "$pg/blocked"; exit 1; }
    state >"$pg/after"
    diff -u "$pg/actual" "$pg/after"
done

# Both the grant target and the session database are real. Only the
# session has to allow connections, even for an administrative grant.
sql -c 'CREATE ROLE auditor'
accounts() {
    sql <<'SQL'
SELECT rolname FROM pg_roles WHERE rolname = 'archivist';
SELECT datname, pg_get_userbyid(datdba) FROM pg_database WHERE datname = 'archive';
SELECT pg_get_userbyid(a.grantee), a.privilege_type
 FROM pg_catalog.pg_database d CROSS JOIN LATERAL aclexplode(d.datacl) a
 WHERE d.datname = 'library' AND a.grantee = 'auditor'::regrole;
SQL
}

test -z "$(accounts)"
for phase in preview apply; do
    set --
    if [ "$phase" = preview ]; then set -- --dry-run; fi
    if "$account" --catalog library "$@" >"$pg/blocked" 2>&1; then
        echo "managed accounts through a closed database in $phase" >&2
        exit 1
    fi
    grep -q RCL5101 "$pg/blocked" || { cat "$pg/blocked"; exit 1; }
    test -z "$(accounts)"
done
for phase in preview apply repeat; do
    set --
    if [ "$phase" = preview ]; then set -- --dry-run; fi
    "$account" --catalog 'Second Site' "$@" >"$pg/session" 2>&1 || { cat "$pg/session"; exit 1; }
    if [ "$phase" = preview ]; then
        grep -q '3 operations planned, 0 steps unknown' "$pg/session" || { cat "$pg/session"; exit 1; }
        test -z "$(accounts)"
    else
        if [ "$phase" = repeat ]; then grep -q ', 0 changed,' "$pg/session"; fi
        accounts >"$pg/objects"
        diff -u - "$pg/objects" <<'EXPECTED'
archivist
archive|archivist
auditor|CONNECT
EXPECTED
    fi
done
