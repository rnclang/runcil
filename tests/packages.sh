#!/bin/sh
# A package in the project imports a tagged package. Only pkg may need git.
set -eu
command=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
work=$(pwd -P)
export RUNCIL_OFFLINE=1 RUNCIL_HISTORY=off RUNCIL_CACHE="$work/cache"
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
mkdir upstream project project/app
cat >upstream/package.yaml <<'YAML'
language: 1
package: example/greeting
version: 1.2.0
operations:
  say: {module: ./say.rcl}
YAML
cat >upstream/say.rcl <<'RCL'
primary param name: string

output: "Hello, $name!"
RCL
git -C upstream init -q
git -C upstream add package.yaml say.rcl
git -C upstream -c user.email=test@example.invalid -c user.name=Test commit -qm first
git -C upstream tag v1.2.0
cat >project/app/package.yaml <<YAML
language: 1
package: local/app
packages:
  example/greeting: {git: '$work/upstream', version: ^1.2}
operations:
  start: {module: ./start.rcl}
YAML
cat >project/app/start.rcl <<'RCL'
import "example/greeting" as hello

hello.say "Ada" as greeting

output: greeting.output
RCL
cat >project/main.rcl <<'RCL'
import "local/app"

app.start as answer

output: answer.output
RCL
cd project
"$command" pkg add local/app --path ./app
# No repository or network is available for the following commands.
mv "$work/upstream" "$work/unavailable"
"$command" pkg verify
"$command" check main.rcl
for mode in merged objects; do
    export RUNCIL_LINK=$mode
    test "$("$command" run main.rcl)" = '"Hello, Ada!"'
    "$command" build -o "$work/program-$mode" main.rcl
done
printf '\n' >>.runcil/packages/example/greeting/say.rcl
if "$command" build -o bad main.rcl 2>error; then
    echo "the build accepted a changed package" >&2
    exit 1
fi
grep -F 'app/start.rcl:1:8: error RCL2102' error
test ! -e bad
cd "$work"
mv project hidden
for mode in merged objects; do
    test "$("./program-$mode")" = '"Hello, Ada!"'
done
echo 'Both programs ran without the project or the packages'
