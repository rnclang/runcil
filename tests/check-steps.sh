#!/usr/bin/env bash
# Build and start a program for every kind of step: groups with hooks,
# match steps, repeated steps, policies, nested modules and handlers.
# Pass the path of runcil. RUNCIL_TOOLCHAIN names the packs and the kit,
# and RUN the targets whose programs this machine starts, such as
# "darwin/arm64 darwin/amd64". Each program is built in both link modes.
set -euo pipefail

# A program writes no record of its run into the home directory.
export RUNCIL_HISTORY=off

: "${RUN:?name the targets to start}"
runcil=$(cd "$(dirname "${1:?pass the path of runcil}")" && pwd)/$(basename "$1")
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"

cat >hooks.rcl <<'EOF'
param code: int = 0

group "Install" as install:
    policy.allowFail: true

    values:
        dir: "/opt/app"

    steps:
        exec ["sh", "-c", "exit $code"] as made

    output: made.exitCode

    on failure:
        message "failed: $(result.status)"

    always:
        message "always: $(result.status)"

output: "$(install.status) $(install.output ?? -1)"
EOF

cat >match.rcl <<'EOF'
param family: string

match family as tool:
    "debian", "ubuntu":
        message "apt"
        output: "apt"

    "fedora":
        output: "dnf"

    else:
        output: "none"

output: tool.output ?? "skipped"
EOF

cat >repeated.rcl <<'EOF'
param names: list[string] = ["a", "b", "c"]
param ports: map[int]

exec ["echo", name] as echoed:
    each: name in names
    concurrency: 2
    output: result.text

group "Sites" as sites:
    each: site, port in ports
    maxFailures: 1

    steps:
        message "$site on $port"

    output: "$site:$port"

output: {echoed: echoed.items, sites: sites.items, iterations: len(echoed.iterations), status: sites.status}
EOF
printf '{"ports":{"web":80,"db":5432}}\n' >ports.json

# A contract output survives repetition. An explicit output replaces it.
printf abc >one
printf de >two
mkdir files
printf contents >files/single
cat >outputs.rcl <<'EOF'
param empty: list[string] = []

fs.read path as inputs:
    each: path in ["one", "two", "one"]

fs.read path as words:
    each: path in ["one", "two", "one"]
    outputs:
        path: path
        text: result.output
        size: len(result.output)

fs.read "one" as count:
    output: len(result.output)

fs.read path as sizes:
    each: path in ["one", "two", "one"]
    output: len(result.output)

fs.stat path as meta:
    each: path in ["missing", "one", "two"]

fs.stat path as names:
    each: path in ["missing", "one"]
    output: result.output.name if result.output has value else "absent"

fs.list "files" as directory:
    output: len(result.output)

fs.read path as none:
    each: path in empty

fs.read path as kept:
    each: path in ["one", "missing", "two"]
    when: path != "missing"
    output: result.output

output:
    inputs: inputs.items
    pairs: [w.path + w.text for w in words.items]
    length: count.output ?? -1
    sizes: sizes.items
    names: names.items
    missing: [entry is null for entry in meta.items]
    count: directory.output ?? -1
    empty: none.items
    kept: kept.items
    reached: len(kept.iterations)
EOF

printf 'ready:private-row-marker\nother\n' >policy-input
cat >private-policies.rcl <<'EOF'
fs.read "policy-input" as configured:
    policy:
        changedWhen: len([row for row in lines(result.output) when startsWith(row, "ready:")]) == 1
        failedWhen: len([row for row in lines(result.output)]) != 2
    sensitive: true

fs.list "files" as listed:
    sensitive: true
    policy.changedWhen: len([entry for entry in result.output when entry.kind == "file"]) == 1

exec.read ["cat", "policy-input"] as rejected:
    sensitive: ["stdout", "text"]
    policy:
        allowFail: true
        failedWhen: len([len([word for word in split(row, ":")]) for row in lines(result.stdout)]) == 2

output: {configured: configured.changed, listed: listed.changed, rejected: rejected.failed}
EOF

cat >policies.rcl <<'EOF'
param skip: bool = false

exec ["sh", "-c", "test -e marker || { touch marker; exit 1; }"] as retried:
    title: "Retry once"
    when: not skip
    policy:
        attempts: 3
        delay: 10ms
        timeout: 5s
        changedWhen: result.exitCode == 0
        failedWhen: result.exitCode != 0

exec ["sh", "-c", "echo oops >&2"] as checked:
    policy:
        allowFail: true
        failedWhen: result.stderr != ""

output: {attempts: retried.attempts, status: retried.status, changed: retried.changed, checked: checked.status}
EOF

# A default that reads a parameter declared after it, a module that
# invokes another one, and handlers of a group and of a module.
cat >modules.rcl <<'EOF'
import "./outer.rcl" as outer

param skip: bool = false

group "Outer" as all:
    handler restart:
        message "restart"

    steps:
        outer "x" as first:
            notify: restart

        outer "y" as second:
            when: not skip
            title: "Second"
            policy:
                timeout: 1m
                allowFail: true

    output: {first: first.output, second: second.output ?? "none", status: second.status}

output: all.output
EOF
cat >outer.rcl <<'EOF'
import "./inner.rcl" as inner

param label: string = "[$name]"
primary param name: string

handler done:
    message "done $label"

inner label as wrapped:
    notify: done

