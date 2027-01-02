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
