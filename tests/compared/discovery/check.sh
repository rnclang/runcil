#!/bin/sh
# A shared fixture gives all three readers the very same directory order.
set -eu
runcil=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"

cat >site.yml <<'YAML'
- hosts: localhost
  gather_facts: false
  connection: local
  tasks:
    - ansible.builtin.find:
        paths: "{{ root }}/linked/"
        patterns: ["*.cfg", "*.conf", "a*"]
        excludes: ["omit.*"]
      register: cfg
    - find:
        path: "{{ root }}/source"
        file_type: directory
        depth: 1
        recurse: false
      register: folders
    - find:
        paths: "{{ root }}/missing"
      register: absent
    - find:
        paths: "{{ root }}/source/empty"
      register: empty
    - copy:
        dest: "{{ out }}/sequence"
        mode: "0600"
        content: "{{ cfg.files | map(attribute='path') | list | join('|') }}"
      when: cfg.matched == 4 and empty.files | length == 0 and absent.matched == 0
    - copy:
        dest: "{{ out }}/{{ folder.path | basename }}"
        mode: "0640"
        content: "{{ folder.path }}"
      loop: "{{ folders.files }}"
      loop_control: {loop_var: folder}
      when: folders.files | length > 0
    - copy:
        dest: "{{ out }}/file-{{ item.path | basename }}"
        mode: "0600"
        content: "{{ item.path }}"
      with_items: "{{ cfg.files }}"
    - copy:
        dest: "{{ out }}/dir-{{ entry.path | basename }}"
        mode: "0600"
        content: "{{ entry.path }}"
      with_list: "{{ folders.files }}"
      loop_control: {loop_var: entry}
    - copy:
        dest: "{{ out }}/unexpected"
        mode: "0600"
        content: "{{ item.path }}"
      with_items: "{{ empty.files }}"
    - template:
        src: listing.j2
        dest: "{{ out }}/listing"
        mode: "0600"
YAML
# A template has no access to a step, so each value here is a parameter.
mkdir templates
cat >templates/listing.j2 <<'JINJA'
{{ cfg.matched }} {{ folders['files'] | length }} {{ cfg.changed }}
{% for path in folders.files | map(attribute='path') | list %}
folder {{ path }}
{% endfor %}
{{ cfg.files | map(attribute='path') | join('|') }}
{% if absent.matched == 0 %}
nothing in the missing directory
{% endif %}
JINJA
"$runcil" check site.yml
"$runcil" convert site.yml -o export
"$runcil" check export/site.rcl

# Create files after conversion. No pattern, filename or variable is shell code.
root="$work/input \$(touch MARK)"
mkdir -p "$root/source/empty" "$root/source/nested" "$root/source/.hidden"
ln -s source "$root/linked"
for name in 'zeta.cfg' 'a b.conf' 'one
two.cfg' "a\$(touch MARK)" 'omit.cfg' '.private.cfg' skip.ext nested/inner.cfg; do
    printf text >"$root/source/$name"
done
ln -s zeta.cfg "$root/source/link.cfg"
ln -s absent "$root/source/missing.cfg"
ln -s empty "$root/source/other"
for side in ansible direct converted; do
    out="$work/$side"
    mkdir "$out"
    entry=site.yml
    if [ "$side" = converted ]; then entry=export/site.rcl; fi
    for phase in preview apply repeat; do
        changes=10
        if [ "$phase" = repeat ]; then changes=0; fi
        flag=
        if [ "$side" = ansible ]; then
            if [ "$phase" = preview ]; then flag=--check; fi
            ansible-playbook -c local -i localhost, site.yml \
                -e "{\"out\":\"$out\",\"root\":\"$root\"}" $flag >log ||
                { cat log; exit 1; }
            tasks=5
            if [ "$phase" = repeat ]; then tasks=0; fi
            grep -E "changed=$tasks .*failed=0" log
        else
            if [ "$phase" = preview ]; then flag=--dry-run; fi
            "$runcil" run "$entry" --root "$root" --out "$out" $flag >log 2>&1 ||
                { cat log; exit 1; }
            if [ "$phase" = preview ]; then
                grep -F "Dry run: $changes operations planned, 0 steps unknown" log || { cat log; exit 1; }
            else
                grep -F ", $changes changed," log || { cat log; exit 1; }
            fi
        fi
        test ! -e MARK
        test ! -e "$root/missing"
        if [ "$phase" = preview ]; then
            test -z "$(ls -A "$out")"
        else
            printf '%s' "$root/source/empty" | cmp - "$out/empty"
            printf '%s' "$root/source/nested" | cmp - "$out/nested"
            for name in 'zeta.cfg' 'a b.conf' 'one
two.cfg' "a\$(touch MARK)"; do
                printf '%s' "$root/linked/$name" | cmp - "$out/file-$name"
            done
            for name in empty nested; do
                cmp "$out/$name" "$out/dir-$name"
            done
            test ! -e "$out/unexpected"
            test -s "$out/sequence"
            diff -r "$work/ansible" "$out"
        fi
    done
    echo "$side retained traversal order and exact path boundaries"
done

# An enumeration can fail after emitting a path. Never process partial output.
mkdir bin partial
cat >bin/find <<'SH'
#!/bin/sh
printf '/incomplete/file\000'
exit 1
SH
chmod +x bin/find
for entry in site.yml export/site.rcl; do
    if PATH="$work/bin:$PATH" "$runcil" run "$entry" --root "$root" --out "$work/partial" >log 2>&1; then
        cat log
        exit 1
    fi
    grep -aqF 'failed' log
    test -z "$(ls -A partial)"
done

# An invalid name must never turn into a different path in a later operation.
touch "$root/source/$(printf '\377').cfg"
mkdir invalid
for entry in site.yml export/site.rcl; do
    if "$runcil" run "$entry" --root "$root" --out "$work/invalid" >log 2>&1; then
        cat log
        exit 1
    fi
    grep -aqF 'failed' log
    test -z "$(ls -A invalid)"
done