output: wrapped.output
EOF
cat >inner.rcl <<'EOF'
primary param text: string

exec ["echo", text] as echoed:
    policy.changedWhen: true

output: echoed.text + "!"
EOF

cat >secret.rcl <<'EOF'
## The token of the registry.
secret token: string

exec "id":
    env: TOKEN: token
EOF

start() {
    case "$1" in
    linux/arm64) qemu-aarch64 "./$2" "${@:3}" ;;
    darwin/amd64) arch -x86_64 "./$2" "${@:3}" ;;
    *) "./$2" "${@:3}" ;;
    esac
}

# build TARGET SCENARIO MODE: set $program to the program, and build it once
build() {
    program="$2-${1/\//-}-$3"
    if [ ! -e "$program" ]; then
        "$runcil" build --target "$1" --link "$3" -o "$program" "$2.rcl" 2>build.err ||
            { cat build.err; exit 1; }
    fi
}

# expect TARGET SCENARIO OUTPUT [LINE OF STANDARD ERROR] -- ARGUMENTS
expect() {
    local target=$1 scenario=$2 want=$3 line=
    shift 3
    if [ "$1" != -- ]; then
        line=$1
        shift
    fi
    shift
    local mode program
    for mode in merged objects; do
        build "$target" "$scenario" "$mode"
        rm -f marker
        start "$target" "$program" "$@" >out.txt 2>err.txt || { cat err.txt; exit 1; }
        if [ "$scenario" = private-policies ] && grep -q 'private-row-marker' out.txt err.txt; then
            echo "A policy showed the protected input"
            exit 1
        fi
        if [ "$(cat out.txt)" != "$want" ]; then
            echo "$program $*: got $(cat out.txt), want $want"
            cat err.txt
            exit 1
        fi
        if [ -n "$line" ] && ! grep -Eq "$line" err.txt; then
            echo "$program $*: no line $line in standard error"
            cat err.txt
            exit 1
        fi
    done
}

# expect_help TARGET SCENARIO LINE
expect_help() {
    local mode program
    for mode in merged objects; do
        build "$1" "$2" "$mode"
        start "$1" "$program" --help >out.txt
        if ! grep -Fxq "$3" out.txt; then
            echo "$program --help: no line $3"
            cat out.txt
            exit 1
        fi
    done
}

for target in $RUN; do
    echo "Programs for $target"
    expect "$target" hooks '"success 0"' '^ +always: success$' --
    expect "$target" hooks '"failed -1"' '^ +failed: failed$' -- --code 3
    expect "$target" match '"apt"' '^apt$' -- --family ubuntu
    expect "$target" match '"dnf"' -- --family fedora
    expect "$target" match '"none"' -- --family arch
    expect "$target" repeated \
        '{"echoed":["a","b","c"],"sites":["db:5432","web:80"],"iterations":3,"status":"success"}' \
        '^ +web on 80$' -- --args-file ports.json
    expect "$target" outputs \
        '{"inputs":["abc","de","abc"],"pairs":["oneabc","twode","oneabc"],"length":3,"sizes":[3,2,3],"names":["absent","one"],"missing":[true,false,false],"count":1,"empty":[],"kept":["abc","de"],"reached":3}' --
    expect "$target" private-policies '{"configured":true,"listed":true,"rejected":true}' 'RCL5005' --
    expect "$target" policies '{"attempts":2,"status":"success","changed":true,"checked":"failed"}' \
        'RCL5005' --
    expect "$target" policies '{"attempts":0,"status":"skipped","changed":false,"checked":"failed"}' -- --skip
    expect "$target" modules '{"first":"[x]!","second":"[y]!","status":"success"}' '^ +restart$' --
    expect "$target" modules '{"first":"[x]!","second":"none","status":"skipped"}' '^ +done \[x\]$' -- --skip
    expect_help "$target" secret '      The token of the registry.'
done
echo "Every kind of step runs"

# A dry run changes nothing and says with status 4 that a real run would
# change something (dry-run.md). After a real run nothing is left to change.
cat >change.rcl <<'EOF'
param dir: string
param sensitive: bool = false

match sensitive:
    true:
        file "$dir/app.conf":
            content: "port 80\n"
            sensitive: true

    else:
        file "$dir/app.conf":
            content: "port 80\n"
EOF
mkdir site
dry() {
    want=$1
    shift
    status=0
    "$runcil" run change.rcl --dir "$work/site" "$@" >out.txt 2>err.txt || status=$?
    if [ "$status" != "$want" ]; then
        echo "runcil run change.rcl $*: got the status $status, want $want"
        cat out.txt err.txt
        exit 1
    fi
}
shows() {
    if ! grep -Fq -- "$1" out.txt; then
        echo "The report of the dry run does not have: $1"
        cat out.txt err.txt
        exit 1
    fi
}
dry 4 --dry-run --exit-code
shows '+port 80'
test ! -e site/app.conf || { echo "The dry run wrote a file"; exit 1; }
dry 4 --dry-run --exit-code --sensitive
shows '(changed: true)'
if grep -Fq 'port 80' out.txt err.txt; then
    echo "The dry run shows the content of a sensitive file"
    exit 1
fi
dry 0 --dry-run
dry 0
grep -Fxq 'port 80' site/app.conf || { echo "The run did not write the file"; exit 1; }
dry 0 --dry-run --exit-code
echo "A dry run finds the changes of a real run"
