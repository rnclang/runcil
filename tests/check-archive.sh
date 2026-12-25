#!/usr/bin/env bash
# Run from the repository root with the directory from prepare-archive.sh.
# Only the commands the test programs call are on their PATH.
set -euo pipefail

# A program writes no record of its run into the home directory.
export RUNCIL_HISTORY=off

root=$(cd "${1:?pass the prepared directory}" && pwd)
work=$(mktemp -d "$root/check.XXXXXXXX")
cp examples/hello.rcl fuzz/seeds/{collect-item,layout,servers}.rcl "$work/"
mkdir "$work/releases"
cp examples/releases/*.rcl examples/releases/releases.json "$work/releases/"
cd "$work"
mkdir path
for utility in echo printf cat wc od true false; do
    ln -s "$(type -P "$utility")" "path/$utility"
done
offline() {
    env -i PATH="$work/path" RUNCIL_OFFLINE=1 RUNCIL_CACHE="$work/cache" RUNCIL_HISTORY=off "$@"
}
runcil="$root/bin/runcil"
offline "$runcil" toolchain list | tee parts
grep -Eq '^kit +[^ ]+ +release ' parts
grep -Eq '^pack +[^ ]+ +release ' parts
offline "$runcil" toolchain verify
offline "$runcil" fmt --check hello.rcl
offline "$runcil" check hello.rcl
offline "$runcil" doc --format html -o hello.html hello.rcl
grep -F '<a href="#d-hello_2Ercl">hello.rcl</a>' hello.html
grep -F 'default hidden' hello.html
offline "$runcil" doc hello.rcl >hello.md
grep -Fx '## hello.rcl' hello.md
grep -F '| hidden |' hello.md
offline "$runcil" doc --format=json --show-defaults -o reference.json hello.rcl
grep -F '"defaultSource": "\"world\""' reference.json

# Formatting a misplaced comment must leave both help and the reference intact.
cat >attachment.rcl <<'EOF'
## Example.

params:
## Detached.
  ### Public port.
  port: int = 80
EOF
offline "$runcil" doc --format=json attachment.rcl >before.json
offline "$runcil" fmt attachment.rcl
offline "$runcil" fmt --check attachment.rcl
offline "$runcil" doc --format=json attachment.rcl >after.json
cmp before.json after.json
grep -F '"doc": "# Public port."' after.json
for mode in merged objects; do
    offline "$runcil" build --link "$mode" --no-cache -o attachment attachment.rcl
    ./attachment --help >attachment-help
    grep -F '# Public port.' attachment-help
    if grep -F 'Detached.' attachment-help after.json; then
        exit 1
    fi
done

# Keep exit status separate from both streams. Only the time of a step
# and the run duration may differ between runs.
capture() {
    local name=$1 code=0
    shift
    offline "$@" > "$name.out" 2> "$name.err" || code=$?
    echo "$code" > "$name.status"
    cat "$name.out" "$name.err"
    sed -E 's/ \(([0-9]+\.[0-9]+|[0-9]+m[0-9]+)s\)$//; s/ in ([0-9]+\.[0-9]+|[0-9]+m[0-9]+)s$/ in TIME/' \
        "$name.err" > "$name.log"
}
compare() {
    for suffix in out log status; do
        diff -u "$1.$suffix" "$2.$suffix"
    done
}

capture first "$runcil" run hello.rcl --name World
test "$(cat first.status)" = 0
test "$(cat first.out)" = '"success"'
grep -qx 'Hello, World' first.log
grep -q 'Echo the greeting' first.log
cached=$(find cache/build -name program)
test -x "$cached"

# If a second run attempts to assemble or link anything it must fail.
# Only change the permissions in this disposable copy of the kit.
tools=("$root"/lib/runcil/*/lib/rustlib/*/bin/{llvm-as,rust-lld})
trap 'chmod a+x "${tools[@]}"' EXIT
chmod a-x "${tools[@]}"
capture second "$runcil" run hello.rcl --name World
chmod a+x "${tools[@]}"
trap - EXIT
compare first second

# Build the object-mode program from scratch for an independent comparison.
offline "$runcil" build --link objects --no-cache -o objects hello.rcl
cmp "$cached" objects
offline "$runcil" build --manifest merged.json -o merged hello.rcl
# A build in another directory without the cache gives the same manifest.
mkdir manifest
cp hello.rcl manifest/
(cd manifest && offline "$runcil" build --no-cache --manifest merged.json -o merged hello.rcl)
cmp merged.json manifest/merged.json
cmp merged manifest/merged
grep -F '"verified": true' merged.json
capture objects ./objects --name World
capture merged ./merged --name World
compare first objects
compare objects merged
capture skipped ./merged --name=
test "$(cat skipped.status)" = 0
test "$(cat skipped.out)" = '"skipped"'

# Compact and multiline invocations must both pass the same format check.
cp layout.rcl layout.before
offline "$runcil" fmt --check layout.rcl
offline "$runcil" fmt layout.rcl
offline "$runcil" fmt layout.rcl
cmp layout.before layout.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "layout-$mode" layout.rcl
    capture "layout-$mode" "./layout-$mode" --name Runcil
    test "$(cat "layout-$mode.status")" = 0
    test "$(cat "layout-$mode.out")" = '{"lines":{"first":"Hello, Runcil","second":"Hello, Runcil"}}'
done
compare layout-merged layout-objects

# The ordinary program must render the nested template and ignore the
# deliberate mismatch. An explicit argument skips the failing default.
cat >count.rcl <<'EOF'
param text: string

template describe:
    param num: string
    text: "Result $(render(count, text: num))"

template count:
    param twice: int = parse[int](text) * 2
    param text: string
    values:
        suffix: "$number!"
        number: twice
    text: suffix

test "separate":
    template: count
    input:
        text: "wrong"
    expect: "mismatch"

output: render(describe, text) + render(count, text: "bad", twice: 7)
EOF
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "count-$mode" count.rcl
    capture "count-$mode-ok" "./count-$mode" --text 3
    test "$(cat "count-$mode-ok.status")" = 0
    test "$(cat "count-$mode-ok.out")" = '"Result 6!7!"'
    capture "count-$mode-bad" "./count-$mode" --text invalid
    test "$(cat "count-$mode-bad.status")" = 1
    test ! -s "count-$mode-bad.out"
    grep -Fq 'RCL4006 ConversionFailed at count.rcl:8:24' "count-$mode-bad.log"
    grep -Fq 'count.rcl:5:21: called render here' "count-$mode-bad.log"
    grep -Fq 'count.rcl:21:9: called render here' "count-$mode-bad.log"
    if grep -Fq invalid "count-$mode-bad.log"; then exit 1; fi
done
compare count-merged-ok count-objects-ok
compare count-merged-bad count-objects-bad

# A failing default, a mismatch and errors in the input and expectation all
# reach one report. Neither scenario requires arguments for this command.
mkdir suite
cat >suite/other.rcl <<'EOF'
param required: int

template count:
    param num: string
    text: "$(parse[int](num))"

test "bad input":
    template: count
    input:
        num: render(count, num: "bad")
    expect: "1"

test "mismatch":
    template: count
    input:
        num: "2"
    expect: "1"

test "bad expectation":
    template: count
    input:
        num: "1"
    expect: render(count, num: "bad")

test "equal":
    template: count
    input:
        num: "3"
    expect: "3"

exec ["unreachable"]
EOF
capture suite-first "$runcil" test count.rcl suite suite/other.rcl
test "$(cat suite-first.status)" = 1
test ! -s suite-first.out
grep -Fx 'count.rcl:15:1: test "separate" failed' suite-first.log
grep -Fq 'count.rcl:8:24: RCL4006' suite-first.log
grep -Fx 'suite/other.rcl:7:1: test "bad input" failed' suite-first.log
grep -Fx 'suite/other.rcl:13:1: test "mismatch" failed' suite-first.log
grep -Fx 'suite/other.rcl:19:1: test "bad expectation" failed' suite-first.log
test "$(grep -c 'test .* failed' suite-first.log)" = 4
test "$(grep -c 'RCL4006' suite-first.log)" = 3

# Neither the steps nor the output of a scenario belong in the test program.
trap 'chmod a+x "${tools[@]}"' EXIT
chmod a-x "${tools[@]}"
capture suite-second "$runcil" test --link objects count.rcl suite
printf 'message "extra step"\n' >>suite/other.rcl
capture suite-steps "$runcil" test --link objects count.rcl suite
chmod a+x "${tools[@]}"
trap - EXIT
compare suite-first suite-second
compare suite-first suite-steps
capture suite-merged "$runcil" test --link=merged --no-cache count.rcl suite
compare suite-first suite-merged

# Whole-line fragment insertion keeps indentation and removes empty lists.
cat >fragments.rcl <<'EOF'
template page:
    param lines: list[string]
    text: f|
        first
          $[lines]
        last

test "populated":
    template: page
    input:
        lines: ["a", "b"]
    expect: "first\n  a\n  b\nlast\n"

test "empty":
    template: page
    input:
        lines: []
    expect: "first\nlast\n"

output: render(page, ["a", "b"])
EOF
capture fragments-test "$runcil" test fragments.rcl
test "$(cat fragments-test.status)" = 0
test ! -s fragments-test.out
capture fragments-run "$runcil" run fragments.rcl
test "$(cat fragments-run.status)" = 0
grep -Fx '"first\n  a\n  b\nlast\n"' fragments-run.out
capture fragments-build "$runcil" build --link objects -o fragments-program fragments.rcl
test "$(cat fragments-build.status)" = 0
./fragments-program > fragments-program.out
cmp fragments-run.out fragments-program.out

# Collect evaluates its source once, uses the enclosing frame, and keeps
# list and map traversal order in both link modes.
cat >collect.rcl <<'EOF'
values:
    source: [1, 2, 3]
    offset: 4
output: collect
    each: i, x in source
    when: x != 2
    item: x + offset
EOF
cat >collect-map.rcl <<'EOF'
param entries: map[int]
output: collect
    each: key, value in entries
    item: "$key$value"
EOF
printf '{"entries":{}}\n' >empty-map.json
cat >collect-duplicate.rcl <<'EOF'
output: collect
    each: x in ["a", "a"]
    key: x
    item: x
EOF
for mode in merged objects; do
    for source in collect collect-map collect-item collect-duplicate; do
        offline "$runcil" build --link "$mode" -o "$source-$mode" "$source.rcl"
    done
    capture "collect-$mode" "./collect-$mode"
    test "$(cat "collect-$mode.status")" = 0
    test "$(cat "collect-$mode.out")" = '[5,7]'
    capture "collect-map-$mode" "./collect-map-$mode" --entries b=1 --entries a=2
    test "$(cat "collect-map-$mode.status")" = 0
    test "$(cat "collect-map-$mode.out")" = '["a2","b1"]'
    capture "records-$mode" "./collect-item-$mode" --entries b=2 --entries c=0 --entries a=1
    test "$(cat "records-$mode.status")" = 0
    test "$(cat "records-$mode.out")" = '{"a":{"index":0,"endpoint":"a:2"},"b":{"index":1,"endpoint":"b:3"}}'
    capture "empty-list-$mode" "./collect-map-$mode" --args-file empty-map.json
    test "$(cat "empty-list-$mode.status")" = 0
    test "$(cat "empty-list-$mode.out")" = '[]'
    capture "empty-map-$mode" "./collect-item-$mode" --args-file empty-map.json
    test "$(cat "empty-map-$mode.status")" = 0
    test "$(cat "empty-map-$mode.out")" = '{}'
    capture "collect-duplicate-$mode" "./collect-duplicate-$mode"
    test "$(cat "collect-duplicate-$mode.status")" = 1
    test ! -s "collect-duplicate-$mode.out"
    grep -Fq 'RCL4007 DuplicateKey at collect-duplicate.rcl:1:9' "collect-duplicate-$mode.log"
done
for source in collect collect-map records empty-list empty-map collect-duplicate; do
    compare "$source-merged" "$source-objects"
done

# The arguments that an inventory gives one host: the groups in the order of
# their names, then the host. A run on the host takes them as a file.
mkdir hosts
cat >hosts/site.rcl <<'EOF'
param workers: int
param zone: string = "none"
param release: string
param self: Host

output: "$(self.name) $workers $zone $release"
EOF
cat >hosts/hosts.yaml <<'EOF'
hosts:
  web1: {groups: [web, all], vars: {workers: 8, other: 1}}
  web2: {address: 10.0.0.2, groups: [web, all]}
  bad: {vars: {workers: "8"}}
groups:
  all: {vars: {workers: 1, zone: a}}
  web: {vars: {workers: 4, zone: b}}
EOF
args=(inventory args --inventory hosts/hosts.yaml)
for host in web1:8 web2:4; do
    name=${host%:*}
    capture "args-$name" "$runcil" "${args[@]}" --host "$name" hosts/site.rcl
    test "$(cat "args-$name.status")" = 0
    grep -Fxq "runcil: $name: no value for release, which the scenario requires: a run has to get it in another way" "args-$name.log"
    capture "run-$name" "$runcil" run hosts/site.rcl --args-file "args-$name.out" --release 1.2
    test "$(cat "run-$name.out")" = "\"$name ${host#*:} b 1.2\""
done
capture args-json "$runcil" "${args[@]}" --host web1 --format json hosts/site.rcl
cp args-json.out args.json
capture run-json "$runcil" run hosts/site.rcl --args-file args.json --release 1.2
compare run-web1 run-json
capture args-bad "$runcil" "${args[@]}" --host bad hosts/site.rcl
test "$(cat args-bad.status)" = 1
grep -Fxq 'runcil: hosts/hosts.yaml: bad: RCL6103 /workers: expected int, found String' args-bad.log
capture args-none "$runcil" "${args[@]}" --host web hosts/site.rcl
test "$(cat args-none.status)" = 2
grep -Fxq 'runcil: hosts/hosts.yaml: the inventory has no host web' args-none.log

# Read a later binding through a nested record and use it in a collection.
cat >inventory.rcl <<'EOF'
param env: string
values:
    server:
        name: host
        port: 8080
    host: "web-$env"

output:
    endpoint: "$(server.name):$(server.port)"
    nodes: collect
        each: i, alias in [server.name, env]
        item:
            index: i
            host: alias
    summary:
        count: 2
        ok: true

EOF
cat >ports.rcl <<'EOF'
param key: string

output: map[map[int]] =
    "$key":
        "http": 80
        "https": 443

EOF
cat >typed-map.rcl <<'EOF'
param env: string
values:
    ports: map[map[int]]:
        "$alias":
            "$prefix": 80
            "https-$env": 443
            "$(service.name)": admin
    alias: "web"
    prefix: "http"
    service: name: "admin"
    admin: 8443
output: ports
EOF
cat >same-key.rcl <<'EOF'
param first: string
param second: string

values:
    labels: map[string]:
        "$first": "1"
        "$second": "2"

output: labels
EOF
cat >literal-key-collision.rcl <<'EOF'
param key: string
output: map[string] =
    key: "literal"
    "$key": "computed"
EOF
for mode in merged objects; do
    for source in inventory ports typed-map same-key literal-key-collision; do
        offline "$runcil" build --link "$mode" -o "$source-$mode" "$source.rcl"
    done
    capture "inventory-$mode" "./inventory-$mode" --env prod
    test "$(cat "inventory-$mode.status")" = 0
    test "$(cat "inventory-$mode.out")" = '{"endpoint":"web-prod:8080","nodes":[{"index":0,"host":"web-prod"},{"index":1,"host":"prod"}],"summary":{"count":2,"ok":true}}'
    capture "ports-$mode" "./ports-$mode" --key web
    test "$(cat "ports-$mode.status")" = 0
    test "$(cat "ports-$mode.out")" = '{"web":{"http":80,"https":443}}'
    capture "typed-map-$mode" "./typed-map-$mode" --env prod
    test "$(cat "typed-map-$mode.status")" = 0
    test "$(cat "typed-map-$mode.out")" = '{"web":{"admin":8443,"http":80,"https-prod":443}}'
    capture "same-key-$mode" "./same-key-$mode" --first a --second a
    test "$(cat "same-key-$mode.status")" = 1
    test ! -s "same-key-$mode.out"
    grep -Fq 'RCL4007 DuplicateKey at same-key.rcl:7:9' "same-key-$mode.log"
    capture "literal-key-ok-$mode" "./literal-key-collision-$mode" --key other
    test "$(cat "literal-key-ok-$mode.status")" = 0
    test "$(cat "literal-key-ok-$mode.out")" = '{"key":"literal","other":"computed"}'
    capture "literal-key-duplicate-$mode" "./literal-key-collision-$mode" --key key
    test "$(cat "literal-key-duplicate-$mode.status")" = 1
    test ! -s "literal-key-duplicate-$mode.out"
    grep -Fq 'RCL4007 DuplicateKey at literal-key-collision.rcl:4:5' "literal-key-duplicate-$mode.log"
done
for source in inventory ports typed-map same-key literal-key-ok literal-key-duplicate; do
    compare "$source-merged" "$source-objects"
done

# Compare nested records and maps by field name and distinguish absence from null.
cat >equality.rcl <<'EOF'
type A:
    label: string
    note?: string?
    counts: map[int]
type B:
    counts: map[int]
    note?: string?
    label: string

param x: A
param y: B
output:
    record: x == y
    nested: [x] == [y]
    distinct: x != y
    maps: x.counts == y.counts
    missing: [x.note is missing, y.note is missing]
EOF
printf '%s\n' '{"x":{"label":"dev","counts":{"b":2,"a":1}},"y":{"counts":{"a":1,"b":2},"label":"dev"}}' > eq-same.json
printf '%s\n' '{"x":{"label":"dev","counts":{"b":2,"a":1}},"y":{"counts":{"a":1,"b":2},"label":"dev","note":null}}' > eq-missing.json
printf '%s\n' '{"x":{"label":"dev","counts":{"b":2,"a":1},"note":null},"y":{"counts":{"a":1,"b":2},"label":"dev","note":null}}' > eq-null.json
printf '%s\n' '{"x":{"label":"dev","counts":{"b":2,"a":1}},"y":{"counts":{"a":1,"b":9},"label":"dev"}}' > eq-map.json
printf '%s\n' '{"x":{"label":"dev","counts":{"b":2,"a":1}},"y":{"counts":{"a":1,"b":2},"label":"other"}}' > eq-label.json
offline "$runcil" fmt --check equality.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "equality-$mode" equality.rcl
    capture "equality-same-$mode" "./equality-$mode" --args-file eq-same.json
    test "$(cat "equality-same-$mode.status")" = 0
    test "$(cat "equality-same-$mode.out")" = '{"record":true,"nested":true,"distinct":false,"maps":true,"missing":[true,true]}'
    capture "equality-missing-$mode" "./equality-$mode" --args-file eq-missing.json
    test "$(cat "equality-missing-$mode.status")" = 0
    test "$(cat "equality-missing-$mode.out")" = '{"record":false,"nested":false,"distinct":true,"maps":true,"missing":[true,false]}'
    capture "equality-null-$mode" "./equality-$mode" --args-file eq-null.json
    test "$(cat "equality-null-$mode.status")" = 0
    test "$(cat "equality-null-$mode.out")" = '{"record":true,"nested":true,"distinct":false,"maps":true,"missing":[false,false]}'
    capture "equality-map-$mode" "./equality-$mode" --args-file eq-map.json
    test "$(cat "equality-map-$mode.status")" = 0
    test "$(cat "equality-map-$mode.out")" = '{"record":false,"nested":false,"distinct":true,"maps":false,"missing":[true,true]}'
    capture "equality-label-$mode" "./equality-$mode" --args-file eq-label.json
    test "$(cat "equality-label-$mode.status")" = 0
    test "$(cat "equality-label-$mode.out")" = '{"record":false,"nested":false,"distinct":true,"maps":true,"missing":[true,true]}'
done
for result in same missing null map label; do
    compare "equality-$result-merged" "equality-$result-objects"
done

# Different field orders must keep the original evaluation order.
cat >order.rcl <<'EOF'
param first: string
param second: string
output:
    - a: 1
      b: 2
    - b: parse[int](first)
      a: parse[int](second)
EOF
cat >map-list.rcl <<'EOF'
values:
    store: map[list[map[int]]]:
        "ports":
            - "$key": 1
              "static": 2
            - "other": 3
    key: "web"
output: store
EOF
offline "$runcil" fmt servers.rcl
offline "$runcil" fmt --check servers.rcl
for mode in merged objects; do
    for source in servers order map-list; do
        offline "$runcil" build --link "$mode" -o "$source-$mode" "$source.rcl"
    done
    capture "servers-$mode" "./servers-$mode" --env dev
    test "$(cat "servers-$mode.status")" = 0
    test "$(cat "servers-$mode.out")" = '{"servers":[{"name":"web-dev","info":{"port":80,"enabled":true}},{"name":"db-dev","info":{"port":443,"enabled":false}}],"urls":["web-dev:80","db-dev:443"],"notes":["hello","ok"]}'
    capture "map-list-$mode" "./map-list-$mode"
    test "$(cat "map-list-$mode.status")" = 0
    test "$(cat "map-list-$mode.out")" = '{"ports":[{"static":2,"web":1},{"other":3}]}'
    capture "order-$mode" "./order-$mode" --first 5 --second 4
    test "$(cat "order-$mode.status")" = 0
    test "$(cat "order-$mode.out")" = '[{"a":1,"b":2},{"a":4,"b":5}]'
    capture "order-error-$mode" "./order-$mode" --first bad --second bad
    test "$(cat "order-error-$mode.status")" = 1
    test ! -s "order-error-$mode.out"
    grep -Fq 'RCL4006 ConversionFailed at order.rcl:6:10' "order-error-$mode.log"
done
for source in servers map-list order order-error; do
    compare "$source-merged" "$source-objects"
done

# A nested map key reads a later binding through a nullable collect item.
cat >nested.rcl <<'EOF'
type Node:
    id: int
    weights: map[int]

type Cluster:
    nodes: list[Node?]
    active: Node

values:
    config: Cluster:
        nodes: collect
            each: i in [1, 2]
            item:
                id: i
                weights:
                    "$key": i
        active:
            id: 8
            weights:
                "$key": 3
    key: "port"
output: config
EOF
offline "$runcil" fmt --check nested.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "nested-$mode" nested.rcl
    capture "nested-keys-$mode" "./nested-$mode"
    test "$(cat "nested-keys-$mode.status")" = 0
    test "$(cat "nested-keys-$mode.out")" = '{"nodes":[{"id":1,"weights":{"port":1}},{"id":2,"weights":{"port":2}}],"active":{"id":8,"weights":{"port":3}}}'
done
for result in keys; do
    compare "nested-$result-merged" "nested-$result-objects"
done

# Interpolated keys at each map level read string parameters.
cat >dotted.rcl <<'EOF'
param env: string
param role: string

values:
    config:
        web.name: "api-$env"
        web.port: 443
        build.label.tag: "edge"
        "name.with.dots": 42
    groups: map[map[string]]:
        "$env":
            "$role": config.web.name

output:
    endpoint: "$(config.web.name):$(config.web.port)"
    groups: groups
    config: config
EOF
for mode in merged objects; do
    if test "$mode" = objects; then
        offline "$runcil" fmt dotted.rcl
        offline "$runcil" fmt --check dotted.rcl
    fi
    offline "$runcil" build --link "$mode" -o "dotted-$mode" dotted.rcl
    capture "dotted-$mode" "./dotted-$mode" --env dev --role api
    test "$(cat "dotted-$mode.status")" = 0
    test "$(cat "dotted-$mode.out")" = '{"endpoint":"api-dev:443","groups":{"dev":{"api":"api-dev"}},"config":{"web":{"name":"api-dev","port":443},"build":{"label":{"tag":"edge"}},"name.with.dots":42}}'
done
compare dotted-merged dotted-objects

# Inherited arguments run per invocation. A primary argument can replace
# a default without evaluating it, even when it would fail at run time.
cat >defaults.rcl <<'EOF'
param who: string

defaults for exec:
    cmd: collect
        each: part in ["echo", who]
        item: part
    readOnly: true

exec as inherited
exec ["echo", "override"] as custom
exec as again

output: [inherited.text, custom.text, again.text]
EOF
cat >explicit.rcl <<'EOF'
param text: string

defaults for exec: cmd: ["echo", "$(parse[int](text))"]

exec ["echo", "chosen"] as explicit
output: explicit.text
EOF
for mode in merged objects; do
    for source in defaults explicit; do
        offline "$runcil" build --link "$mode" -o "$source-$mode" "$source.rcl"
    done
    capture "defaults-$mode" "./defaults-$mode" --who hello
    test "$(cat "defaults-$mode.status")" = 0
    test "$(cat "defaults-$mode.out")" = '["hello","override","hello"]'
    capture "explicit-$mode" "./explicit-$mode" --text bad
    test "$(cat "explicit-$mode.status")" = 0
    test "$(cat "explicit-$mode.out")" = '"chosen"'
done
compare defaults-merged defaults-objects
compare explicit-merged explicit-objects

# A match evaluates one subject and one arm. The failing conversion must
# run only when both the outer and inner cases select it. The collect
# checks that each callback sees the caller's frame and record layout.
cat >choices.rcl <<'EOF'
param system: string
param text: string
param n: int

output:
    family: match system
        "debian", "ubuntu": "apt"
        "fedora": "dnf"
    value: match n
        -1, 0: 0
        else: match text
            "skip": 1
            else: parse[int](text)
    ports: collect
        each: i, name in ["web", "db"]
        item: match name
            "web":
                name: name
                port: 80
            else:
                port: 5000 + i
                name: name
    enabled: match n == 0
        true: "yes"
        false: "no"
EOF
offline "$runcil" fmt --check choices.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "choices-$mode" choices.rcl
    capture "choices-$mode" "./choices-$mode" --system ubuntu --n 0 --text bad
    test "$(cat "choices-$mode.status")" = 0
    test "$(cat "choices-$mode.out")" = '{"family":"apt","value":0,"ports":[{"name":"web","port":80},{"name":"db","port":5001}],"enabled":"yes"}'
    capture "skip-$mode" "./choices-$mode" --system fedora --n 1 --text skip
    test "$(cat "skip-$mode.status")" = 0
    test "$(cat "skip-$mode.out")" = '{"family":"dnf","value":1,"ports":[{"name":"web","port":80},{"name":"db","port":5001}],"enabled":"no"}'
    capture "convert-$mode" "./choices-$mode" --system fedora --n 1 --text 42
    test "$(cat "convert-$mode.status")" = 0
    test "$(cat "convert-$mode.out")" = '{"family":"dnf","value":42,"ports":[{"name":"web","port":80},{"name":"db","port":5001}],"enabled":"no"}'
    capture "unmatched-$mode" "./choices-$mode" --system unknown --n 1 --text bad
    test "$(cat "unmatched-$mode.status")" = 1
    test ! -s "unmatched-$mode.out"
    grep -F 'RCL4010 NoMatchingCase at choices.rcl:6:19' "unmatched-$mode.err" >/dev/null
    grep -F 'no case matches system = "unknown"' "unmatched-$mode.err" >/dev/null
    capture "failed-$mode" "./choices-$mode" --system fedora --n 1 --text bad
    test "$(cat "failed-$mode.status")" = 1
    grep -F 'RCL4006 ConversionFailed at choices.rcl:13:19' "failed-$mode.err" >/dev/null
done
for result in choices skip convert unmatched failed; do
    compare "$result-merged" "$result-objects"
done

# An explicit null stays in args. A missing input only gains a default in params.
cat >nullable.rcl <<'EOF'
param name: string? = null
param count: int = 0
param ports: list[int?] = [80, null]

output:
    input: args
    name: name
    empty: name == null
    ready: null != name
    first: [null, count]
    last: [count, null]
    ports: ports
    selected: match count
        0: null
        else: count
EOF
printf '%s\n' '{"name":null,"count":1,"ports":[null,443]}' >null-input.json
offline "$runcil" fmt --check nullable.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "nullable-$mode" nullable.rcl
    capture "nullable-absent-$mode" "./nullable-$mode"
    test "$(cat "nullable-absent-$mode.status")" = 0
    test "$(cat "nullable-absent-$mode.out")" = '{"input":{},"name":null,"empty":true,"ready":false,"first":[null,0],"last":[0,null],"ports":[80,null],"selected":null}'
    capture "nullable-value-$mode" "./nullable-$mode" --name test --count 10
    test "$(cat "nullable-value-$mode.status")" = 0
    test "$(cat "nullable-value-$mode.out")" = '{"input":{"name":"test","count":10},"name":"test","empty":false,"ready":true,"first":[null,10],"last":[10,null],"ports":[80,null],"selected":10}'
    capture "nullable-explicit-$mode" "./nullable-$mode" --args-file null-input.json
    test "$(cat "nullable-explicit-$mode.status")" = 0
    test "$(cat "nullable-explicit-$mode.out")" = '{"input":{"name":null,"count":1,"ports":[null,443]},"name":null,"empty":true,"ready":false,"first":[null,1],"last":[1,null],"ports":[null,443],"selected":1}'
done
for result in nullable-absent nullable-value nullable-explicit; do
    compare "$result-merged" "$result-objects"
done

# Integer operators preserve their source positions, including on failure.
cat >arithmetic.rcl <<'EOF'
param a: int
param b: int
param left: string = "alpha"
param right: string = "beta"

output:
    difference: a - b
    quotient: a / b
    remainder: a % b
    negative: -a
    ordered: [a < b, a <= b, a > b, a >= b]
    before: left < right
    minimum: -9223372036854775808
EOF
offline "$runcil" fmt --check arithmetic.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "arithmetic-$mode" arithmetic.rcl
    capture "arithmetic-signed-$mode" "./arithmetic-$mode" --a=-7 --b 3
    test "$(cat "arithmetic-signed-$mode.status")" = 0
    test "$(cat "arithmetic-signed-$mode.out")" = '{"difference":-10,"quotient":-2,"remainder":-1,"negative":7,"ordered":[true,true,false,false],"before":true,"minimum":-9223372036854775808}'
    capture "arithmetic-equal-$mode" "./arithmetic-$mode" --a 3 --b 3 --left beta --right alpha
    test "$(cat "arithmetic-equal-$mode.status")" = 0
    test "$(cat "arithmetic-equal-$mode.out")" = '{"difference":0,"quotient":1,"remainder":0,"negative":-3,"ordered":[false,true,false,true],"before":false,"minimum":-9223372036854775808}'
    capture "arithmetic-zero-$mode" "./arithmetic-$mode" --a 7 --b 0
    test "$(cat "arithmetic-zero-$mode.status")" = 1
    test ! -s "arithmetic-zero-$mode.out"
    grep -F 'RCL4002 DivisionByZero at arithmetic.rcl:8:17' "arithmetic-zero-$mode.err" >/dev/null
    capture "arithmetic-subtract-$mode" "./arithmetic-$mode" --a 9223372036854775807 --b=-1
    test "$(cat "arithmetic-subtract-$mode.status")" = 1
    test ! -s "arithmetic-subtract-$mode.out"
    grep -F 'RCL4001 IntegerOverflow at arithmetic.rcl:7:19' "arithmetic-subtract-$mode.err" >/dev/null
    capture "arithmetic-divide-$mode" "./arithmetic-$mode" --a=-9223372036854775808 --b=-1
    test "$(cat "arithmetic-divide-$mode.status")" = 1
    test ! -s "arithmetic-divide-$mode.out"
    grep -F 'RCL4001 IntegerOverflow at arithmetic.rcl:8:17' "arithmetic-divide-$mode.err" >/dev/null
    capture "arithmetic-negate-$mode" "./arithmetic-$mode" --a=-9223372036854775808 --b=-2
    test "$(cat "arithmetic-negate-$mode.status")" = 1
    test ! -s "arithmetic-negate-$mode.out"
    grep -F 'RCL4001 IntegerOverflow at arithmetic.rcl:10:15' "arithmetic-negate-$mode.err" >/dev/null
done
for result in signed equal zero subtract divide negate; do
    compare "arithmetic-$result-merged" "arithmetic-$result-objects"
done

# Only the selected branch of a conditional may evaluate a conversion.
cat >choose.rcl <<'EOF'
param mode: string
param raw: string

output:
    value: parse[int](raw) if mode == "read" else 0 if mode == "skip" else 1
    optional: null if mode == "skip" else raw
    constant: 7 if true else 1 / 0
EOF
offline "$runcil" fmt --check choose.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "choose-$mode" choose.rcl
    capture "choose-skip-$mode" "./choose-$mode" --mode skip --raw bad
    test "$(cat "choose-skip-$mode.status")" = 0
    test "$(cat "choose-skip-$mode.out")" = '{"value":0,"optional":null,"constant":7}'
    capture "choose-read-$mode" "./choose-$mode" --mode read --raw 42
    test "$(cat "choose-read-$mode.status")" = 0
    test "$(cat "choose-read-$mode.out")" = '{"value":42,"optional":"42","constant":7}'
    capture "choose-other-$mode" "./choose-$mode" --mode other --raw bad
    test "$(cat "choose-other-$mode.status")" = 0
    test "$(cat "choose-other-$mode.out")" = '{"value":1,"optional":"bad","constant":7}'
    capture "choose-invalid-$mode" "./choose-$mode" --mode read --raw bad
    test "$(cat "choose-invalid-$mode.status")" = 1
    test ! -s "choose-invalid-$mode.out"
    grep -F 'RCL4006 ConversionFailed at choose.rcl:5:12' "choose-invalid-$mode.err" >/dev/null
done
for result in skip read other invalid; do
    compare "choose-$result-merged" "choose-$result-objects"
done

# Template values use collect in the same child-frame ABI as scenario values.
cat >collect-template.rcl <<'EOF'
template servers:
    param names: list[string]
    values:
        lines: collect
            each: name in names
            item: "server $name"
    text: f|
        $[lines]

test "servers":
    template: servers
    input:
        names: ["a", "b"]
    expect: "server a\nserver b\n"

output: render(servers, ["a", "b"])
EOF
capture collect-template-test "$runcil" test collect-template.rcl
test "$(cat collect-template-test.status)" = 0
test ! -s collect-template-test.out
capture collect-template-run "$runcil" run collect-template.rcl
test "$(cat collect-template-run.status)" = 0
test "$(cat collect-template-run.out)" = '"server a\nserver b\n"'

# Check dynamic formats at the function and preserve a missing first match.
cat >patterns.rcl <<'EOF'
param text: string = "api-42 db-7"
param pattern: string = "[0-9]+"
param left: string = "1.02"
param right: string = "1.2.0"

output:
    has: text |> regex.matches(pattern)
    first: regex.find(text, pattern) ?? []
    matches: regex.findAll(text, pattern)
    replaced: regex.replace(replacement: "#", pattern: pattern, text: text)
    parts: regex.split(text, pattern)
    literal: regex.matches(text, regex.escape("api-42"))
    version: [version.lt(left, right), version.le(left, right), version.eq(left, right), version.ge(left, right), version.gt(left, right)]
EOF
offline "$runcil" fmt --check patterns.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "patterns-$mode" patterns.rcl
    capture "patterns-normal-$mode" "./patterns-$mode"
    test "$(cat "patterns-normal-$mode.status")" = 0
    test "$(cat "patterns-normal-$mode.out")" = '{"has":true,"first":["42"],"matches":[["42"],["7"]],"replaced":"api-# db-#","parts":["api-"," db-",""],"literal":true,"version":[false,true,true,true,false]}'
    capture "patterns-missing-$mode" "./patterns-$mode" --pattern z --left 1.0
    test "$(cat "patterns-missing-$mode.status")" = 0
    test "$(cat "patterns-missing-$mode.out")" = '{"has":false,"first":[],"matches":[],"replaced":"api-42 db-7","parts":["api-42 db-7"],"literal":true,"version":[true,true,false,false,false]}'
    capture "patterns-invalid-$mode" "./patterns-$mode" --pattern '('
    test "$(cat "patterns-invalid-$mode.status")" = 1
    test ! -s "patterns-invalid-$mode.out"
    grep -F 'RCL4011 InvalidComputedPattern at patterns.rcl:7:18' "patterns-invalid-$mode.err" >/dev/null
    capture "patterns-version-$mode" "./patterns-$mode" --right nope
    test "$(cat "patterns-version-$mode.status")" = 1
    test ! -s "patterns-version-$mode.out"
    grep -F 'RCL4005 InvalidArgument at patterns.rcl:13:15' "patterns-version-$mode.err" >/dev/null
    capture "patterns-large-$mode" "./patterns-$mode" --left 9999999999999999999999999.1
    test "$(cat "patterns-large-$mode.status")" = 0
    test "$(cat "patterns-large-$mode.out")" = '{"has":true,"first":["42"],"matches":[["42"],["7"]],"replaced":"api-# db-#","parts":["api-"," db-",""],"literal":true,"version":[false,false,false,true,true]}'
done
for result in normal missing invalid version large; do
    compare "patterns-$result-merged" "patterns-$result-objects"
done

# Evaluate eager arguments in source order and bind them by contract name.
cat >standard.rcl <<'EOF'
param text: string = "Cat,dog"
param sep: string = ","
param needle: string = "Cat"
param data: string = "4869"
param n: float = 2.5

output:
    order: join(separator: hex.encode(hex.decode(data)), items: split(text, sep))
    mixed: text |> lower |> split(sep) |> join(" ")
    upper: upper(text)
    lines: lines("web\ndb\n")
    changed: replace(new: "web", old: needle, text: text)
    checks: [startsWith(text, needle), endsWith(text, "dog"), contains(text, sep)]
    quotes: [quote.rcl(text), quote.sh(text)]
    escaped: [escape.html("<&"), escape.xml("<&"), escape.url("a b")]
    encoded: data |> hex.decode |> base64.encode
    back: "SGk=" |> base64.decode |> hex.encode
    rounded: [floor(n), ceil(n), round(n), round(2)]
EOF
offline "$runcil" fmt --check standard.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "standard-$mode" standard.rcl
    capture "standard-normal-$mode" "./standard-$mode"
    test "$(cat "standard-normal-$mode.status")" = 0
    test "$(cat "standard-normal-$mode.out")" = '{"order":"Cat4869dog","mixed":"cat dog","upper":"CAT,DOG","lines":["web","db"],"changed":"web,dog","checks":[true,true,true],"quotes":["\"Cat,dog\"","'\''Cat,dog'\''"],"escaped":["&lt;&amp;","&lt;&amp;","a%20b"],"encoded":"SGk=","back":"4869","rounded":[2,3,3,2]}'
    capture "standard-binary-$mode" "./standard-$mode" --n=-2.7 --data 00FF
    test "$(cat "standard-binary-$mode.status")" = 0
    test "$(cat "standard-binary-$mode.out")" = '{"order":"Cat00ffdog","mixed":"cat dog","upper":"CAT,DOG","lines":["web","db"],"changed":"web,dog","checks":[true,true,true],"quotes":["\"Cat,dog\"","'\''Cat,dog'\''"],"escaped":["&lt;&amp;","&lt;&amp;","a%20b"],"encoded":"AP8=","back":"4869","rounded":[-3,-2,-3,2]}'
    capture "standard-empty-$mode" "./standard-$mode" --sep ''
    test "$(cat "standard-empty-$mode.status")" = 1
    test ! -s "standard-empty-$mode.out"
    grep -F 'RCL4005 InvalidArgument at standard.rcl:8:65' "standard-empty-$mode.err" >/dev/null
    capture "standard-replace-$mode" "./standard-$mode" --needle ''
    test "$(cat "standard-replace-$mode.status")" = 1
    test ! -s "standard-replace-$mode.out"
    grep -F 'RCL4005 InvalidArgument at standard.rcl:12:14' "standard-replace-$mode.err" >/dev/null
    capture "standard-hex-$mode" "./standard-$mode" --data nope
    test "$(cat "standard-hex-$mode.status")" = 1
    test ! -s "standard-hex-$mode.out"
    grep -F 'RCL4006 ConversionFailed at standard.rcl:8:39' "standard-hex-$mode.err" >/dev/null
    capture "standard-overflow-$mode" "./standard-$mode" --n 1.0e307
    test "$(cat "standard-overflow-$mode.status")" = 1
    test ! -s "standard-overflow-$mode.out"
    grep -F 'RCL4001 IntegerOverflow at standard.rcl:18:15' "standard-overflow-$mode.err" >/dev/null
    capture "standard-order-$mode" "./standard-$mode" --sep '' --data wrong
    test "$(cat "standard-order-$mode.status")" = 1
    test ! -s "standard-order-$mode.out"
    grep -F 'RCL4006 ConversionFailed at standard.rcl:8:39' "standard-order-$mode.err" >/dev/null
done
for result in normal binary empty replace hex overflow order; do
    compare "standard-$result-merged" "standard-$result-objects"
done

# A pipeline passes each result to the next stage and keeps its location.
cat >pipeline.rcl <<'EOF'
param raw: string

output:
    value: raw |> trim |> parse[int]
    count: raw |> trim() |> len
    constant: "  5" |> trim |> parse[int]
EOF
offline "$runcil" fmt --check pipeline.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "pipeline-$mode" pipeline.rcl
    capture "pipeline-signed-$mode" "./pipeline-$mode" --raw '  -23  '
    test "$(cat "pipeline-signed-$mode.status")" = 0
    test "$(cat "pipeline-signed-$mode.out")" = '{"value":-23,"count":3,"constant":5}'
    capture "pipeline-zero-$mode" "./pipeline-$mode" --raw 0
    test "$(cat "pipeline-zero-$mode.status")" = 0
    test "$(cat "pipeline-zero-$mode.out")" = '{"value":0,"count":1,"constant":5}'
    capture "pipeline-invalid-$mode" "./pipeline-$mode" --raw ' x '
    test "$(cat "pipeline-invalid-$mode.status")" = 1
    test ! -s "pipeline-invalid-$mode.out"
    grep -F 'RCL4006 ConversionFailed at pipeline.rcl:4:27' "pipeline-invalid-$mode.err" >/dev/null
done
for result in signed zero invalid; do
    compare "pipeline-$result-merged" "pipeline-$result-objects"
done

# Only the selected fallback may parse its input. Preserve an explicit null in default.
cat >fallback.rcl <<'EOF'
param title: string? = "bound"
param raw: string = "42"

values:
    supplied: args.title
    labels: map[string?]:
        "off": null
        "set": "configured"
    first: labels["absent"] ?? supplied
    lazy: 7
    selected: null if raw != "skip" else 9

output:
    defaulted: default(supplied, "missing")
    coalesced: supplied ?? "unset"
    piped: supplied |> default(fallback: "none")
    named: default(fallback: "key", value: labels["off"])
    lookup: labels["set"] ?? "unset"
    carried: first is missing
    used: selected ?? parse[int](raw)
    quiet: default(lazy, parse[int](raw))
EOF
printf '%s\n' '{"title":null}' >null-fallback.json
offline "$runcil" fmt --check fallback.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "fallback-$mode" fallback.rcl
    capture "fallback-omitted-$mode" "./fallback-$mode"
    test "$(cat "fallback-omitted-$mode.status")" = 0
    test "$(cat "fallback-omitted-$mode.out")" = '{"defaulted":"missing","coalesced":"unset","piped":"none","named":null,"lookup":"configured","carried":true,"used":42,"quiet":7}'
    capture "fallback-null-$mode" "./fallback-$mode" --args-file null-fallback.json
    test "$(cat "fallback-null-$mode.status")" = 0
    test "$(cat "fallback-null-$mode.out")" = '{"defaulted":null,"coalesced":"unset","piped":null,"named":null,"lookup":"configured","carried":false,"used":42,"quiet":7}'
    capture "fallback-empty-$mode" "./fallback-$mode" --title '' --raw skip
    test "$(cat "fallback-empty-$mode.status")" = 0
    test "$(cat "fallback-empty-$mode.out")" = '{"defaulted":"","coalesced":"","piped":"","named":null,"lookup":"configured","carried":false,"used":9,"quiet":7}'
    capture "fallback-text-$mode" "./fallback-$mode" --title ok --raw skip
    test "$(cat "fallback-text-$mode.status")" = 0
    test "$(cat "fallback-text-$mode.out")" = '{"defaulted":"ok","coalesced":"ok","piped":"ok","named":null,"lookup":"configured","carried":false,"used":9,"quiet":7}'
    capture "fallback-invalid-$mode" "./fallback-$mode" --raw bad
    test "$(cat "fallback-invalid-$mode.status")" = 1
    test ! -s "fallback-invalid-$mode.out"
    grep -F 'RCL4006 ConversionFailed at fallback.rcl:20:23' "fallback-invalid-$mode.err" >/dev/null
done
for result in omitted null empty text invalid; do
    compare "fallback-$result-merged" "fallback-$result-objects"
done

# Sort records stably and validate computed field names even for an empty list.
cat >sorted.rcl <<'EOF'
type Service:
    name: string
    size: int
    rank?: int
    active: bool = true

param field: string = "size"
param entries: list[Service]

values:
    items:
        - name: "b"
          size: 1
        - name: "a"
          size: 2
        - name: "c"
          size: 1

output:
    services: collect
        each: row in entries |> sortBy(field)
        item: row.name
    local: collect
        each: row in sortBy(field: "si" + "ze", items: items)
        item: row.name
    empty: sortBy[Service]([], "name")
EOF
printf '%s\n' '{"entries":[{"name":"db","size":2},{"name":"web","size":1},{"name":"api","size":1}]}' > services.json
printf '%s\n' '{"entries":[]}' > no-services.json
offline "$runcil" fmt --check sorted.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "sorted-$mode" sorted.rcl
    capture "sorted-stable-$mode" "./sorted-$mode" --args-file services.json
    test "$(cat "sorted-stable-$mode.status")" = 0
    test "$(cat "sorted-stable-$mode.out")" = '{"services":["web","api","db"],"local":["b","c","a"],"empty":[]}'
    capture "sorted-string-$mode" "./sorted-$mode" --args-file services.json --field name
    test "$(cat "sorted-string-$mode.status")" = 0
    test "$(cat "sorted-string-$mode.out")" = '{"services":["api","db","web"],"local":["b","c","a"],"empty":[]}'
    capture "sorted-optional-$mode" "./sorted-$mode" --args-file services.json --field rank
    test "$(cat "sorted-optional-$mode.status")" = 1
    test ! -s "sorted-optional-$mode.out"
    grep -F 'RCL4005 InvalidArgument at sorted.rcl:21:33' "sorted-optional-$mode.err" >/dev/null
    capture "sorted-unknown-$mode" "./sorted-$mode" --args-file no-services.json --field missing
    test "$(cat "sorted-unknown-$mode.status")" = 1
    test ! -s "sorted-unknown-$mode.out"
    grep -F 'RCL4005 InvalidArgument at sorted.rcl:21:33' "sorted-unknown-$mode.err" >/dev/null
    capture "sorted-bool-$mode" "./sorted-$mode" --args-file no-services.json --field active
    test "$(cat "sorted-bool-$mode.status")" = 1
    test ! -s "sorted-bool-$mode.out"
    grep -F 'RCL4005 InvalidArgument at sorted.rcl:21:33' "sorted-bool-$mode.err" >/dev/null
    capture "sorted-empty-$mode" "./sorted-$mode" --args-file no-services.json
    test "$(cat "sorted-empty-$mode.status")" = 0
    test "$(cat "sorted-empty-$mode.out")" = '{"services":[],"local":["b","c","a"],"empty":[]}'
done
for result in stable string optional unknown bool empty; do
    compare "sorted-$result-merged" "sorted-$result-objects"
done

# Constant record indexes use the same fields and guards as dot reads.
cat >slots.rcl <<'EOF'
type Service:
    name: string
    note?: string?

param selected: int = params['po' + 'rt']
param port: int = args["fallback"] ?? 80
param fallback: int = selected
param service: Service
output:
    address: service["na" + "me"]
    alias: service["note"] if service.note has value else "-"
    forwarded: [selected, params["port"], fallback]
    omitted: args["port"] is missing
    empty: service.note is null
EOF
printf '%s\n' '{"service":{"name":"web"}}' > web.json
printf '%s\n' '{"fallback":443,"service":{"name":"edge","note":"v2"}}' > edge.json
printf '%s\n' '{"port":8080,"service":{"name":"db","note":null}}' > db.json
offline "$runcil" fmt --check slots.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "slots-$mode" slots.rcl
    capture "slots-web-$mode" "./slots-$mode" --args-file web.json
    test "$(cat "slots-web-$mode.status")" = 0
    test "$(cat "slots-web-$mode.out")" = '{"address":"web","alias":"-","forwarded":[80,80,80],"omitted":true,"empty":false}'
    capture "slots-edge-$mode" "./slots-$mode" --args-file edge.json
    test "$(cat "slots-edge-$mode.status")" = 0
    test "$(cat "slots-edge-$mode.out")" = '{"address":"edge","alias":"v2","forwarded":[443,443,443],"omitted":true,"empty":false}'
    capture "slots-db-$mode" "./slots-$mode" --args-file db.json
    test "$(cat "slots-db-$mode.status")" = 0
    test "$(cat "slots-db-$mode.out")" = '{"address":"db","alias":"-","forwarded":[8080,8080,8080],"omitted":false,"empty":true}'
done
for result in web edge db; do
    compare "slots-$result-merged" "slots-$result-objects"
done

# An optional record field preserves missing values and explicit null separately.
cat >sparse.rcl <<'EOF'
type Endpoint:
    label?: string?
    protocol: string? = "https"
    alias: string = "default"

param note: string? = "cli"
param host: string = "web"

values:
    service: Endpoint:
        label: args.note
        protocol: args.note
        alias: args.host
    public: tag: args.note, address: host
output:
    service: service
    public: public
    tag: public.tag
    absent: service.label is missing
    nil: service.protocol is null
EOF
printf '%s\n' '{"note":null, "host":"db"}' > sparse-null.json
offline "$runcil" fmt --check sparse.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "sparse-$mode" sparse.rcl
    capture "sparse-absent-$mode" "./sparse-$mode"
    test "$(cat "sparse-absent-$mode.status")" = 0
    test "$(cat "sparse-absent-$mode.out")" = '{"service":{"protocol":"https","alias":"default"},"public":{"address":"web"},"absent":true,"nil":false}'
    capture "sparse-given-$mode" "./sparse-$mode" --note configured --host node
    test "$(cat "sparse-given-$mode.status")" = 0
    test "$(cat "sparse-given-$mode.out")" = '{"service":{"label":"configured","protocol":"configured","alias":"node"},"public":{"tag":"configured","address":"node"},"tag":"configured","absent":false,"nil":false}'
    capture "sparse-null-$mode" "./sparse-$mode" --args-file sparse-null.json
    test "$(cat "sparse-null-$mode.status")" = 0
    test "$(cat "sparse-null-$mode.out")" = '{"service":{"label":null,"protocol":null,"alias":"db"},"public":{"tag":null,"address":"db"},"tag":null,"absent":false,"nil":true}'
done
for result in absent given null; do
    compare "sparse-$result-merged" "sparse-$result-objects"
done

# Presence is independent of nullability, even through a local binding.
cat >presence.rcl <<'EOF'
param title: string? = "default"
param key: string

values:
    labels: map[string?]:
        "off": null
        "empty": ""
        "active": "up"
    supplied: args.title
    selected: labels[key]
    branch: supplied if key == "missing" else selected

exec ["echo", "skip"] as probe, when: false

values: resultText: probe.text

output:
    missing: supplied is missing
    present: supplied is present
    nullTitle: supplied is null
    given: supplied has value
    bound: title
    absentKey: selected is missing
    nullKey: selected is null
    setKey: selected has value
    skipped: resultText is missing
    branch: branch is missing
EOF
printf '%s\n' '{"title":null,"key":"off"}' >empty-title.json
offline "$runcil" fmt --check presence.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "presence-$mode" presence.rcl
    capture "presence-missing-$mode" "./presence-$mode" --key missing
    test "$(cat "presence-missing-$mode.status")" = 0
    test "$(cat "presence-missing-$mode.out")" = '{"missing":true,"present":false,"nullTitle":false,"given":false,"bound":"default","absentKey":true,"nullKey":false,"setKey":false,"skipped":true,"branch":true}'
    capture "presence-empty-$mode" "./presence-$mode" --title '' --key empty
    test "$(cat "presence-empty-$mode.status")" = 0
    test "$(cat "presence-empty-$mode.out")" = '{"missing":false,"present":true,"nullTitle":false,"given":true,"bound":"","absentKey":false,"nullKey":false,"setKey":true,"skipped":true,"branch":false}'
    capture "presence-value-$mode" "./presence-$mode" --title app --key active
    test "$(cat "presence-value-$mode.status")" = 0
    test "$(cat "presence-value-$mode.out")" = '{"missing":false,"present":true,"nullTitle":false,"given":true,"bound":"app","absentKey":false,"nullKey":false,"setKey":true,"skipped":true,"branch":false}'
    capture "presence-null-$mode" "./presence-$mode" --args-file empty-title.json
    test "$(cat "presence-null-$mode.status")" = 0
    test "$(cat "presence-null-$mode.out")" = '{"missing":false,"present":true,"nullTitle":true,"given":false,"bound":null,"absentKey":false,"nullKey":true,"setKey":false,"skipped":true,"branch":false}'
done
for result in missing empty value null; do
    compare "presence-$result-merged" "presence-$result-objects"
done

# Guard facts apply to conditional arms, operation arguments and the collect item.
cat >guards.rcl <<'EOF'
param title: string? = null
param key: string = "web"

values:
    labels: map[string?]:
        "off": null
        "web": "service"
    source: args.title
    active: labels["web"] has value and len(labels["web"]) > 0
    selected: labels[key]
    filtered: collect
        each: item in [source if source is present else null, selected if selected is present else null]
        when: item has value
        item: trim(item)

message source, when: source has value

exec ["echo", "ready"] as probe, when: source has value

output:
    title: trim(source) if source has value else "-"
    size: 0 if title == null else len(title)
    chosen: selected if selected has value else "-"
    active: active
    filtered: filtered
    seen: trim(probe.text) if probe.succeeded else "-"
EOF
printf '%s\n' '{"title":null,"key":"off"}' >null-guard.json
offline "$runcil" fmt --check guards.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "guards-$mode" guards.rcl
    capture "guards-absent-$mode" "./guards-$mode"
    test "$(cat "guards-absent-$mode.status")" = 0
    test "$(cat "guards-absent-$mode.out")" = '{"title":"-","size":0,"chosen":"service","active":true,"filtered":["service"],"seen":"-"}'
    capture "guards-given-$mode" "./guards-$mode" --title ' ready '
    test "$(cat "guards-given-$mode.status")" = 0
    test "$(cat "guards-given-$mode.out")" = '{"title":"ready","size":7,"chosen":"service","active":true,"filtered":["ready","service"],"seen":"ready"}'
    capture "guards-null-$mode" "./guards-$mode" --args-file null-guard.json
    test "$(cat "guards-null-$mode.status")" = 0
    test "$(cat "guards-null-$mode.out")" = '{"title":"-","size":0,"chosen":"-","active":true,"filtered":[],"seen":"-"}'
    capture "guards-empty-$mode" "./guards-$mode" --title '' --key absent
    test "$(cat "guards-empty-$mode.status")" = 0
    test "$(cat "guards-empty-$mode.out")" = '{"title":"","size":0,"chosen":"-","active":true,"filtered":[""],"seen":"ready"}'
done
for result in absent given null empty; do
    compare "guards-$result-merged" "guards-$result-objects"
done

# The entry plan must carry the layout of a record made in a dependency.
cat >rows.rcl <<'EOF'
template servers:
    values:
        rows: collect
            each: name in ["web", "db"]
            item:
                host: name
        labels: collect
            each: row in rows
            item: row.host
    text: f|
        $[labels]
EOF
cat >import-rows.rcl <<'EOF'
import "./rows.rcl"
output: render(rows.servers)
EOF
capture import-rows "$runcil" run import-rows.rcl
test "$(cat import-rows.status)" = 0
test "$(cat import-rows.out)" = '"web\ndb\n"'

# Local row IDs in the dependency can also coincide with the entry's args.
cat >rows-with-args.rcl <<'EOF'
import "./rows.rcl"
param a: string = ""
param b: string = ""
param c: string = ""
output:
    rows: render(rows.servers)
    absent: args.a is missing
EOF
capture rows-with-args "$runcil" run rows-with-args.rcl
test "$(cat rows-with-args.status)" = 0
test "$(cat rows-with-args.out)" = '{"rows":"web\ndb\n","absent":true}'

# Decode complete documents and selected values with typed schemas in both modes.
cat >decoded.rcl <<'EOF'
type Release:
    name: string
    tags: list[string] = []
    port?: int?

param raw: string = '{"releases":[{"name":"api","port":8080}]}'
param pointer: string = "/releases/0"
param config: string = "name: 1.20\nport: null"

output:
    selected: raw |> json.decode[Release](at: pointer)
    whole: yaml.decode[Release](config)
    names: json.decode[list[Release]]('[{"name":"web","tags":["live"]}]')
    lookup: json.decode[int](at: "/n", text: '{"n":4}')
    ports: yaml.decode[map[int]]("api: 80")
    dynamic: json.decode[any]('{"key":[true]}').key[0] ?? false
EOF
offline "$runcil" fmt --check decoded.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "decoded-$mode" decoded.rcl
    capture "decoded-default-$mode" "./decoded-$mode"
    test "$(cat "decoded-default-$mode.status")" = 0
    test "$(cat "decoded-default-$mode.out")" = '{"selected":{"name":"api","tags":[],"port":8080},"whole":{"name":"1.20","tags":[],"port":null},"names":[{"name":"web","tags":["live"]}],"lookup":4,"ports":{"api":80},"dynamic":true}'
    capture "decoded-escaped-$mode" "./decoded-$mode" --raw '{"a/b":[{"m~n":{"name":"api"}}]}' --pointer /a~1b/0/m~0n
    test "$(cat "decoded-escaped-$mode.status")" = 0
    test "$(cat "decoded-escaped-$mode.out")" = '{"selected":{"name":"api","tags":[]},"whole":{"name":"1.20","tags":[],"port":null},"names":[{"name":"web","tags":["live"]}],"lookup":4,"ports":{"api":80},"dynamic":true}'
    capture "decoded-nested-$mode" "./decoded-$mode" --raw '{"x":{"name":"db","port":5432}}' --pointer /x
    test "$(cat "decoded-nested-$mode.status")" = 0
    test "$(cat "decoded-nested-$mode.out")" = '{"selected":{"name":"db","tags":[],"port":5432},"whole":{"name":"1.20","tags":[],"port":null},"names":[{"name":"web","tags":["live"]}],"lookup":4,"ports":{"api":80},"dynamic":true}'
    capture "decoded-invalid-$mode" "./decoded-$mode" --pointer /~2
    test "$(cat "decoded-invalid-$mode.status")" = 1
    test ! -s "decoded-invalid-$mode.out"
    grep -F 'RCL4005 InvalidArgument at decoded.rcl:11:22' "decoded-invalid-$mode.err" >/dev/null
    capture "decoded-absent-$mode" "./decoded-$mode" --pointer /absent
    test "$(cat "decoded-absent-$mode.status")" = 1
    test ! -s "decoded-absent-$mode.out"
    grep -F 'RCL6104 PathNotFound at decoded.rcl:11:22' "decoded-absent-$mode.err" >/dev/null
    capture "decoded-type-$mode" "./decoded-$mode" --pointer /releases
    test "$(cat "decoded-type-$mode.status")" = 1
    test ! -s "decoded-type-$mode.out"
    grep -F 'RCL6103 InvalidExternalData at decoded.rcl:11:22' "decoded-type-$mode.err" >/dev/null
    capture "decoded-syntax-$mode" "./decoded-$mode" --raw '{'
    test "$(cat "decoded-syntax-$mode.status")" = 1
    test ! -s "decoded-syntax-$mode.out"
    grep -F 'RCL6101 MalformedDocument at decoded.rcl:11:22' "decoded-syntax-$mode.err" >/dev/null
    capture "decoded-duplicate-$mode" "./decoded-$mode" --raw '{"a":1,"a":2}'
    test "$(cat "decoded-duplicate-$mode.status")" = 1
    test ! -s "decoded-duplicate-$mode.out"
    grep -F 'RCL6102 DuplicateDocumentKey at decoded.rcl:11:22' "decoded-duplicate-$mode.err" >/dev/null
    capture "decoded-yaml-$mode" "./decoded-$mode" --config 'name: ['
    test "$(cat "decoded-yaml-$mode.status")" = 1
    test ! -s "decoded-yaml-$mode.out"
    grep -F 'RCL6101 MalformedDocument at decoded.rcl:12:12' "decoded-yaml-$mode.err" >/dev/null
done
for result in default escaped nested invalid absent type syntax duplicate yaml; do
    compare "decoded-$result-merged" "decoded-$result-objects"
done

# Bind concrete record parameters in field order and diagnose invalid nested inputs.
cat >record.rcl <<'EOF'
type Service:
    name: string
    embed Address
    region?: string?
    replicas: list[Address]

type Address:
    host: string
    port: int

param server: Service

output:
    service: server
    first: server.replicas[0].host
    supplied: server.region is present
    region: trim(server.region) if server.region has value else "-"
EOF
printf '%s\n' '{"server":{"port":443,"host":"main","name":"api","replicas":[{"port":8443,"host":"replica"}]}}' >record-absent.json
printf '%s\n' '{"server":{"name":"api","host":"main","port":443,"replicas":[{"host":"replica","port":8443}],"region":null}}' >record-null.json
printf '%s\n' '{"server":{"name":"api","host":"main","port":443,"region":"  cz ","replicas":[{"host":"replica","port":8443}]}}' >record-given.json
printf '%s\n' '{"server":{"name":"api","host":"main","replicas":[]}}' >record-missing.json
printf '%s\n' '{"server":{"name":"api","host":"main","port":443,"replicas":[],"zone":"us"}}' >record-extra.json
printf '%s\n' '{"server":{"name":"api","host":"main","port":443,"replicas":[{"host":"child","port":true}]}}' >record-wrong.json
offline "$runcil" fmt --check record.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o record record.rcl
    capture "record-absent-$mode" ./record --args-file record-absent.json
    test "$(cat "record-absent-$mode.status")" = 0
    test "$(cat "record-absent-$mode.out")" = '{"service":{"name":"api","host":"main","port":443,"replicas":[{"host":"replica","port":8443}]},"first":"replica","supplied":false,"region":"-"}'
    capture "record-null-$mode" ./record --args-file record-null.json
    test "$(cat "record-null-$mode.status")" = 0
    test "$(cat "record-null-$mode.out")" = '{"service":{"name":"api","host":"main","port":443,"region":null,"replicas":[{"host":"replica","port":8443}]},"first":"replica","supplied":true,"region":"-"}'
    capture "record-given-$mode" ./record --args-file record-given.json
    test "$(cat "record-given-$mode.status")" = 0
    test "$(cat "record-given-$mode.out")" = '{"service":{"name":"api","host":"main","port":443,"region":"  cz ","replicas":[{"host":"replica","port":8443}]},"first":"replica","supplied":true,"region":"cz"}'
    capture "record-missing-$mode" ./record --args-file record-missing.json
    test "$(cat "record-missing-$mode.status")" = 2
    test ! -s "record-missing-$mode.out"
    grep -F 'RCL6103 /server/port:' "record-missing-$mode.err" >/dev/null
    capture "record-extra-$mode" ./record --args-file record-extra.json
    test "$(cat "record-extra-$mode.status")" = 2
    test ! -s "record-extra-$mode.out"
    grep -F 'RCL6103 /server/zone:' "record-extra-$mode.err" >/dev/null
    capture "record-wrong-$mode" ./record --args-file record-wrong.json
    test "$(cat "record-wrong-$mode.status")" = 2
    test ! -s "record-wrong-$mode.out"
    grep -F 'RCL6103 /server/replicas/0/port:' "record-wrong-$mode.err" >/dev/null
done
for result in absent null given missing extra wrong; do
    compare "record-$result-merged" "record-$result-objects"
done

# Convert recursively and bind dynamic values against a record with defaults.
cat >converted.rcl <<'EOF'
type Service:
    name: string
    port: int = 80
    tag?: string?

param data: any
param numeric: float = 42.0
param raw: string = "c3a9"
param maybe: string? = "live"

values:
    service: data |> bind[Service]
    record:
        name: "worker"
    copies: [service, bind[Service](record)]

output:
    service: service
    dynamic: convert[any](copies)
    sorted: convert[map[string]](map[int] {})
    nested: convert[list[list[float]]]([[1], [2]])
    exact: numeric |> convert[int]
    text: convert[string](hex.decode(raw))
    value: convert[string](maybe)
    rebound: bind[list[Service]](convert[any](copies))
EOF
printf '%s\n' '{"data":{"name":"api"}}' > convert-deploy.json
printf '%s\n' '{"data":{"name":"db","port":5432,"tag":null}}' > convert-named.json
printf '%s\n' '{"data":{"name":"db","other":true}}' > convert-extra.json
printf '%s\n' '{"data":{"port":null,"name":"a"}}' > convert-tagged.json
printf '%s\n' '{"data":{"port":80}}' > convert-omitted.json
printf '%s\n' '{"data":{"name":"api"},"maybe":null}' > convert-nulltext.json
offline "$runcil" fmt --check converted.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "converted-$mode" converted.rcl
    capture "converted-default-$mode" "./converted-$mode" --args-file convert-deploy.json
    test "$(cat "converted-default-$mode.status")" = 0
    test "$(cat "converted-default-$mode.out")" = '{"service":{"name":"api","port":80},"dynamic":[{"name":"api","port":80},{"name":"worker","port":80}],"sorted":{},"nested":[[1.0],[2.0]],"exact":42,"text":"é","value":"live","rebound":[{"name":"api","port":80},{"name":"worker","port":80}]}'
    capture "converted-tag-$mode" "./converted-$mode" --args-file convert-named.json
    test "$(cat "converted-tag-$mode.status")" = 0
    test "$(cat "converted-tag-$mode.out")" = '{"service":{"name":"db","port":5432,"tag":null},"dynamic":[{"name":"db","port":5432,"tag":null},{"name":"worker","port":80}],"sorted":{},"nested":[[1.0],[2.0]],"exact":42,"text":"é","value":"live","rebound":[{"name":"db","port":5432,"tag":null},{"name":"worker","port":80}]}'
    capture "converted-extra-$mode" "./converted-$mode" --args-file convert-extra.json
    test "$(cat "converted-extra-$mode.status")" = 1
    test ! -s "converted-extra-$mode.out"
    grep -F 'RCL6103 InvalidExternalData at converted.rcl:12:22' "converted-extra-$mode.err" >/dev/null
    capture "converted-required-$mode" "./converted-$mode" --args-file convert-tagged.json
    test "$(cat "converted-required-$mode.status")" = 1
    test ! -s "converted-required-$mode.out"
    grep -F 'RCL6103 InvalidExternalData at converted.rcl:12:22' "converted-required-$mode.err" >/dev/null
    capture "converted-omitted-$mode" "./converted-$mode" --args-file convert-omitted.json
    test "$(cat "converted-omitted-$mode.status")" = 1
    test ! -s "converted-omitted-$mode.out"
    grep -F 'RCL6103 InvalidExternalData at converted.rcl:12:22' "converted-omitted-$mode.err" >/dev/null
    capture "converted-null-$mode" "./converted-$mode" --args-file convert-nulltext.json
    test "$(cat "converted-null-$mode.status")" = 1
    test ! -s "converted-null-$mode.out"
    grep -F 'RCL4006 ConversionFailed at converted.rcl:24:12' "converted-null-$mode.err" >/dev/null
    capture "converted-fraction-$mode" "./converted-$mode" --args-file convert-deploy.json --numeric 42.5
    test "$(cat "converted-fraction-$mode.status")" = 1
    test ! -s "converted-fraction-$mode.out"
    grep -F 'RCL4006 ConversionFailed at converted.rcl:22:23' "converted-fraction-$mode.err" >/dev/null
    capture "converted-invalid-$mode" "./converted-$mode" --args-file convert-deploy.json --raw ff
    test "$(cat "converted-invalid-$mode.status")" = 1
    test ! -s "converted-invalid-$mode.out"
    grep -F 'RCL4006 ConversionFailed at converted.rcl:23:11' "converted-invalid-$mode.err" >/dev/null
    grep -F '/other:' "converted-extra-$mode.err" >/dev/null
    grep -F '/port:' "converted-required-$mode.err" >/dev/null
    grep -F '/name:' "converted-omitted-$mode.err" >/dev/null
done
for result in default tag extra required omitted null fraction invalid; do
    compare "converted-$result-merged" "converted-$result-objects"
done

# Bind field defaults in embedded records and honor caller overrides.
cat >fielddefaults.rcl <<'EOF'
type Address:
    host: string
    port: int = 400 + 43
    note: string? = "unset"
    optional?: bool
    fallback: string? = null

type Service:
    embed Address
    names: list[string] = ["a", "b"]
    base: int = 9223372036854775807
    timeout: duration = parse[duration]("1s")
    replicas: list[Address]

param server: Service

output: server
EOF
printf '%s\n' '{"server":{"host":"one","replicas":[{"host":"two"}]}}' >fd-default.json
printf '%s\n' '{"server":{"host":"x","port":0,"note":null,"names":[],"optional":false,"fallback":"set","base":1,"timeout":"2s","replicas":[]}}' >fd-other.json
offline "$runcil" fmt --check fielddefaults.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "fielddefaults-$mode" fielddefaults.rcl
    capture "fielddefaults-omitted-$mode" "./fielddefaults-$mode" --args-file fd-default.json
    test "$(cat "fielddefaults-omitted-$mode.status")" = 0
    test "$(cat "fielddefaults-omitted-$mode.out")" = '{"host":"one","port":443,"note":"unset","fallback":null,"names":["a","b"],"base":9223372036854775807,"timeout":"1s","replicas":[{"host":"two","port":443,"note":"unset","fallback":null}]}'
    capture "fielddefaults-supplied-$mode" "./fielddefaults-$mode" --args-file fd-other.json
    test "$(cat "fielddefaults-supplied-$mode.status")" = 0
    test "$(cat "fielddefaults-supplied-$mode.out")" = '{"host":"x","port":0,"note":null,"optional":false,"fallback":"set","names":[],"base":1,"timeout":"2s","replicas":[]}'
done
for result in omitted supplied; do
    compare "fielddefaults-$result-merged" "fielddefaults-$result-objects"
done

# Parse, compare and format every ordered scalar from typed arguments.
cat >scalars.rcl <<'EOF'
type Limits:
    ratio: float = parse[float]("0.5")
    epoch: datetime = parse[datetime]("2024-02-29T04:05:06.010Z")
    timeout: duration = parse[duration]("3s")

param limits: Limits
param value: float
param moment: datetime
param raw: string = "0.5"
param stamp: string = "2024-02-29T05:05:06.01+01:00"

output:
    configured: limits
    large: value > limits.ratio
    later: moment > limits.epoch
    same: parse[datetime](stamp) == limits.epoch
    parsed: raw |> parse[float]
    text: "$(value) $(moment) $(limits.timeout)"
EOF
printf '%s\n' '{"limits":{}}' >limits.json
printf '%s\n' '{"limits":{"ratio":1.5,"epoch":"2025-01-01T00:00:00Z","timeout":"7s"},"value":0.25,"moment":"2024-10-01T01:30:00+01:30","raw":"2.75"}' >given-limits.json
offline "$runcil" fmt --check scalars.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o scalars scalars.rcl
    capture "scalars-defaults-$mode" ./scalars --args-file limits.json --value 0.75 --moment 2024-03-01T00:00:00Z
    test "$(cat "scalars-defaults-$mode.status")" = 0
    test "$(cat "scalars-defaults-$mode.out")" = '{"configured":{"ratio":0.5,"epoch":"2024-02-29T04:05:06.01Z","timeout":"3s"},"large":true,"later":true,"same":true,"parsed":0.5,"text":"0.75 2024-03-01T00:00:00Z 3s"}'
    capture "scalars-given-$mode" ./scalars --args-file given-limits.json
    test "$(cat "scalars-given-$mode.status")" = 0
    test "$(cat "scalars-given-$mode.out")" = '{"configured":{"ratio":1.5,"epoch":"2025-01-01T00:00:00Z","timeout":"7s"},"large":false,"later":false,"same":false,"parsed":2.75,"text":"0.25 2024-10-01T00:00:00Z 7s"}'
    capture "scalars-float-$mode" ./scalars --args-file limits.json --value 0.75 --moment 2024-03-01T00:00:00Z --raw NaN
    test "$(cat "scalars-float-$mode.status")" = 1
    test ! -s "scalars-float-$mode.out"
    grep -F 'RCL4006 ConversionFailed at scalars.rcl:17:20' "scalars-float-$mode.err" >/dev/null
    capture "scalars-date-$mode" ./scalars --args-file limits.json --value 0.75 --moment 2024-03-01T00:00:00Z --stamp 2023-02-29T00:00:00Z
    test "$(cat "scalars-date-$mode.status")" = 1
    test ! -s "scalars-date-$mode.out"
    grep -F 'RCL4006 ConversionFailed at scalars.rcl:16:11' "scalars-date-$mode.err" >/dev/null
    capture "scalars-cli-$mode" ./scalars --args-file limits.json --value NaN --moment 2024-03-01T00:00:00Z
    test "$(cat "scalars-cli-$mode.status")" = 2
    test ! -s "scalars-cli-$mode.out"
    grep -F '"NaN" is not a value of the type float' "scalars-cli-$mode.err" >/dev/null
done
for result in defaults given float date cli; do
    compare "scalars-$result-merged" "scalars-$result-objects"
done

# Check float and time operations and the first failing operand in both modes.
cat >times.rcl <<'EOF'
param x: float = 1.25
param y: float = 0.5
param d: duration = 1s500ms
param e: duration = 400ms
param n: int = 2
param at: datetime = parse[datetime]("2024-02-29T23:59:59Z")
param factor: string = "3"
param delay: string = "10ms"

output:
    floats: [x + y, x - y, x * y, x / y, -x]
    durations: [d + e, d - e, d * n, n * d, d / n, -d]
    ratio: d / e
    shifts: [at + d, d + at, at - e]
    diff: at - parse[datetime]("2024-02-29T23:59:00Z")
    scaled: parse[int](factor) * parse[duration](delay)
EOF
offline "$runcil" fmt --check times.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "times-$mode" times.rcl
    capture "times-basic-$mode" "./times-$mode"
    test "$(cat "times-basic-$mode.status")" = 0
    test "$(cat "times-basic-$mode.out")" = '{"floats":[1.75,0.75,0.625,2.5,-1.25],"durations":["1s900ms","1s100ms","3s","3s","750ms","-1s500ms"],"ratio":3,"shifts":["2024-03-01T00:00:00.5Z","2024-03-01T00:00:00.5Z","2024-02-29T23:59:58.6Z"],"diff":"59s","scaled":"30ms"}'
    capture "times-negative-$mode" "./times-$mode" --x=-0.5 --y=2.0 --n=-3
    test "$(cat "times-negative-$mode.status")" = 0
    test "$(cat "times-negative-$mode.out")" = '{"floats":[1.5,-2.5,-1.0,-0.25,0.5],"durations":["1s900ms","1s100ms","-4s500ms","-4s500ms","-500ms","-1s500ms"],"ratio":3,"shifts":["2024-03-01T00:00:00.5Z","2024-03-01T00:00:00.5Z","2024-02-29T23:59:58.6Z"],"diff":"59s","scaled":"30ms"}'
    capture "times-zero-$mode" "./times-$mode" --y 0
    test "$(cat "times-zero-$mode.status")" = 1
    test ! -s "times-zero-$mode.out"
    grep -F 'RCL4002 DivisionByZero at times.rcl:11:37' "times-zero-$mode.err" >/dev/null
    capture "times-duration-$mode" "./times-$mode" --d 9223372036854775807ns
    test "$(cat "times-duration-$mode.status")" = 1
    test ! -s "times-duration-$mode.out"
    grep -F 'RCL4001 IntegerOverflow at times.rcl:12:19' "times-duration-$mode.err" >/dev/null
    capture "times-scale-$mode" "./times-$mode" --n 0
    test "$(cat "times-scale-$mode.status")" = 1
    test ! -s "times-scale-$mode.out"
    grep -F 'RCL4002 DivisionByZero at times.rcl:12:47' "times-scale-$mode.err" >/dev/null
    capture "times-ratio-$mode" "./times-$mode" --e 0s
    test "$(cat "times-ratio-$mode.status")" = 1
    test ! -s "times-ratio-$mode.out"
    grep -F 'RCL4002 DivisionByZero at times.rcl:13:14' "times-ratio-$mode.err" >/dev/null
    capture "times-instant-$mode" "./times-$mode" --at 9999-12-31T23:59:59Z
    test "$(cat "times-instant-$mode.status")" = 1
    test ! -s "times-instant-$mode.out"
    grep -F 'RCL4001 IntegerOverflow at times.rcl:14:17' "times-instant-$mode.err" >/dev/null
    capture "times-overflow-$mode" "./times-$mode" --x 1.0e308 --y 2.0
    test "$(cat "times-overflow-$mode.status")" = 1
    test ! -s "times-overflow-$mode.out"
    grep -F 'RCL4003 NotFinite at times.rcl:11:30' "times-overflow-$mode.err" >/dev/null
    capture "times-order-$mode" "./times-$mode" --factor bad --delay bad
    test "$(cat "times-order-$mode.status")" = 1
    test ! -s "times-order-$mode.out"
    grep -F 'RCL4006 ConversionFailed at times.rcl:16:13' "times-order-$mode.err" >/dev/null
done
for result in basic negative zero duration scale ratio instant overflow order; do
    compare "times-$result-merged" "times-$result-objects"
done

# Resolve decimal integer literals in float and nullable float contexts.
cat >promotion.rcl <<'EOF'
param ratio: float = -(2)
param amount: float? = null
param c: bool = true
param vector: list[float?] = [1, null, -(2)]
output:
    values: [null, 1, (-2), ratio]
    reversed: [ratio, 2, null]
    optional: amount ?? 0
    fallback: default(0, ratio)
    relation: ratio > (1)
    member: -1 in vector
    list: ratio in [1, 2]
    arithmetic: 1 + ratio * -(2)
    huge: 9007199254740993 + ratio
    selected: 1 if c else ratio
    matched: match c
        true: 1
        else: ratio
EOF
offline "$runcil" fmt --check promotion.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "promotion-$mode" promotion.rcl
    capture "promotion-negative-$mode" "./promotion-$mode"
    test "$(cat "promotion-negative-$mode.status")" = 0
    test "$(cat "promotion-negative-$mode.out")" = '{"values":[null,1.0,-2.0,-2.0],"reversed":[-2.0,2.0,null],"optional":0.0,"fallback":0.0,"relation":false,"member":false,"list":false,"arithmetic":5.0,"huge":9007199254740990.0,"selected":1.0,"matched":1.0}'
    capture "promotion-given-$mode" "./promotion-$mode" --ratio 2 --amount 1.5 --c=false
    test "$(cat "promotion-given-$mode.status")" = 0
    test "$(cat "promotion-given-$mode.out")" = '{"values":[null,1.0,-2.0,2.0],"reversed":[2.0,2.0,null],"optional":1.5,"fallback":0.0,"relation":true,"member":false,"list":true,"arithmetic":-3.0,"huge":9007199254740994.0,"selected":2.0,"matched":2.0}'
    capture "promotion-fraction-$mode" "./promotion-$mode" --ratio 0.25 --amount 0
    test "$(cat "promotion-fraction-$mode.status")" = 0
    test "$(cat "promotion-fraction-$mode.out")" = '{"values":[null,1.0,-2.0,0.25],"reversed":[0.25,2.0,null],"optional":0.0,"fallback":0.0,"relation":false,"member":false,"list":false,"arithmetic":0.5,"huge":9007199254740992.0,"selected":1.0,"matched":1.0}'
done
for result in negative given fraction; do
    compare "promotion-$result-merged" "promotion-$result-objects"
done

# Bind dynamic values, keep explicit null and order keys in an any output.
cat >dynamic.rcl <<'EOF'
type Defaults:
    data: any = [1, null, false, 1.25, "ok"]

param data: any
param nested: list[any]
param options: map[any]
param config: Defaults

output: any =
    data: data
    list: nested
    map: options
    configured: config.data
    empty: data == null
    text: data == "ok"
EOF
printf '%s\n' '{"data":{"z":false,"a":[1,2.5]},"nested":[null,"x",{"b":true}],"options":{"b":12,"a":null},"config":{}}' >dynamic.json
printf '%s\n' '{"data":null,"nested":[],"options":{},"config":{"data":null}}' >dynamic-null.json
printf '%s\n' '{"data":"ok","nested":[1,"two"],"options":{"b":{"nested":true}},"config":{"data":42}}' >dynamic-text.json
offline "$runcil" fmt --check dynamic.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "dynamic-$mode" dynamic.rcl
    capture "dynamic-mixed-$mode" "./dynamic-$mode" --args-file dynamic.json
    test "$(cat "dynamic-mixed-$mode.status")" = 0
    test "$(cat "dynamic-mixed-$mode.out")" = '{"configured":[1,null,false,1.25,"ok"],"data":{"a":[1,2.5],"z":false},"empty":false,"list":[null,"x",{"b":true}],"map":{"a":null,"b":12},"text":false}'
    capture "dynamic-null-$mode" "./dynamic-$mode" --args-file dynamic-null.json
    test "$(cat "dynamic-null-$mode.status")" = 0
    test "$(cat "dynamic-null-$mode.out")" = '{"configured":null,"data":null,"empty":true,"list":[],"map":{},"text":false}'
    capture "dynamic-text-$mode" "./dynamic-$mode" --args-file dynamic-text.json
    test "$(cat "dynamic-text-$mode.status")" = 0
    test "$(cat "dynamic-text-$mode.out")" = '{"configured":42,"data":"ok","empty":false,"list":[1,"two"],"map":{"b":{"nested":true}},"text":true}'
done
for result in mixed null text; do
    compare "dynamic-$result-merged" "dynamic-$result-objects"
done

# Expose inherited fields as options, preserving the original documentation.
cat >embedded.rcl <<'EOF'
type Base:
    host: string
    ## Public port.
    httpPort: int = 400 + 43

type Service:
    embed Base
    labels: list[string] = ["web"]
    note: string? = null

params:
    address: string = "$host:$httpPort"
    embed Service
    owner: string = "ops"

output:
    address: address
    port: httpPort
    fromCLI: args.httpPort is present
    labels: labels
    owner: params.owner
    note: note
EOF
offline "$runcil" fmt --check embedded.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o embedded embedded.rcl
    ./embedded --help > embedded-help
    grep -F -- '--http-port <int>  (default: 400 + 43)' embedded-help >/dev/null
    grep -F 'Public port.' embedded-help >/dev/null
    capture "embedded-basic-$mode" ./embedded --host db
    test "$(cat "embedded-basic-$mode.status")" = 0
    test "$(cat "embedded-basic-$mode.out")" = '{"address":"db:443","port":443,"fromCLI":false,"labels":["web"],"owner":"ops","note":null}'
    capture "embedded-override-$mode" ./embedded --host web --http-port 8080 --owner dev --note hello
    test "$(cat "embedded-override-$mode.status")" = 0
    test "$(cat "embedded-override-$mode.out")" = '{"address":"web:8080","port":8080,"fromCLI":true,"labels":["web"],"owner":"dev","note":"hello"}'
    capture "embedded-labels-$mode" ./embedded --host web --labels one --labels two
    test "$(cat "embedded-labels-$mode.status")" = 0
    test "$(cat "embedded-labels-$mode.out")" = '{"address":"web:443","port":443,"fromCLI":false,"labels":["one","two"],"owner":"ops","note":null}'
    capture "embedded-missing-$mode" ./embedded
    test "$(cat "embedded-missing-$mode.status")" = 2
    test ! -s "embedded-missing-$mode.out"
    grep -F 'the parameter host is required: give it with --host' "embedded-missing-$mode.err" >/dev/null
done
for result in basic override labels missing; do
    compare "embedded-$result-merged" "embedded-$result-objects"
done

# Leave holes for absent fields, apply defaults and evaluate in source order.
cat >typed.rcl <<'EOF'
type Endpoint:
    label?: string?
    port: int = 400 + 43
    timeout: duration = 1s
    id: int
    notes?: string

type Cluster:
    primary: Endpoint
    backups: list[Endpoint]

param first: string = "80"
param second: string = "7"

values:
    front: Endpoint:
        id: parse[int](second)
        port: parse[int](first)
output: Cluster =
    backups:
        - id: 8
          label: null
        - id: 9
          notes: "standby"
    primary: front
EOF
offline "$runcil" fmt --check typed.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "typed-$mode" typed.rcl
    capture "typed-basic-$mode" "./typed-$mode"
    test "$(cat "typed-basic-$mode.status")" = 0
    test "$(cat "typed-basic-$mode.out")" = '{"primary":{"port":80,"timeout":"1s","id":7},"backups":[{"label":null,"port":443,"timeout":"1s","id":8},{"port":443,"timeout":"1s","id":9,"notes":"standby"}]}'
    capture "typed-substitute-$mode" "./typed-$mode" --first 5000 --second 33
    test "$(cat "typed-substitute-$mode.status")" = 0
    test "$(cat "typed-substitute-$mode.out")" = '{"primary":{"port":5000,"timeout":"1s","id":33},"backups":[{"label":null,"port":443,"timeout":"1s","id":8},{"port":443,"timeout":"1s","id":9,"notes":"standby"}]}'
    capture "typed-order-$mode" "./typed-$mode" --first bad --second bad
    test "$(cat "typed-order-$mode.status")" = 1
    test ! -s "typed-order-$mode.out"
    grep -F 'RCL4006 ConversionFailed at typed.rcl:17:13' "typed-order-$mode.err" >/dev/null
    capture "typed-port-$mode" "./typed-$mode" --first bad
    test "$(cat "typed-port-$mode.status")" = 1
    test ! -s "typed-port-$mode.out"
    grep -F 'RCL4006 ConversionFailed at typed.rcl:18:15' "typed-port-$mode.err" >/dev/null
done
for result in basic substitute order port; do
    compare "typed-$result-merged" "typed-$result-objects"
done

# Traverse dynamic data and report the failing dot or opening bracket.
cat >lookup.rcl <<'EOF'
param reply: any
param item: int = 0
param key: string = "name"

output:
    name: reply.data.items[item][key] ?? "-"
    empty: reply.data.items[-1] is missing
    absent: reply.none.deep[0]["x"] is missing
    missing: reply.none is missing
    nil: reply.none is null
    same: reply["data"].items[0].name if reply.data.items[0]["name"] is present else "absent"
EOF
printf '%s\n' '{"reply":{"data":{"items":[{"name":"web","port":443}]},"none":null}}' > lookup-map.json
printf '%s\n' '{"reply":{}}' > lookup-empty.json
printf '%s\n' '{"reply":null}' > lookup-nil.json
printf '%s\n' '{"reply":"host"}' > lookup-invalid.json
printf '%s\n' '{"reply":{"data":{"items":{}}}}' > lookup-wrong.json
offline "$runcil" fmt --check lookup.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "lookup-$mode" lookup.rcl
    capture "lookup-map-$mode" "./lookup-$mode" --args-file lookup-map.json
    test "$(cat "lookup-map-$mode.status")" = 0
    test "$(cat "lookup-map-$mode.out")" = '{"name":"web","empty":true,"absent":true,"missing":false,"nil":true,"same":"web"}'
    capture "lookup-port-$mode" "./lookup-$mode" --args-file lookup-map.json --key port
    test "$(cat "lookup-port-$mode.status")" = 0
    test "$(cat "lookup-port-$mode.out")" = '{"name":443,"empty":true,"absent":true,"missing":false,"nil":true,"same":"web"}'
    capture "lookup-outside-$mode" "./lookup-$mode" --args-file lookup-map.json --item 3
    test "$(cat "lookup-outside-$mode.status")" = 0
    test "$(cat "lookup-outside-$mode.out")" = '{"name":"-","empty":true,"absent":true,"missing":false,"nil":true,"same":"web"}'
    capture "lookup-empty-$mode" "./lookup-$mode" --args-file lookup-empty.json
    test "$(cat "lookup-empty-$mode.status")" = 0
    test "$(cat "lookup-empty-$mode.out")" = '{"name":"-","empty":true,"absent":true,"missing":true,"nil":false,"same":"absent"}'
    capture "lookup-nil-$mode" "./lookup-$mode" --args-file lookup-nil.json
    test "$(cat "lookup-nil-$mode.status")" = 0
    test "$(cat "lookup-nil-$mode.out")" = '{"name":"-","empty":true,"absent":true,"missing":true,"nil":false,"same":"absent"}'
    capture "lookup-wrong-field-$mode" "./lookup-$mode" --args-file lookup-invalid.json
    test "$(cat "lookup-wrong-field-$mode.status")" = 1
    test ! -s "lookup-wrong-field-$mode.out"
    grep -F 'RCL4009 DynamicTypeMismatch at lookup.rcl:6:16' "lookup-wrong-field-$mode.err" >/dev/null
    capture "lookup-wrong-index-$mode" "./lookup-$mode" --args-file lookup-wrong.json
    test "$(cat "lookup-wrong-index-$mode.status")" = 1
    test ! -s "lookup-wrong-index-$mode.out"
    grep -F 'RCL4009 DynamicTypeMismatch at lookup.rcl:6:27' "lookup-wrong-index-$mode.err" >/dev/null
done
for result in map port outside empty nil wrong-field wrong-index; do
    compare "lookup-$result-merged" "lookup-$result-objects"
done

# Preserve declared field order, explicit nulls and defaults when encoding documents.
cat >documents.rcl <<'EOF'
type Host:
    zone: string
    endpoint: string
    replicas: int = 2
    hint?: string?

param host: Host
param indent: int = 0

output:
    compact: json(host)
    pretty: json(indent: indent, value: host)
    asYaml: host |> yaml
    empty: json[list[string]]([])
    nil: json(null)
    scalar: yaml(host.replicas)
EOF
printf '%s\n' '{"host":{"endpoint":"db","zone":"eu"}}' > cluster.json
printf '%s\n' '{"host":{"endpoint":"ci","zone":"us","hint":null,"replicas":7}}' > nullable.json
offline "$runcil" fmt --check documents.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "documents-$mode" documents.rcl
    capture "documents-normal-$mode" "./documents-$mode" --args-file cluster.json
    test "$(cat "documents-normal-$mode.status")" = 0
    test "$(cat "documents-normal-$mode.out")" = '{"compact":"{\"zone\":\"eu\",\"endpoint\":\"db\",\"replicas\":2}","pretty":"{\"zone\":\"eu\",\"endpoint\":\"db\",\"replicas\":2}","asYaml":"zone: eu\nendpoint: db\nreplicas: 2\n","empty":"[]","nil":"null","scalar":"2\n"}'
    capture "documents-nullable-$mode" "./documents-$mode" --args-file nullable.json --indent 2
    test "$(cat "documents-nullable-$mode.status")" = 0
    test "$(cat "documents-nullable-$mode.out")" = '{"compact":"{\"zone\":\"us\",\"endpoint\":\"ci\",\"replicas\":7,\"hint\":null}","pretty":"{\n  \"zone\": \"us\",\n  \"endpoint\": \"ci\",\n  \"replicas\": 7,\n  \"hint\": null\n}","asYaml":"zone: us\nendpoint: ci\nreplicas: 7\nhint: null\n","empty":"[]","nil":"null","scalar":"7\n"}'
    capture "documents-negative-$mode" "./documents-$mode" --args-file cluster.json --indent=-1
    test "$(cat "documents-negative-$mode.status")" = 1
    test ! -s "documents-negative-$mode.out"
    grep -F 'RCL4005 InvalidArgument at documents.rcl:12:13' "documents-negative-$mode.err" >/dev/null
    capture "documents-high-$mode" "./documents-$mode" --args-file nullable.json --indent 17
    test "$(cat "documents-high-$mode.status")" = 1
    test ! -s "documents-high-$mode.out"
    grep -F 'RCL4005 InvalidArgument at documents.rcl:12:13' "documents-high-$mode.err" >/dev/null
done
for result in normal nullable negative high; do
    compare "documents-$result-merged" "documents-$result-objects"
done

# Choose list and scalar ordering overloads and bind text and byte arguments.
cat >extrema.rcl <<'EOF'
param ratio: float = 2.5
param items: list[int] = [3, 5, 1]
param text: string = "abc"
param data: string = "616263"
output:
    bottom: min(items)
    top: items |> max
    low: min(1, ratio, -1, 0)
    high: max(1, ratio)
    byName: max(others: 2, first: 3)
    word: min(text, "z")
    elapsed: max(1s, 500ms)
    same: sha256(text: text) == sha256(data: hex.decode(data))
    digest: text |> sha256
EOF
printf '%s\n' '{"items":[]}' > no-values.json
offline "$runcil" fmt --check extrema.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "extrema-$mode" extrema.rcl
    capture "extrema-ordinary-$mode" "./extrema-$mode"
    test "$(cat "extrema-ordinary-$mode.status")" = 0
    test "$(cat "extrema-ordinary-$mode.out")" = '{"bottom":1,"top":5,"low":-1.0,"high":2.5,"byName":3,"word":"abc","elapsed":"1s","same":true,"digest":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}'
    capture "extrema-negative-$mode" "./extrema-$mode" --ratio=-3.5 --data ff
    test "$(cat "extrema-negative-$mode.status")" = 0
    test "$(cat "extrema-negative-$mode.out")" = '{"bottom":1,"top":5,"low":-3.5,"high":1.0,"byName":3,"word":"abc","elapsed":"1s","same":false,"digest":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}'
    capture "extrema-empty-$mode" "./extrema-$mode" --text '' --data ''
    test "$(cat "extrema-empty-$mode.status")" = 0
    test "$(cat "extrema-empty-$mode.out")" = '{"bottom":1,"top":5,"low":-1.0,"high":2.5,"byName":3,"word":"","elapsed":"1s","same":true,"digest":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}'
    capture "extrema-noitems-$mode" "./extrema-$mode" --args-file no-values.json
    test "$(cat "extrema-noitems-$mode.status")" = 1
    test ! -s "extrema-noitems-$mode.out"
    grep -F 'RCL4005 InvalidArgument at extrema.rcl:6:13' "extrema-noitems-$mode.err" >/dev/null
    capture "extrema-badhex-$mode" "./extrema-$mode" --data x
    test "$(cat "extrema-badhex-$mode.status")" = 1
    test ! -s "extrema-badhex-$mode.out"
    grep -F 'RCL4006 ConversionFailed at extrema.rcl:13:46' "extrema-badhex-$mode.err" >/dev/null
done
for result in ordinary negative empty noitems badhex; do
    compare "extrema-$result-merged" "extrema-$result-objects"
done

# Infer collection elements, bind variadic inputs and propagate missing results.
cat >collections.rcl <<'EOF'
param n: int = 2
param items: list[int] = [3, 1, 3, 2]
values:
    labels: map[int]:
        "b": 2
        "a": 1
    extra: map[int]:
        "b": 9
        "z": 7
    both: merge(labels, {}, extra)
output:
    edges: [first(items) ?? -1, last(items) ?? -1, at(items, n) ?? -1]
    text: [at(both, "b") ?? 0, at(both, "none") ?? -1]
    dedup: items |> unique |> reverse
    head: take(count: n, items: items)
    tail: drop(items, n)
    groups: chunk(items, n)
    flat: items |> chunk(n) |> flatten
    sorted: concat(items, [], [9], [5]) |> sort
    names: keys(both)
    entries: values(both)
    chosen: pick(both, ["a", "z"])
    rest: omit(both, ["b"])
EOF
printf '%s\n' '{"items":[]}' > empty.json
offline "$runcil" fmt --check collections.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "collections-$mode" collections.rcl
    capture "collections-normal-$mode" "./collections-$mode"
    test "$(cat "collections-normal-$mode.status")" = 0
    test "$(cat "collections-normal-$mode.out")" = '{"edges":[3,2,3],"text":[9,-1],"dedup":[2,1,3],"head":[3,1],"tail":[3,2],"groups":[[3,1],[3,2]],"flat":[3,1,3,2],"sorted":[1,2,3,3,5,9],"names":["a","b","z"],"entries":[1,9,7],"chosen":{"a":1,"z":7},"rest":{"a":1,"z":7}}'
    capture "collections-large-$mode" "./collections-$mode" --n 9
    test "$(cat "collections-large-$mode.status")" = 0
    test "$(cat "collections-large-$mode.out")" = '{"edges":[3,2,-1],"text":[9,-1],"dedup":[2,1,3],"head":[3,1,3,2],"tail":[],"groups":[[3,1,3,2]],"flat":[3,1,3,2],"sorted":[1,2,3,3,5,9],"names":["a","b","z"],"entries":[1,9,7],"chosen":{"a":1,"z":7},"rest":{"a":1,"z":7}}'
    capture "collections-empty-$mode" "./collections-$mode" --args-file empty.json
    test "$(cat "collections-empty-$mode.status")" = 0
    test "$(cat "collections-empty-$mode.out")" = '{"edges":[-1,-1,-1],"text":[9,-1],"dedup":[],"head":[],"tail":[],"groups":[],"flat":[],"sorted":[5,9],"names":["a","b","z"],"entries":[1,9,7],"chosen":{"a":1,"z":7},"rest":{"a":1,"z":7}}'
    capture "collections-zero-$mode" "./collections-$mode" --n 0
    test "$(cat "collections-zero-$mode.status")" = 1
    test ! -s "collections-zero-$mode.out"
    grep -F 'RCL4005 InvalidArgument at collections.rcl:17:13' "collections-zero-$mode.err" >/dev/null
    capture "collections-negative-$mode" "./collections-$mode" --n=-1
    test "$(cat "collections-negative-$mode.status")" = 1
    test ! -s "collections-negative-$mode.out"
    grep -F 'RCL4005 InvalidArgument at collections.rcl:15:11' "collections-negative-$mode.err" >/dev/null
done
for result in normal large empty zero negative; do
    compare "collections-$result-merged" "collections-$result-objects"
done

# Each decoder can fail separately. Check the positions of both spellings.
cat >abbreviated.rcl <<'EOF'
param left: string = '{"releases":[{"name":"api","port":8080}]}'
param right: string = '{"releases":[{"name":"api","port":8080}]}'
param path: string = ""
param other: string = ""
param config: string = "version: 1.20"

output:
    short: json.decode(left, at: path).releases[0].name ?? null
    explicit: json.decode[any](right, at: other).releases[0].name ?? null
    number: config |> yaml.decode(at: "/version")
    same: yaml.decode[any](text: config, at: "/version")
    text: yaml.decode[string](config, at: "/version")
    direct: "true" |> json.decode
    called: "true" |> json.decode[any]()
EOF
offline "$runcil" fmt --check abbreviated.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "abbreviated-$mode" abbreviated.rcl
    capture "abbreviated-normal-$mode" "./abbreviated-$mode"
    test "$(cat "abbreviated-normal-$mode.status")" = 0
    test "$(cat "abbreviated-normal-$mode.out")" = '{"short":"api","explicit":"api","number":1.2,"same":1.2,"text":"1.20","direct":true,"called":true}'
    capture "abbreviated-empty-$mode" "./abbreviated-$mode" --left '{"releases":[]}' --right '{"releases":[]}'
    test "$(cat "abbreviated-empty-$mode.status")" = 0
    test "$(cat "abbreviated-empty-$mode.out")" = '{"short":null,"explicit":null,"number":1.2,"same":1.2,"text":"1.20","direct":true,"called":true}'
    capture "abbreviated-nested-$mode" "./abbreviated-$mode" --left '{"x":{"releases":[{"name":"web"}]}}' --right '{"x":{"releases":[{"name":"web"}]}}' --path /x --other /x
    test "$(cat "abbreviated-nested-$mode.status")" = 0
    test "$(cat "abbreviated-nested-$mode.out")" = '{"short":"web","explicit":"web","number":1.2,"same":1.2,"text":"1.20","direct":true,"called":true}'
    capture "abbreviated-left-invalid-$mode" "./abbreviated-$mode" --left '{'
    test "$(cat "abbreviated-left-invalid-$mode.status")" = 1
    test ! -s "abbreviated-left-invalid-$mode.out"
    grep -F 'RCL6101 MalformedDocument at abbreviated.rcl:8:12' "abbreviated-left-invalid-$mode.err" >/dev/null
    capture "abbreviated-left-missing-$mode" "./abbreviated-$mode" --path /missing
    test "$(cat "abbreviated-left-missing-$mode.status")" = 1
    test ! -s "abbreviated-left-missing-$mode.out"
    grep -F 'RCL6104 PathNotFound at abbreviated.rcl:8:12' "abbreviated-left-missing-$mode.err" >/dev/null
    capture "abbreviated-left-wrong-$mode" "./abbreviated-$mode" --left '{"releases":1}'
    test "$(cat "abbreviated-left-wrong-$mode.status")" = 1
    test ! -s "abbreviated-left-wrong-$mode.out"
    grep -F 'RCL4009 DynamicTypeMismatch at abbreviated.rcl:8:48' "abbreviated-left-wrong-$mode.err" >/dev/null
    capture "abbreviated-left-duplicate-$mode" "./abbreviated-$mode" --left '{"a":1,"a":2}'
    test "$(cat "abbreviated-left-duplicate-$mode.status")" = 1
    test ! -s "abbreviated-left-duplicate-$mode.out"
    grep -F 'RCL6102 DuplicateDocumentKey at abbreviated.rcl:8:12' "abbreviated-left-duplicate-$mode.err" >/dev/null
    capture "abbreviated-right-invalid-$mode" "./abbreviated-$mode" --right '{'
    test "$(cat "abbreviated-right-invalid-$mode.status")" = 1
    test ! -s "abbreviated-right-invalid-$mode.out"
    grep -F 'RCL6101 MalformedDocument at abbreviated.rcl:9:15' "abbreviated-right-invalid-$mode.err" >/dev/null
    capture "abbreviated-right-missing-$mode" "./abbreviated-$mode" --other /missing
    test "$(cat "abbreviated-right-missing-$mode.status")" = 1
    test ! -s "abbreviated-right-missing-$mode.out"
    grep -F 'RCL6104 PathNotFound at abbreviated.rcl:9:15' "abbreviated-right-missing-$mode.err" >/dev/null
    capture "abbreviated-right-wrong-$mode" "./abbreviated-$mode" --right '{"releases":1}'
    test "$(cat "abbreviated-right-wrong-$mode.status")" = 1
    test ! -s "abbreviated-right-wrong-$mode.out"
    grep -F 'RCL4009 DynamicTypeMismatch at abbreviated.rcl:9:58' "abbreviated-right-wrong-$mode.err" >/dev/null
    capture "abbreviated-right-duplicate-$mode" "./abbreviated-$mode" --right '{"a":1,"a":2}'
    test "$(cat "abbreviated-right-duplicate-$mode.status")" = 1
    test ! -s "abbreviated-right-duplicate-$mode.out"
    grep -F 'RCL6102 DuplicateDocumentKey at abbreviated.rcl:9:15' "abbreviated-right-duplicate-$mode.err" >/dev/null
done
for result in normal empty nested left-invalid left-missing left-wrong left-duplicate right-invalid right-missing right-wrong right-duplicate; do
    compare "abbreviated-$result-merged" "abbreviated-$result-objects"
done

# Exercise the release examples directly. A file can fail at argument
# binding (2). The same text from a command fails during execution (1).
offline "$runcil" fmt --check releases
offline "$runcil" check releases
for src in releases/*.rcl; do
    for mode in merged objects; do
        offline "$runcil" build --link "$mode" -o "${src%.rcl}-$mode" "$src"
    done
done
release_example() {
    local program=$1 case_name=$2 status=$3 expected=$4 label mode
    shift 4
    label="release-$program-$case_name"
    for mode in merged objects; do
        # Argument errors print argv[0]. Give both builds the same name.
        ln -sf "$program-$mode" "releases/$program"
        capture "$label-$mode" "./releases/$program" "$@"
        test "$(cat "$label-$mode.status")" = "$status"
        if test "$status" = 0; then
            test "$(cat "$label-$mode.out")" = "$expected"
        else
            test ! -s "$label-$mode.out"
            grep -F "$expected" "$label-$mode.err" >/dev/null
        fi
    done
    compare "$label-merged" "$label-objects"
}
release_example arguments original 0 '"api"' --args-file releases/releases.json
release_example validated original 0 '"api"' --args-file releases/releases.json
release_example command original 0 '"api"'
release_example command escapes 0 '"C:\\config%20"' --raw '{"releases":[{"name":"C:\\config%20"}]}'
release_example lookup original 0 '"api"'
release_example report original 0 '{"name":"api","port":8080}'
release_example release original 0 '{"name":"api","port":8080}'
release_example version original 0 '{"number":1.2,"spelling":"1.20"}'

# Each row gives the document, the dynamic result, the required string's
# error and the fields kept in an inferred record.
release_row() {
    local sample=$1 raw=$2 dynamic=$3 required=$4 report=$5
    printf '%s\n' "$raw" >release-input.json
    release_example arguments "$sample" 0 "$dynamic" --args-file release-input.json
    release_example validated "$sample" 2 RCL6103 --args-file release-input.json
    release_example command "$sample" 1 "$required" --raw "$raw"
    release_example lookup "$sample" 0 "$dynamic" --raw "$raw"
    release_example report "$sample" 0 "$report" --raw "$raw"
}
release_row absent '{"releases":[{"port":8080}]}' null RCL6104 '{"port":8080}'
release_row null '{"releases":[{"name":null,"port":8080}]}' null RCL6103 '{"name":null,"port":8080}'
release_row number '{"releases":[{"name":42,"port":8080}]}' 42 RCL6103 '{"name":42,"port":8080}'

printf '%s\n' '{' >release-input.json
release_example arguments malformed 2 RCL6101 --args-file release-input.json
release_example validated malformed 2 RCL6101 --args-file release-input.json
release_example command malformed 1 RCL6101 --raw '{'
release_example lookup malformed 1 'RCL6101 MalformedDocument at lookup.rcl:3:9' --raw '{'
release_example lookup empty 0 null --raw '{"releases":[]}'
release_example lookup wrong 1 'RCL4009 DynamicTypeMismatch at lookup.rcl:3:34' --raw '{"releases":1}'
release_example release default 0 '{"name":"api","port":8080}' --raw '{"releases":[{"name":"api"}]}'
release_example release extra 1 RCL6103 --raw '{"releases":[{"name":"api","tag":"x"}]}'
release_example release null 1 RCL6103 --raw '{"releases":[{"name":"api","port":null}]}'
printf '%s\n' '{"releases":[{"name":"web"},{}]}' >release-input.json
release_example validated second 2 RCL6103 --args-file release-input.json
release_example command second 0 '"web"' --raw "$(cat release-input.json)"

# Check every member of dynamic data and use the tested record layout in the branch.
cat >guarded.rcl <<'EOF'
type Server:
    host: string
    port: int = 80
    tags?: list[string?]
type Input:
    port: any
    host: string
    tags?: list[string?]
    note?: string?

param v: any
param declared: Input
output:
    valid: v.row is Server
    port: v.row.port + 1 if v.row is Server else 0
    tagged: v.row.tags is present if v.row is Server else false
    array: v.rows is list[Server]
    firstHost: v.rows[0].host if v.rows is list[Server] and len(v.rows) > 0 else "-"
    declared: declared.port + 1 if declared is Server else 0
    number: v.n + 1 if v.n is int else 0
    nullable: v.n is int?
    present: v.n is any
    nested: v.rows[0].port + 1 if v.rows[0].port is int else 0
EOF
printf '%s\n' '{"v":{"row":{"host":"web","port":80,"tags":["v1",null]},"rows":[{"host":"db","port":22},{"host":"web","port":80,"tags":["v1",null]}],"n":1},"declared":{"host":"web","port":80,"tags":["v1",null]}}' >guarded-all.json
printf '%s\n' '{"v":{"row":{"host":"missing"},"rows":[{"host":"missing"}]},"declared":{"host":"db","port":22}}' >guarded-missing.json
printf '%s\n' '{"v":{"row":{"host":"db","port":22},"rows":[{"host":"web","port":80,"tags":["v1",null]},{"host":"web","port":80,"tags":["v1",null],"note":null}],"n":null},"declared":{"host":"web","port":80,"tags":["v1",null],"note":null}}' >guarded-null.json
printf '%s\n' '{"v":{"row":{"host":"web","port":80,"tags":["v1",null],"note":null},"rows":[],"n":"12"},"declared":{"host":"string","port":"80"}}' >guarded-extra.json
printf '%s\n' '{"v":{"row":{"host":"other","port":10,"tags":["v1",2]},"rows":[{"host":"web","port":80,"tags":["v1",null]},{"host":"other","port":10,"tags":["v1",2]}],"n":2.5},"declared":{"host":"db","port":22}}' >guarded-tags.json
printf '%s\n' '{"v":{"row":{"host":"string","port":"80"},"rows":[{"host":"string","port":"80"}],"n":false},"declared":{"host":"db","port":22}}' >guarded-wrong.json
offline "$runcil" fmt --check guarded.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "guarded-$mode" guarded.rcl
    capture "guarded-all-$mode" "./guarded-$mode" --args-file guarded-all.json
    test "$(cat "guarded-all-$mode.status")" = 0
    test "$(cat "guarded-all-$mode.out")" = '{"valid":true,"port":81,"tagged":true,"array":true,"firstHost":"db","declared":81,"number":2,"nullable":true,"present":true,"nested":23}'
    capture "guarded-missing-$mode" "./guarded-$mode" --args-file guarded-missing.json
    test "$(cat "guarded-missing-$mode.status")" = 0
    test "$(cat "guarded-missing-$mode.out")" = '{"valid":false,"port":0,"tagged":false,"array":false,"firstHost":"-","declared":23,"number":0,"nullable":false,"present":false,"nested":0}'
    capture "guarded-null-$mode" "./guarded-$mode" --args-file guarded-null.json
    test "$(cat "guarded-null-$mode.status")" = 0
    test "$(cat "guarded-null-$mode.out")" = '{"valid":true,"port":23,"tagged":false,"array":false,"firstHost":"-","declared":0,"number":0,"nullable":true,"present":true,"nested":81}'
    capture "guarded-extra-$mode" "./guarded-$mode" --args-file guarded-extra.json
    test "$(cat "guarded-extra-$mode.status")" = 0
    test "$(cat "guarded-extra-$mode.out")" = '{"valid":false,"port":0,"tagged":false,"array":true,"firstHost":"-","declared":0,"number":0,"nullable":false,"present":true,"nested":0}'
    capture "guarded-tags-$mode" "./guarded-$mode" --args-file guarded-tags.json
    test "$(cat "guarded-tags-$mode.status")" = 0
    test "$(cat "guarded-tags-$mode.out")" = '{"valid":false,"port":0,"tagged":false,"array":false,"firstHost":"-","declared":23,"number":0,"nullable":false,"present":true,"nested":81}'
    capture "guarded-wrong-$mode" "./guarded-$mode" --args-file guarded-wrong.json
    test "$(cat "guarded-wrong-$mode.status")" = 0
    test "$(cat "guarded-wrong-$mode.out")" = '{"valid":false,"port":0,"tagged":false,"array":false,"firstHost":"-","declared":23,"number":0,"nullable":false,"present":true,"nested":0}'
done
for result in all missing null extra tags wrong; do
    compare "guarded-$result-merged" "guarded-$result-objects"
done

# Share the key, type and presence checks of both literal read forms.
cat >dotmaps.rcl <<'EOF'
param labels: map[string?]
param region: string
param nested: map[map[string]]
param data: map[any]

output:
    literal: labels.region
    index: labels["region"]
    computed: labels[region]
    dotted: labels["app.name"]
    name: (nested.app.name ?? "-") if nested["app"] is present else "-"
    width: len(labels["region"]) if labels.region has value else 0
    count: data.count + 1 if data["count"] is int else 0
    absent: labels.region is missing
    fallback: labels.region ?? "none"
EOF
printf '%s\n' '{"labels":{"region":"west","zone":"north","app.name":"api"},"region":"zone","nested":{"app":{"name":"nested"},"app.name":{"name":"other"}},"data":{"count":2}}' >dotmaps-0.json
printf '%s\n' '{"labels":{},"region":"region","nested":{},"data":{}}' >dotmaps-1.json
printf '%s\n' '{"labels":{"region":null},"region":"region","nested":{"app":{}},"data":{"count":"2"}}' >dotmaps-2.json
printf '%s\n' '{"labels":{"region":""},"region":"zone","nested":{"app":{"name":""}},"data":{"count":0}}' >dotmaps-3.json
offline "$runcil" fmt --check dotmaps.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "dotmaps-$mode" dotmaps.rcl
    capture "dotmaps-0-$mode" "./dotmaps-$mode" --args-file dotmaps-0.json
    test "$(cat "dotmaps-0-$mode.status")" = 0
    test "$(cat "dotmaps-0-$mode.out")" = '{"literal":"west","index":"west","computed":"north","dotted":"api","name":"nested","width":4,"count":3,"absent":false,"fallback":"west"}'
    capture "dotmaps-1-$mode" "./dotmaps-$mode" --args-file dotmaps-1.json
    test "$(cat "dotmaps-1-$mode.status")" = 0
    test "$(cat "dotmaps-1-$mode.out")" = '{"name":"-","width":0,"count":0,"absent":true,"fallback":"none"}'
    capture "dotmaps-2-$mode" "./dotmaps-$mode" --args-file dotmaps-2.json
    test "$(cat "dotmaps-2-$mode.status")" = 0
    test "$(cat "dotmaps-2-$mode.out")" = '{"literal":null,"index":null,"computed":null,"name":"-","width":0,"count":0,"absent":false,"fallback":"none"}'
    capture "dotmaps-3-$mode" "./dotmaps-$mode" --args-file dotmaps-3.json
    test "$(cat "dotmaps-3-$mode.status")" = 0
    test "$(cat "dotmaps-3-$mode.out")" = '{"literal":"","index":"","name":"","width":0,"count":1,"absent":false,"fallback":""}'
done
for result in 0 1 2 3; do
    compare "dotmaps-$result-merged" "dotmaps-$result-objects"
done

# Keep the exit policy and result fields of exec in the read-only form.
cat >execread.rcl <<'EOF'
param fail: bool = false

defaults for exec: readOnly: false

exec.read "echo ok" as short
exec ["echo", "ok"] as explicit, readOnly: true
exec.read ["false"] as accepted, okCodes: [1]
exec.read "false", when: fail

output:
    same: short.text == explicit.text
    changed: [short.changed, explicit.changed, accepted.changed]
    code: accepted.exitCode
    ok: accepted.succeeded
EOF
offline "$runcil" fmt --check execread.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "execread-$mode" execread.rcl
    capture "execread-same-$mode" "./execread-$mode"
    test "$(cat "execread-same-$mode.status")" = 0
    test "$(cat "execread-same-$mode.out")" = '{"same":true,"changed":[false,false,false],"code":1,"ok":true}'
    capture "execread-fail-$mode" "./execread-$mode" --fail
    test "$(cat "execread-fail-$mode.status")" = 1
    test ! -s "execread-fail-$mode.out"
    grep -F 'RCL5101 UnacceptedExitCode at execread.rcl:8:1' "execread-fail-$mode.err" >/dev/null
done
for result in same fail; do
    compare "execread-$result-merged" "execread-$result-objects"
done

# Deliver standard input byte for byte, including when a child exits early.
cat >stdinput.rcl <<'EOF'
param text: string
param ignored: string = ""

defaults for exec: stdin: text, readOnly: true

exec "cat" as copy
exec "wc -c" as size
exec "od -An -tx1" as binary, stdin: base64.decode("AP8=")
exec "cat" as empty, stdin: ""
exec "true" as stopped, stdin: ignored

output:
    copied: copy.stdout
    length: trim(size.text)
    binary: trim(binary.text)
    empty: empty.stdout
    stopped: stopped.succeeded
EOF
printf '%s\n' '{"text":"café"}' >stdinput-0.json
printf '%s\n' '{"text":"a\nb\n"}' >stdinput-1.json
printf '%s\n' '{"text":"a\u0000b"}' >stdinput-2.json
printf '%s\n' '{"text":""}' >stdinput-3.json
printf '{"text":"","ignored":"%1048576s"}\n' '' >stdinput-long.json
test "$(wc -c <stdinput-long.json)" -gt 1048576
offline "$runcil" fmt --check stdinput.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "stdinput-$mode" stdinput.rcl
    capture "stdinput-0-$mode" "./stdinput-$mode" --args-file stdinput-0.json
    test "$(cat "stdinput-0-$mode.status")" = 0
    test "$(tr -s ' ' <"stdinput-0-$mode.out")" = '{"copied":"café","length":"5","binary":"00 ff","empty":"","stopped":true}'
    capture "stdinput-1-$mode" "./stdinput-$mode" --args-file stdinput-1.json
    test "$(cat "stdinput-1-$mode.status")" = 0
    test "$(tr -s ' ' <"stdinput-1-$mode.out")" = '{"copied":"a\nb\n","length":"4","binary":"00 ff","empty":"","stopped":true}'
    capture "stdinput-2-$mode" "./stdinput-$mode" --args-file stdinput-2.json
    test "$(cat "stdinput-2-$mode.status")" = 0
    test "$(tr -s ' ' <"stdinput-2-$mode.out")" = '{"copied":"a\u0000b","length":"3","binary":"00 ff","empty":"","stopped":true}'
    capture "stdinput-3-$mode" "./stdinput-$mode" --args-file stdinput-3.json
    test "$(cat "stdinput-3-$mode.status")" = 0
    test "$(tr -s ' ' <"stdinput-3-$mode.out")" = '{"copied":"","length":"0","binary":"00 ff","empty":"","stopped":true}'
    capture "stdinput-ignored-$mode" "./stdinput-$mode" --args-file stdinput-long.json
    test "$(cat "stdinput-ignored-$mode.status")" = 0
    test "$(tr -s ' ' <"stdinput-ignored-$mode.out")" = '{"copied":"","length":"0","binary":"00 ff","empty":"","stopped":true}'
done
for result in 0 1 2 3 ignored; do
    compare "stdinput-$result-merged" "stdinput-$result-objects"
done

# Check paths before starting a command or evaluating its output.
cat >pathcheck.rcl <<'EOF'
param flag: string

defaults for exec: creates: flag

exec.read "echo run" as item, output: result.text
exec ["echo", "second"] as again, removes: flag, creates: "not-here"

exec ["/bin/sh", "-c", "echo ran > pathcheck-unexpected"], creates: "pathcheck-link"

output:
    first: item.status
    second: again.status
    value: item.output ?? "-"
    text: again.text ?? "-"
    attempts: [item.attempts, again.attempts]
    changed: item.changed
EOF
printf 'exists' >pathcheck-existing
ln -sf pathcheck-absent pathcheck-link
offline "$runcil" fmt --check pathcheck.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "pathcheck-$mode" pathcheck.rcl
    capture "pathcheck-exists-$mode" "./pathcheck-$mode" --flag pathcheck-existing
    test "$(cat "pathcheck-exists-$mode.status")" = 0
    test "$(cat "pathcheck-exists-$mode.out")" = '{"first":"skipped","second":"success","value":"-","text":"second","attempts":[0,1],"changed":false}'
    capture "pathcheck-absent-$mode" "./pathcheck-$mode" --flag pathcheck-absent
    test "$(cat "pathcheck-absent-$mode.status")" = 0
    test "$(cat "pathcheck-absent-$mode.out")" = '{"first":"success","second":"skipped","value":"run","text":"-","attempts":[1,0],"changed":false}'
    capture "pathcheck-link-$mode" "./pathcheck-$mode" --flag pathcheck-link
    test "$(cat "pathcheck-link-$mode.status")" = 0
    test "$(cat "pathcheck-link-$mode.out")" = '{"first":"skipped","second":"success","value":"-","text":"second","attempts":[0,1],"changed":false}'
    capture "pathcheck-invalid-$mode" "./pathcheck-$mode" --flag ''
    test "$(cat "pathcheck-invalid-$mode.status")" = 1
    test ! -s "pathcheck-invalid-$mode.out"
    grep -F 'RCL4005' "pathcheck-invalid-$mode.err" >/dev/null
    test ! -e pathcheck-unexpected
done
for result in exists absent link invalid; do
    compare "pathcheck-$result-merged" "pathcheck-$result-objects"
done

cat >conditions.rcl <<'EOF'
param raw: string = "invalid"
param enabled: bool = false

exec.read ["echo", "$(parse[int](raw))"] as a when enabled
exec.read ["echo", "$(parse[int](raw))"] as b, when: enabled
exec as c when not enabled, cmd: ["echo", "fallback"], readOnly: true

output:
    states: [a.status, b.status, c.status]
    text: [a.text ?? "-", b.text ?? "-", c.text ?? "-"]
EOF
printf '%s\n' '{}' >conditions-0.json
printf '%s\n' '{"enabled":true,"raw":"42"}' >conditions-1.json
offline "$runcil" fmt --check conditions.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "conditions-$mode" conditions.rcl
    capture "conditions-0-$mode" "./conditions-$mode" --args-file conditions-0.json
    test "$(cat "conditions-0-$mode.status")" = 0
    test "$(cat "conditions-0-$mode.out")" = '{"states":["skipped","skipped","success"],"text":["-","-","fallback"]}'
    capture "conditions-1-$mode" "./conditions-$mode" --args-file conditions-1.json
    test "$(cat "conditions-1-$mode.status")" = 0
    test "$(cat "conditions-1-$mode.out")" = '{"states":["success","success","skipped"],"text":["42","42","-"]}'
done
for result in 0 1; do
    compare "conditions-$result-merged" "conditions-$result-objects"
done

# Prefix properties belong to the step after them; directives reach no plan.
cat >prefixes.rcl <<'EOF'
param enabled: bool = true

@build: true
@nolint(shell-in-exec): "Reads the environment of the command"
@[env.NAME]: "Ada"
@[output]: string = result.text
exec.read ["/bin/sh", "-c", 'printf "%s" "$NAME"'] as greeting

@[cmd]: ["echo", "fallback"]
@[readOnly]: true
exec as other when not enabled

output: [greeting.output, other.status]
EOF
offline "$runcil" fmt --check prefixes.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "prefixes-$mode" prefixes.rcl
    capture "prefixes-on-$mode" "./prefixes-$mode"
    test "$(cat "prefixes-on-$mode.status")" = 0
    test "$(cat "prefixes-on-$mode.out")" = '["Ada","skipped"]'
    capture "prefixes-off-$mode" "./prefixes-$mode" --enabled=false
    test "$(cat "prefixes-off-$mode.status")" = 0
    test "$(cat "prefixes-off-$mode.out")" = '["Ada","success"]'
done
for result in on off; do
    compare "prefixes-$result-merged" "prefixes-$result-objects"
done

cat >dyncompare.rcl <<'EOF'
type Item:
    name: string
    count?: int?

param item: Item
param other: Item?
param raw: any
param groups: map[list[Item?]]
param slots: map[int]?

output:
    same: item == raw
    different: raw != item
    optional: raw == other
    list: [item] == raw
    map: raw == groups
    empty: {} == slots
    nested: [slots] != [{}]
EOF
printf '%s\n' '{"item":{"name":"api"},"other":{"name":"api","count":null},"raw":{"name":"api"},"groups":{"prod":[{"name":"api"},null]},"slots":{}}' >dyncompare-0.json
printf '%s\n' '{"item":{"name":"api"},"other":{"name":"api","count":null},"raw":{"name":"api","count":null},"groups":{"prod":[{"name":"api"},null]},"slots":null}' >dyncompare-1.json
printf '%s\n' '{"item":{"name":"api"},"other":null,"raw":null,"groups":{"prod":[{"name":"api"},null]},"slots":{"id":5}}' >dyncompare-2.json
printf '%s\n' '{"item":{"name":"api"},"other":{"name":"api","count":null},"raw":[{"name":"api"}],"groups":{"prod":[{"name":"api"},null]},"slots":{}}' >dyncompare-3.json
printf '%s\n' '{"item":{"name":"api"},"other":{"name":"api","count":null},"raw":{"prod":[{"name":"api"},null]},"groups":{"prod":[{"name":"api"},null]},"slots":null}' >dyncompare-4.json
printf '%s\n' '{"item":{"name":"api"},"other":{"name":"api","count":null},"raw":{"name":"api","count":0},"groups":{"prod":[{"name":"api"},null]},"slots":{"id":5}}' >dyncompare-5.json
offline "$runcil" fmt --check dyncompare.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "dyncompare-$mode" dyncompare.rcl
    capture "dyncompare-0-$mode" "./dyncompare-$mode" --args-file dyncompare-0.json
    test "$(cat "dyncompare-0-$mode.status")" = 0
    test "$(cat "dyncompare-0-$mode.out")" = '{"same":true,"different":false,"optional":false,"list":false,"map":false,"empty":true,"nested":false}'
    capture "dyncompare-1-$mode" "./dyncompare-$mode" --args-file dyncompare-1.json
    test "$(cat "dyncompare-1-$mode.status")" = 0
    test "$(cat "dyncompare-1-$mode.out")" = '{"same":false,"different":true,"optional":true,"list":false,"map":false,"empty":false,"nested":true}'
    capture "dyncompare-2-$mode" "./dyncompare-$mode" --args-file dyncompare-2.json
    test "$(cat "dyncompare-2-$mode.status")" = 0
    test "$(cat "dyncompare-2-$mode.out")" = '{"same":false,"different":true,"optional":true,"list":false,"map":false,"empty":false,"nested":true}'
    capture "dyncompare-3-$mode" "./dyncompare-$mode" --args-file dyncompare-3.json
    test "$(cat "dyncompare-3-$mode.status")" = 0
    test "$(cat "dyncompare-3-$mode.out")" = '{"same":false,"different":true,"optional":false,"list":true,"map":false,"empty":true,"nested":false}'
    capture "dyncompare-4-$mode" "./dyncompare-$mode" --args-file dyncompare-4.json
    test "$(cat "dyncompare-4-$mode.status")" = 0
    test "$(cat "dyncompare-4-$mode.out")" = '{"same":false,"different":true,"optional":false,"list":false,"map":true,"empty":false,"nested":true}'
    capture "dyncompare-5-$mode" "./dyncompare-$mode" --args-file dyncompare-5.json
    test "$(cat "dyncompare-5-$mode.status")" = 0
    test "$(cat "dyncompare-5-$mode.out")" = '{"same":false,"different":true,"optional":false,"list":false,"map":false,"empty":false,"nested":true}'
done
for result in 0 1 2 3 4 5; do
    compare "dyncompare-$result-merged" "dyncompare-$result-objects"
done

cat >unified.rcl <<'EOF'
type Left:
    name: string
    count?: int
    note: string? = null
type Right:
    note?: string?
    count: int?
    name: string?

param left: Left
param right: Right
param optional: Left?
param choose: bool

values:
    list: [left, right]
    chosen: left if choose else right
    preferred: optional ?? right
    branch: match choose
        true: right
        else: left
    one: id: 1, empty: null
    two: empty: null, id: 2

output:
    items: list
    names: [list[0].name, list[1].name]
    chosen: chosen
    chosenCount: chosen.count
    branch: branch
    preferred: preferred
    merged: concat([left], [right])
    nulls: [one, two]
EOF
printf '%s\n' '{"left":{"name":"api"},"right":{"name":"log","count":null},"optional":null,"choose":true}' >unified-0.json
printf '%s\n' '{"left":{"name":"db","count":0,"note":"x"},"right":{"name":null,"note":null,"count":2},"optional":{"name":"choice","count":9},"choose":false}' >unified-1.json
offline "$runcil" fmt --check unified.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "unified-$mode" unified.rcl
    capture "unified-0-$mode" "./unified-$mode" --args-file unified-0.json
    test "$(cat "unified-0-$mode.status")" = 0
    test "$(cat "unified-0-$mode.out")" = '{"items":[{"name":"api","note":null},{"name":"log","count":null}],"names":["api","log"],"chosen":{"name":"api","note":null},"branch":{"count":null,"name":"log"},"preferred":{"name":"log","count":null},"merged":[{"name":"api","note":null},{"name":"log","count":null}],"nulls":[{"id":1,"empty":null},{"id":2,"empty":null}]}'
    capture "unified-1-$mode" "./unified-$mode" --args-file unified-1.json
    test "$(cat "unified-1-$mode.status")" = 0
    test "$(cat "unified-1-$mode.out")" = '{"items":[{"name":"db","count":0,"note":"x"},{"name":null,"count":2,"note":null}],"names":["db",null],"chosen":{"name":null,"count":2,"note":null},"chosenCount":2,"branch":{"note":"x","count":0,"name":"db"},"preferred":{"name":"choice","count":9,"note":null},"merged":[{"name":"db","count":0,"note":"x"},{"name":null,"count":2,"note":null}],"nulls":[{"id":1,"empty":null},{"id":2,"empty":null}]}'
done
for result in 0 1; do
    compare "unified-$result-merged" "unified-$result-objects"
done

cat >assignments.rcl <<'EOF'
type Data:
    name: string
    count: int
    note?: string?
type View:
    count: int?
    name: any
    extra?: bool
    note?: string?
type Source:
    rows: map[list[Data?]]
type Target:
    rows: map[list[View?]]
    info?: string
type Box:
    data: any
    view: View

param row: Data
param source: Source
param view: View = row
param goal: Target = source
param data: any = source
param rows: list[any] = [row]

values:
    box: Box:
        data: row
        view: row

output:
    view: view
    count: view.count
    name: view.name
    target: goal
    nested: data.rows.prod[0].name
    first: rows[0].count
    box: box
    copied: box.data.name
    tag: box.data.note
    reversed: reverse[View]([row])
    original: row
EOF
printf '%s\n' '{"row":{"name":"main","count":7},"source":{"rows":{"prod":[{"name":"db","count":2,"note":null},null]}}}' >assignments-0.json
printf '%s\n' '{"row":{"name":"web","count":0,"note":null},"source":{"rows":{"prod":[null]}}}' >assignments-1.json
printf '%s\n' '{"row":{"name":"host","count":-1,"note":"keep"},"source":{"rows":{"prod":[]}}}' >assignments-2.json
printf '%s\n' '{"row":{"name":"original","count":5},"source":{"rows":{}},"view":{"name":"custom","count":null,"extra":true}}' >assignments-3.json
offline "$runcil" fmt --check assignments.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "assignments-$mode" assignments.rcl
    capture "assignments-0-$mode" "./assignments-$mode" --args-file assignments-0.json
    test "$(cat "assignments-0-$mode.status")" = 0
    test "$(cat "assignments-0-$mode.out")" = '{"view":{"count":7,"name":"main"},"count":7,"name":"main","target":{"rows":{"prod":[{"count":2,"name":"db","note":null},null]}},"nested":"db","first":7,"box":{"data":{"count":7,"name":"main"},"view":{"count":7,"name":"main"}},"copied":"main","reversed":[{"count":7,"name":"main"}],"original":{"name":"main","count":7}}'
    capture "assignments-1-$mode" "./assignments-$mode" --args-file assignments-1.json
    test "$(cat "assignments-1-$mode.status")" = 0
    test "$(cat "assignments-1-$mode.out")" = '{"view":{"count":0,"name":"web","note":null},"count":0,"name":"web","target":{"rows":{"prod":[null]}},"first":0,"box":{"data":{"count":0,"name":"web","note":null},"view":{"count":0,"name":"web","note":null}},"copied":"web","tag":null,"reversed":[{"count":0,"name":"web","note":null}],"original":{"name":"web","count":0,"note":null}}'
    capture "assignments-2-$mode" "./assignments-$mode" --args-file assignments-2.json
    test "$(cat "assignments-2-$mode.status")" = 0
    test "$(cat "assignments-2-$mode.out")" = '{"view":{"count":-1,"name":"host","note":"keep"},"count":-1,"name":"host","target":{"rows":{"prod":[]}},"first":-1,"box":{"data":{"count":-1,"name":"host","note":"keep"},"view":{"count":-1,"name":"host","note":"keep"}},"copied":"host","tag":"keep","reversed":[{"count":-1,"name":"host","note":"keep"}],"original":{"name":"host","count":-1,"note":"keep"}}'
    capture "assignments-3-$mode" "./assignments-$mode" --args-file assignments-3.json
    test "$(cat "assignments-3-$mode.status")" = 0
    test "$(cat "assignments-3-$mode.out")" = '{"view":{"count":null,"name":"custom","extra":true},"count":null,"name":"custom","target":{"rows":{}},"first":5,"box":{"data":{"count":5,"name":"original"},"view":{"count":5,"name":"original"}},"copied":"original","reversed":[{"count":5,"name":"original"}],"original":{"name":"original","count":5}}'
done
for result in 0 1 2 3; do
    compare "assignments-$result-merged" "assignments-$result-objects"
done

# Instantiate nested generic records and keep the written types in CLI help.
cat >generic.rcl <<'EOF'
type Pair[A, B]:
    left: A
    right: B
type Page[T]:
    items: list[T]
    next?: string?
type Server:
    host: string
    port: int = 80
type Labeled[T]:
    embed T
    label: string = "primary"

param page: Page[Labeled[Server]]
param resultPair: Pair[Page[int], Pair[bool, string?]]

values:
    copy: Pair[Page[int], Pair[bool, string?]]:
        left.items: [7]
        right: left: true, right: null
    patch: partial[Labeled[Server]]:
        host: "db"

output:
    servers: page
    provided: resultPair
    copy: copy
    patch: patch
    first: page.items[0].host
EOF
printf '%s\n' '{"page":{"items":[{"host":"db"},{"host":"web","port":443,"label":"other"}],"next":null},"resultPair":{"left":{"items":[1,2]},"right":{"left":false,"right":"ok"}}}' >generic-0.json
printf '%s\n' '{"page":{"items":[{"host":"s"}]},"resultPair":{"left":{"items":[1,2]},"right":{"left":false,"right":"ok"}}}' >generic-1.json
printf '%s\n' '{"page":{"items":[{}]},"resultPair":{"left":{"items":[1,2]},"right":{"left":false,"right":"ok"}}}' >generic-2.json
printf '%s\n' '{"page":{"items":[{"host":"db"},{"host":"web","port":443,"label":"other"}],"next":null},"resultPair":{"left":{"items":["bad"]},"right":{"left":false,"right":null}}}' >generic-3.json
printf '%s\n' '{"page":{"items":[{"host":"db"},{"host":"web","port":443,"label":"other"}],"next":null},"resultPair":{"left":{"items":[3]},"right":{"left":false}}}' >generic-4.json
offline "$runcil" fmt --check generic.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "generic-$mode" generic.rcl
    ln -sf "generic-$mode" generic-run
    capture "generic-help-$mode" ./generic-run --help
    test "$(cat "generic-help-$mode.status")" = 0
    grep -F -- '--result-pair <Pair[Page[int], Pair[bool, string?]]>' "generic-help-$mode.out" >/dev/null
    capture "generic-all-$mode" ./generic-run --args-file generic-0.json
    test "$(cat "generic-all-$mode.status")" = 0
    test "$(cat "generic-all-$mode.out")" = '{"servers":{"items":[{"host":"db","port":80,"label":"primary"},{"host":"web","port":443,"label":"other"}],"next":null},"provided":{"left":{"items":[1,2]},"right":{"left":false,"right":"ok"}},"copy":{"left":{"items":[7]},"right":{"left":true,"right":null}},"patch":{"host":"db"},"first":"db"}'
    capture "generic-defaults-$mode" ./generic-run --args-file generic-1.json
    test "$(cat "generic-defaults-$mode.status")" = 0
    test "$(cat "generic-defaults-$mode.out")" = '{"servers":{"items":[{"host":"s","port":80,"label":"primary"}]},"provided":{"left":{"items":[1,2]},"right":{"left":false,"right":"ok"}},"copy":{"left":{"items":[7]},"right":{"left":true,"right":null}},"patch":{"host":"db"},"first":"s"}'
    capture "generic-missing-$mode" ./generic-run --args-file generic-2.json
    test "$(cat "generic-missing-$mode.status")" = 2
    test ! -s "generic-missing-$mode.out"
    grep -F 'RCL6103 /page/items/0/host:' "generic-missing-$mode.err" >/dev/null
    capture "generic-number-$mode" ./generic-run --args-file generic-3.json
    test "$(cat "generic-number-$mode.status")" = 2
    test ! -s "generic-number-$mode.out"
    grep -F 'RCL6103 /resultPair/left/items/0:' "generic-number-$mode.err" >/dev/null
    capture "generic-right-$mode" ./generic-run --args-file generic-4.json
    test "$(cat "generic-right-$mode.status")" = 2
    test ! -s "generic-right-$mode.out"
    grep -F 'RCL6103 /resultPair/right/right:' "generic-right-$mode.err" >/dev/null
done
for result in help all defaults missing number right; do
    compare "generic-$result-merged" "generic-$result-objects"
done

# Partial records keep explicit null and the full schema of nested records.
cat >partial.rcl <<'EOF'
type Node:
    id: int
    address: Address
    enabled: bool = true
    label?: string?
type Address:
    city: string
    port: int = 80
type Patch:
    embed partial[Node]
    stamp: int
type Change:
    before: Node
    after: partial[Node]

param nodes: list[partial[Node]]
param config: partial[Node]
param patch: Patch

values:
    first: partial[Node]:
        label: null
        id: 8

output:
    nodes: nodes
    config: config
    patch: patch
    first: first
    decoded: json.decode[partial[Node]]("{}")
EOF
printf '%s\n' '{"nodes":[{},{"id":7,"label":null}],"config":{},"patch":{"stamp":42}}' >partial-0.json
printf '%s\n' '{"nodes":[],"config":{"address":{"city":"Chicago"},"label":null},"patch":{"stamp":3,"enabled":false}}' >partial-1.json
printf '%s\n' '{"nodes":[],"config":{"address":{}},"patch":{"stamp":3}}' >partial-2.json
printf '%s\n' '{"nodes":[],"config":{"id":null},"patch":{"stamp":1}}' >partial-3.json
printf '%s\n' '{"nodes":[{"bad":true}],"config":{},"patch":{"stamp":1}}' >partial-4.json
offline "$runcil" fmt --check partial.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "partial-$mode" partial.rcl
    # Keep argv[0] stable in argument diagnostics.
    ln -sf "partial-$mode" partial-run
    capture "partial-missing-$mode" ./partial-run --args-file partial-0.json
    test "$(cat "partial-missing-$mode.status")" = 0
    test "$(cat "partial-missing-$mode.out")" = '{"nodes":[{},{"id":7,"label":null}],"config":{},"patch":{"stamp":42},"first":{"id":8,"label":null},"decoded":{}}'
    capture "partial-nested-$mode" ./partial-run --args-file partial-1.json
    test "$(cat "partial-nested-$mode.status")" = 0
    test "$(cat "partial-nested-$mode.out")" = '{"nodes":[],"config":{"address":{"city":"Chicago","port":80},"label":null},"patch":{"enabled":false,"stamp":3},"first":{"id":8,"label":null},"decoded":{}}'
    capture "partial-required-$mode" ./partial-run --args-file partial-2.json
    test "$(cat "partial-required-$mode.status")" = 2
    test ! -s "partial-required-$mode.out"
    grep -F 'RCL6103 /config/address/city:' "partial-required-$mode.err" >/dev/null
    capture "partial-null-$mode" ./partial-run --args-file partial-3.json
    test "$(cat "partial-null-$mode.status")" = 2
    test ! -s "partial-null-$mode.out"
    grep -F 'RCL6103 /config/id:' "partial-null-$mode.err" >/dev/null
    capture "partial-extra-$mode" ./partial-run --args-file partial-4.json
    test "$(cat "partial-extra-$mode.status")" = 2
    test ! -s "partial-extra-$mode.out"
    grep -F 'RCL6103 /nodes/0/bad:' "partial-extra-$mode.err" >/dev/null
done
for result in missing nested required null extra; do
    compare "partial-$result-merged" "partial-$result-objects"
done

# Explicit fields win over forwarding. Only missing values use a receiving default.
cat >forwarded.rcl <<'EOF'
type Source:
    a: int
    b?: int
    c: int = 3
type Target:
    a: int
    b: int = 5
    c: int = 6
type Server:
    port: int? = 80
type Config:
    base: Server
    absent?: int?
    clear?: int?

param s: Source
param config: Config

values:
    t: Target:
        forward s except [c]
    u: Target:
        forward s only [a, b]
        a: 9
    first: Server:
        port: config.absent
        forward config.base
    second: Server:
        forward config.base
        port: config.clear
    third: Server:
        forward resolved

    resolved: config.base

output:
    selection: [t, u]
    precedence: [first, second, third]
EOF
printf '%s\n' '{"s":{"a":1},"config":{"base":{"port":443},"clear":null}}' >forwarded-basic.json
printf '%s\n' '{"s":{"a":4,"b":0,"c":1},"config":{"base":{"port":null},"absent":90}}' >forwarded-null.json
printf '%s\n' '{"s":{"a":6,"b":12},"config":{"base":{},"absent":null,"clear":25}}' >forwarded-supplied.json
offline "$runcil" fmt --check forwarded.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "forwarded-$mode" forwarded.rcl
    capture "forwarded-basic-$mode" "./forwarded-$mode" --args-file forwarded-basic.json
    test "$(cat "forwarded-basic-$mode.status")" = 0
    test "$(cat "forwarded-basic-$mode.out")" = '{"selection":[{"a":1,"b":5,"c":6},{"a":9,"b":5,"c":6}],"precedence":[{"port":80},{"port":null},{"port":443}]}'
    capture "forwarded-null-$mode" "./forwarded-$mode" --args-file forwarded-null.json
    test "$(cat "forwarded-null-$mode.status")" = 0
    test "$(cat "forwarded-null-$mode.out")" = '{"selection":[{"a":4,"b":0,"c":6},{"a":9,"b":0,"c":6}],"precedence":[{"port":90},{"port":80},{"port":null}]}'
    capture "forwarded-supplied-$mode" "./forwarded-$mode" --args-file forwarded-supplied.json
    test "$(cat "forwarded-supplied-$mode.status")" = 0
    test "$(cat "forwarded-supplied-$mode.out")" = '{"selection":[{"a":6,"b":12,"c":6},{"a":9,"b":12,"c":6}],"precedence":[{"port":null},{"port":25},{"port":80}]}'
done
for result in basic null supplied; do
    compare "forwarded-$result-merged" "forwarded-$result-objects"
done

# Test keys independently of their values. An index error belongs to the bracket.
cat >access.rcl <<'EOF'
param index: int
param key: string

values:
    ports: [80, 443]
    labels: map[int?]:
        "http": 80
        "disabled": null

output:
    selected: ports[index]
    secure: ports[index] in [443, 8443]
    known: key in labels
    other: key not in labels
    empty: index in []
EOF
offline "$runcil" fmt --check access.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "access-$mode" access.rcl
    capture "access-present-$mode" "./access-$mode" --index 1 --key disabled
    test "$(cat "access-present-$mode.status")" = 0
    test "$(cat "access-present-$mode.out")" = '{"selected":443,"secure":true,"known":true,"other":false,"empty":false}'
    capture "access-absent-$mode" "./access-$mode" --index 0 --key missing
    test "$(cat "access-absent-$mode.status")" = 0
    test "$(cat "access-absent-$mode.out")" = '{"selected":80,"secure":false,"known":false,"other":true,"empty":false}'
    capture "access-negative-$mode" "./access-$mode" --index=-1 --key http
    test "$(cat "access-negative-$mode.status")" = 1
    test ! -s "access-negative-$mode.out"
    grep -F 'RCL4004 IndexOutOfRange at access.rcl:11:20' "access-negative-$mode.err" >/dev/null
    capture "access-too-high-$mode" "./access-$mode" --index 2 --key http
    test "$(cat "access-too-high-$mode.status")" = 1
    test ! -s "access-too-high-$mode.out"
    grep -F 'RCL4004 IndexOutOfRange at access.rcl:11:20' "access-too-high-$mode.err" >/dev/null
done
for result in present absent negative too-high; do
    compare "access-$result-merged" "access-$result-objects"
done

# Resolve defaults after dependencies and keep caller inputs separate.
cat >folded.rcl <<'EOF'
param fallback = 7
param enabled = true
values:
    n: 1 + 2
    whenBuilt: parse[datetime]("1969-12-31T23:59:59.999999999Z")
    raw: hex.decode("00ff80")
    missingItem: first(drop([42], 1))
    data: json.decode('{"list":[null,1,"x"],"map":{"v":2}}')
    span: 2s + 1ns
    fraction: 3.0 / 2.0
output:
    n
    instant: "$(whenBuilt)"
    raw: hex.encode(raw)
    absent: missingItem
    chosen: missingItem ?? fallback
    data
    span: "$(span)"
    fraction
    projected: [n + x for x in reverse([1, 2])]
    skipped: fallback if enabled else parse[int]("18")
EOF
printf '%s\n' '{}' >folded-0.json
printf '%s\n' '{"fallback":11,"enabled":false}' >folded-1.json
offline "$runcil" fmt --check folded.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "folded-$mode" folded.rcl
    capture "folded-0-$mode" "./folded-$mode" --args-file folded-0.json
    test "$(cat "folded-0-$mode.status")" = 0
    test "$(cat "folded-0-$mode.out")" = '{"n":3,"instant":"1969-12-31T23:59:59.999999999Z","raw":"00ff80","chosen":7,"data":{"list":[null,1,"x"],"map":{"v":2}},"span":"2s1ns","fraction":1.5,"projected":[5,4],"skipped":7}'
    capture "folded-1-$mode" "./folded-$mode" --args-file folded-1.json
    test "$(cat "folded-1-$mode.status")" = 0
    test "$(cat "folded-1-$mode.out")" = '{"n":3,"instant":"1969-12-31T23:59:59.999999999Z","raw":"00ff80","chosen":11,"data":{"list":[null,1,"x"],"map":{"v":2}},"span":"2s1ns","fraction":1.5,"projected":[5,4],"skipped":18}'
done
for result in 0 1; do
    compare "folded-$result-merged" "folded-$result-objects"
done

# The lookup and condition must have identical observable results with
# constant evaluation left to the native program. Share the build cache.
for mode in merged objects; do
    env -i PATH="$work/path" RUNCIL_OFFLINE=1 RUNCIL_CACHE="$work/cache" RUNCIL_FOLD=off "$runcil" build --link "$mode" -o "computed-$mode" folded.rcl
    for result in 0 1; do
        capture "computed-$result-$mode" "./computed-$mode" --args-file "folded-$result.json"
        compare "folded-$result-$mode" "computed-$result-$mode"
    done
    if cmp -s "folded-$mode" "computed-$mode"; then
        echo "folding switch reused the same artifact" >&2
        exit 1
    fi
done

cat >literals.rcl <<'EOF'
param name = "web"
param ports = [80, 443]
param label: string? = null
output:
    scalar: name
    one: {name}
    details: {name, label, supplied: args.name}
    listeners: [{name, port, tls: port == 443} for port in ports]
    empty: map[int] {}
EOF
printf '%s\n' '{}' >literals-0.json
printf '%s\n' '{"name":"edge","ports":[],"label":"stable"}' >literals-1.json
printf '%s\n' '{"name":"api","ports":[8080]}' >literals-2.json
printf '%s\n' '{"name":"db","ports":[443],"label":null}' >literals-3.json
offline "$runcil" fmt --check literals.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "literals-$mode" literals.rcl
    capture "literals-0-$mode" "./literals-$mode" --args-file literals-0.json
    test "$(cat "literals-0-$mode.status")" = 0
    test "$(cat "literals-0-$mode.out")" = '{"scalar":"web","one":{"name":"web"},"details":{"name":"web","label":null},"listeners":[{"name":"web","port":80,"tls":false},{"name":"web","port":443,"tls":true}],"empty":{}}'
    capture "literals-1-$mode" "./literals-$mode" --args-file literals-1.json
    test "$(cat "literals-1-$mode.status")" = 0
    test "$(cat "literals-1-$mode.out")" = '{"scalar":"edge","one":{"name":"edge"},"details":{"name":"edge","label":"stable","supplied":"edge"},"listeners":[],"empty":{}}'
    capture "literals-2-$mode" "./literals-$mode" --args-file literals-2.json
    test "$(cat "literals-2-$mode.status")" = 0
    test "$(cat "literals-2-$mode.out")" = '{"scalar":"api","one":{"name":"api"},"details":{"name":"api","label":null,"supplied":"api"},"listeners":[{"name":"api","port":8080,"tls":false}],"empty":{}}'
    capture "literals-3-$mode" "./literals-$mode" --args-file literals-3.json
    test "$(cat "literals-3-$mode.status")" = 0
    test "$(cat "literals-3-$mode.out")" = '{"scalar":"db","one":{"name":"db"},"details":{"name":"db","label":null,"supplied":"db"},"listeners":[{"name":"db","port":443,"tls":true}],"empty":{}}'
done
for result in 0 1 2 3; do
    compare "literals-$result-merged" "literals-$result-objects"
done

cat >projection.rcl <<'EOF'
param ports = ["443", "bad", "80"]
param accepted = [parse[int](s) for s in ports when s != "bad"]
param hosts: list[string?] = ["db", null, "web"]
param rows: list[list[int]] = [[1, 2], [3]]
param labels: map[string] = {}

output:
    values: accepted
    hosts: join([upper(h) for h in hosts when h has value], ",")
    grid: [[n * 2 for n in row] for row in rows]
    tags: [v for v in labels]
    none: [n for n in accepted when false]
EOF
printf '%s\n' '{}' >projection-0.json
printf '%s\n' '{"ports":[],"hosts":[],"rows":[],"labels":{"z":"last","a":"first"}}' >projection-1.json
printf '%s\n' '{"ports":["bad","0","12","bad"],"hosts":[null,"app"],"rows":[[],[5,4]]}' >projection-2.json
printf '%s\n' '{"ports":["oops"],"accepted":[100]}' >projection-3.json
offline "$runcil" fmt --check projection.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "projection-$mode" projection.rcl
    capture "projection-0-$mode" "./projection-$mode" --args-file projection-0.json
    test "$(cat "projection-0-$mode.status")" = 0
    test "$(cat "projection-0-$mode.out")" = '{"values":[443,80],"hosts":"DB,WEB","grid":[[2,4],[6]],"tags":[],"none":[]}'
    capture "projection-1-$mode" "./projection-$mode" --args-file projection-1.json
    test "$(cat "projection-1-$mode.status")" = 0
    test "$(cat "projection-1-$mode.out")" = '{"values":[],"hosts":"","grid":[],"tags":["first","last"],"none":[]}'
    capture "projection-2-$mode" "./projection-$mode" --args-file projection-2.json
    test "$(cat "projection-2-$mode.status")" = 0
    test "$(cat "projection-2-$mode.out")" = '{"values":[0,12],"hosts":"APP","grid":[[],[10,8]],"tags":[],"none":[]}'
    capture "projection-3-$mode" "./projection-$mode" --args-file projection-3.json
    test "$(cat "projection-3-$mode.status")" = 0
    test "$(cat "projection-3-$mode.out")" = '{"values":[100],"hosts":"DB,WEB","grid":[[2,4],[6]],"tags":[],"none":[]}'
    capture "projection-failure-$mode" "./projection-$mode" --ports oops
    test "$(cat "projection-failure-$mode.status")" = 1
    test ! -s "projection-failure-$mode.out"
    grep -F 'RCL4006 ConversionFailed at projection.rcl:2:19' "projection-failure-$mode.err" >/dev/null
done
for result in 0 1 2 3 failure; do
    compare "projection-$result-merged" "projection-$result-objects"
done

cat >inferred.rcl <<'EOF'
## Hosts in deployment order.
primary param hosts = ["web"]
## Listen on this port.
param port = parse[int](raw)
param next = port + 1
param raw = "80"

template banner:
    param app = "web"
    param n = 80

    text: "$app:$n"

output:
    supplied: args.port is present
    bound: params.port
    next: next
    hosts: hosts
    service: render(banner, n: port)
EOF
printf '%s\n' '{"port":9000,"raw":"bad","hosts":["first","last"]}' >inferred-0.json
offline "$runcil" fmt --check inferred.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "inferred-$mode" inferred.rcl
    ln -sf "inferred-$mode" inferred-run
    capture "inferred-help-$mode" ./inferred-run --help
    test "$(cat "inferred-help-$mode.status")" = 0
    grep -F -- '--port <int>  (default: parse[int](raw))' "inferred-help-$mode.out" >/dev/null
    grep -F -- '--hosts <list[string]>  (positional,' "inferred-help-$mode.out" >/dev/null
    grep -F 'Listen on this port.' "inferred-help-$mode.out" >/dev/null
    capture "inferred-0-$mode" ./inferred-run --args-file inferred-0.json
    test "$(cat "inferred-0-$mode.status")" = 0
    test "$(cat "inferred-0-$mode.out")" = '{"supplied":true,"bound":9000,"next":9001,"hosts":["first","last"],"service":"web:9000"}'
    capture "inferred-defaults-$mode" ./inferred-run
    test "$(cat "inferred-defaults-$mode.status")" = 0
    test "$(cat "inferred-defaults-$mode.out")" = '{"supplied":false,"bound":80,"next":81,"hosts":["web"],"service":"web:80"}'
    capture "inferred-override-$mode" ./inferred-run --port 88 --raw bad a b
    test "$(cat "inferred-override-$mode.status")" = 0
    test "$(cat "inferred-override-$mode.out")" = '{"supplied":true,"bound":88,"next":89,"hosts":["a","b"],"service":"web:88"}'
    capture "inferred-invalid-$mode" ./inferred-run --port text
    test "$(cat "inferred-invalid-$mode.status")" = 2
    test ! -s "inferred-invalid-$mode.out"
    grep -F -- '--port: "text" is not a value of the type int' "inferred-invalid-$mode.err" >/dev/null
done
for result in help 0 defaults override invalid; do
    compare "inferred-$result-merged" "inferred-$result-objects"
done

cat >computed.rcl <<'EOF'
param port: int = params.base + 1
param next: int = port + 1
param supplied: int = args.base ?? 0
param again: string = args.again ?? "auto"
param base: int = parse[int](raw)
param raw: string = "80"

output:
    values: params
    inputs: args
EOF
offline "$runcil" fmt --check computed.rcl
for mode in merged objects; do
    offline "$runcil" build --link "$mode" -o "computed-$mode" computed.rcl
    capture "computed-defaults-$mode" "./computed-$mode"
    test "$(cat "computed-defaults-$mode.status")" = 0
    test "$(cat "computed-defaults-$mode.out")" = '{"values":{"port":81,"next":82,"supplied":0,"again":"auto","base":80,"raw":"80"},"inputs":{}}'
    capture "computed-skip-$mode" "./computed-$mode" --base 443 --raw bad
    test "$(cat "computed-skip-$mode.status")" = 0
    test "$(cat "computed-skip-$mode.out")" = '{"values":{"port":444,"next":445,"supplied":443,"again":"auto","base":443,"raw":"bad"},"inputs":{"base":443,"raw":"bad"}}'
    capture "computed-override-$mode" "./computed-$mode" --port 20 --base 9 --again done
    test "$(cat "computed-override-$mode.status")" = 0
    test "$(cat "computed-override-$mode.out")" = '{"values":{"port":20,"next":21,"supplied":9,"again":"done","base":9,"raw":"80"},"inputs":{"port":20,"again":"done","base":9}}'
    capture "computed-error-$mode" "./computed-$mode" --raw bad
    test "$(cat "computed-error-$mode.status")" = 1
    test ! -s "computed-error-$mode.out"
    grep -F 'RCL4006 ConversionFailed at computed.rcl:5:19' "computed-error-$mode.err" >/dev/null
done
for result in defaults skip override error; do
    compare "computed-$result-merged" "computed-$result-objects"
done

# Select one physical file three ways. Keep the first spelling in reports.
ln -s other.rcl suite/alias.rcl
ln suite/other.rcl suite/hard.rcl
capture aliases "$runcil" test count.rcl suite/other.rcl suite
compare suite-first aliases

# Resolve each path from its declaring module, keep test inputs out of
# the executable, and invalidate a cached run after a dependency changes.
mkdir -p cards
cat >card.rcl <<'EOF'
import "./cards/view.rcl"

output: render(view.welcome)
EOF
cat >cards/view.rcl <<'EOF'
import "../name.rcl" as names

template welcome:
    text: render(names.label)
EOF
cat >name.rcl <<'EOF'
template label:
    text: "Ada"

test "only in the library":
    template: label
    expect: "wrong"

exec ["unreachable"]
EOF
capture original "$runcil" run card.rcl
test "$(cat original.status)" = 0
test "$(cat original.out)" = '"Ada"'
printf 'template label:\n    text: "Grace"\n' >name.rcl
capture changed "$runcil" run card.rcl
test "$(cat changed.status)" = 0
test "$(cat changed.out)" = '"Grace"'

# A module sees its own resources. Text keeps CRLF, a dollar sign and
# the byte order mark. The plan holds metadata, and the module embeds
# only the assets it reads, once per digest.
mkdir -p files
printf '$x\r\n' >files/note
printf '\000\377' >files/binary
printf '\357\273\277a\r\n' >bom
printf 'unused content marker\n' >unused
cat >files/page.rcl <<'EOF'
resources:
    note: text "./note"
    raw: bytes "./note"
    binary: bytes "./binary"
    unused: text "../unused"

template page:
    param title: string = trim(resources.note)
    text: "$title $(len(resources.raw)) $(len(resources.binary))"
EOF
cat >assets.rcl <<'EOF'
import "./files/page.rcl" as lib

resources:
    note: text "./bom"

template title:
    text: render(lib.page)

test "asset":
    template: title
    expect: "$$x 4 2"

param note: string = resources.note

output: [note, render(title)]
EOF
offline "$runcil" build --emit plan -o assets.json assets.rcl
# Four resources, and six files that the program is built from.
test "$(grep -c '"sha256"' assets.json)" = 10
if grep -Fq '$x' assets.json; then exit 1; fi
offline "$runcil" build --emit llvm-ir -o assets.ll assets.rcl
test "$(grep -c '^@resource\.' assets.ll)" = 3
if grep -Fq 'unused content marker' assets.ll; then exit 1; fi
capture assets-test "$runcil" test assets.rcl
test "$(cat assets-test.status)" = 0
capture assets-run "$runcil" run assets.rcl
test "$(cat assets-run.status)" = 0
printf '["\357\273\277a\\r\\n","$x 4 2"]\n' >assets.expected
cmp assets.expected assets-run.out
offline "$runcil" build -o assets assets.rcl
printf 'new\r\n' >files/note
capture assets-change "$runcil" run assets.rcl
test "$(cat assets-change.status)" = 0
grep -Fq '"new 5 2"' assets-change.out
capture assets-fail "$runcil" test --link merged assets.rcl
test "$(cat assets-fail.status)" = 1
grep -Fx 'assets.rcl:9:1: test "asset" failed' assets-fail.log
mv files/note files/old
capture embedded ./assets
compare assets-run embedded

# The record of a run names every file that the program was built from, each
# with its SHA-256: the entry file, a module, a template file and a resource.
# Two runs and a dry run give two records. With --no-history no file is
# written.
mkdir audit
cd audit
mkdir lib
printf 'Hello, $name\n' >lib/greeting.rclt
printf 'v1\n' >version
cat >lib/greet.rcl <<'EOF'
template greeting:
    param name: string
    source: "./greeting.rclt"

param name: string

message trim(render(greeting, name))
EOF
cat >main.rcl <<'EOF'
import "./lib/greet.rcl" as greet

resources:
    version: text "./version"

greet name: trim(resources.version)
EOF
offline "$runcil" build -o program main.rcl
unset RUNCIL_HISTORY
./program --history=records 2>/dev/null
./program --history=records 2>/dev/null
./program --history=records --dry-run 2>/dev/null
HOME="$PWD/home" ./program --no-history 2>/dev/null
export RUNCIL_HISTORY=off
test ! -e home
test "$(find records -type f | wc -l)" -eq 2
last=$(find records -type f | sort | tail -1)
for file in main.rcl lib/greet.rcl lib/greeting.rclt version; do
    digest=$(shasum -a 256 "$file")
    head -1 "$last" | grep -Fq "\"$file\":\"${digest%% *}\""
done
offline "$runcil" history --history=records >list.txt
cat list.txt
test "$(grep -c 'main\.rcl' list.txt)" = 2
offline "$runcil" history --history=records --last >last.txt
cat last.txt
grep -Fq "$(tail -1 list.txt | cut -d ' ' -f 1)" last.txt
cd "$work"

case "$(uname -s)" in
    Linux) other=linux/arm64; runner=("$(type -P qemu-aarch64)") ;;
    Darwin) other=darwin/amd64; runner=(/usr/bin/arch -x86_64) ;;
    *) echo "Unsupported runner" >&2; exit 1 ;;
esac
offline "$runcil" build --target "$other" -o cross hello.rcl
if [[ $other == darwin/* ]]; then
    for program in merged objects cross; do
        codesign --verify --strict "$program"
    done
fi
capture cross "${runner[@]}" ./cross --name World
compare merged cross

printf 'message "Hello"\n' > message.rcl
offline "$runcil" build --target linux/amd64 -o message message.rcl
{
    echo '### Offline programs'
    echo '| Program | Bytes |'
    echo '| --- | ---: |'
    for program in merged objects cross message; do
        printf '| %s | %d |\n' "$program" "$(wc -c < "$program")"
    done
    echo
    echo "The cross build targets $other. The message program targets linux/amd64."
} | tee -a "${GITHUB_STEP_SUMMARY:-/dev/null}"
# The limit of design/runtime.md, section 10, for a program with one message.
test "$(wc -c < message)" -le 2200000
