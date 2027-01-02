# Test the same fixture with core 2.13.2 and 2.17.14 using
# sh check.sh --reference. The current controller removed this syntax.
set -eu
r=$1
src=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$src/project" "$work/"
cd "$work/project"
mkdir expected result
printf 'red amber' >expected/play
printf green >expected/task
printf orange >expected/block
printf purple >expected/role
printf 'purple blue' >expected/inner
printf red >expected/after

reference() {
    ansible-playbook -i localhost, -c local site.yml -e "out=$PWD/result" >log 2>&1 ||
        { cat log; exit 1; }
    diff -ru expected result
}

if [ "$r" = --reference ]; then
    reference
    exit 0
fi
"$r" convert site.yml -o export >notes 2>&1 || { cat notes; exit 1; }
grep -q 'site.yml:4: note: .*before 2.18' notes || { cat notes; exit 1; }
grep -q 'roles/sample/tasks/main.yml:.*before 2.18' notes || { cat notes; exit 1; }
for entry in site.yml export/site.rcl; do
    rm -f result/*
    "$r" run "$entry" --out "$PWD/result" >log 2>&1 || { cat log; exit 1; }
    diff -ru expected result
done
