#!/bin/sh
# A protected template must keep the original order and hide its data in events.
set -eu
r=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir templates result
cat >site.yml <<'YML'
- hosts: all
  connection: local
  gather_facts: false
  vars:
    settings:
      z.key: overwritten
      a-mode: enabled
      A-mode: high
      z.key: "{{ synthetic }}"
  tasks:
    - template:
        src: config.j2
        dest: "{{ out }}/app.conf"
        mode: "0600"
      no_log: true
YML
cat >templates/config.j2 <<'J2'
{% for key, value in settings.items() %}
{{ key }}={{ value }}
{% endfor %}
J2
"$r" convert site.yml -o export >notes 2>&1 || { cat notes; exit 1; }
grep -Fq 'the key "z.key" occurs twice' notes
ansible-playbook -i localhost, -c local site.yml -e "out=$work/result" \
    -e synthetic=fixture-ordered-config >log 2>&1 || { cat log; exit 1; }
mv result/app.conf expected
test "$(head -n 1 expected)" = 'z.key=fixture-ordered-config'
for entry in site.yml export/site.rcl; do
    "$r" run "$entry" --synthetic fixture-ordered-config --out "$work/result" \
        --events json >events 2>&1 || { cat events; exit 1; }
    if grep -Fq fixture-ordered-config events; then
        echo "no_log input in the events of $entry"
        exit 1
    fi
    cmp expected result/app.conf
    rm result/app.conf
done
