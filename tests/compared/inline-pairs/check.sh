# Read the result of a protected task from inside a pair loop.
set -eu
r=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
cat >site.yml <<'YML'
- hosts: all
  connection: local
  gather_facts: false
  tasks:
    - command: echo fixture-inline-pair
      register: source
      no_log: true
    - copy:
        dest: "{{ out }}/app.conf"
        content: "line:{% for k, v in settings.items() %} {{ k }}={{ v }}{% endfor %}"
        mode: "0600"
      vars:
        settings: {z.last: '{{ source.stdout }}', a: default}
      no_log: true
YML
"$r" convert site.yml -o export >notes 2>&1 || { cat notes; exit 1; }
ansible-playbook -i localhost, -c local site.yml -e "out=$work" >log 2>&1 || {
    cat log
    exit 1
}
mv app.conf expected
test "$(cat expected)" = 'line: z.last=fixture-inline-pair a=default'
for entry in site.yml export/site.rcl; do
    "$r" run "$entry" --out "$work" --events json >events 2>&1 || { cat events; exit 1; }
    if grep -Fq fixture-inline-pair events; then
        echo "no_log result in the events of $entry"
        exit 1
    fi
    cmp expected app.conf
    rm app.conf
done

# The list has one record type but a different insertion order in each row.
cat >rows.yml <<'YML'
- hosts: all
  connection: local
  gather_facts: false
  tasks:
    - copy:
        dest: "{{ out }}/app.conf"
        content: "x:{% for k, v in item.items() %}{{ k }}={{ v }};{% endfor %}"
        mode: "0600"
      loop: [{z: 1, a: 2}, {a: 3, z: 4}]
YML
ansible-playbook -i localhost, -c local rows.yml -e "out=$work" >log 2>&1 || { cat log; exit 1; }
test "$(cat app.conf)" = 'x:a=3;z=4;'
rm app.conf
if "$r" convert rows.yml -o rows >notes 2>&1 || ! grep -q 'order' notes; then
    cat notes
    exit 1
fi
if "$r" run rows.yml --out "$work" >log 2>&1 || ! grep -q 'order' log || test -e app.conf; then
    cat log
    exit 1
fi
sed 's/item.items()/item | dictsort/' rows.yml >sorted.yml
"$r" convert sorted.yml -o sorted
ansible-playbook -i localhost, -c local sorted.yml -e "out=$work" >log 2>&1 || { cat log; exit 1; }
mv app.conf expected
for entry in sorted.yml sorted/sorted.rcl; do
    "$r" run "$entry" --out "$work" >log 2>&1 || { cat log; exit 1; }
    cmp expected app.conf
    rm app.conf
done
