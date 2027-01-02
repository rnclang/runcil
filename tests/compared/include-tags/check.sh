# Ansible filters a dynamic include before it reads its tasks.
set -eu
r=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
mkdir -p roles/show/tasks
cat >child.yml <<'YML'
- copy:
    content: selected
    dest: "{{ out }}/made"
    mode: "0600"
  tags: inner
YML
cp child.yml roles/show/tasks/main.yml
for source in 'include_tasks: {file: child.yml' 'include_role: {name: show'; do
    cat >site.yml <<YML
- hosts: all
  gather_facts: false
  connection: local
  tasks:
    - debug: {msg: control}
      tags: always
    - debug: {msg: selected}
      tags: inner
    - $source, apply: {tags: outer}}
      tags: outer
YML
    ansible-playbook -i localhost, -c local site.yml -e "out=$work" --tags inner >log
    test ! -f made
    if "$r" convert site.yml -o partial >log 2>&1; then
        echo "accepted an include that --tags inner skips"
        exit 1
    fi
    grep -Fq 'not converted: --tags inner' log
    if "$r" run site.yml --tags inner --out "$work" >log 2>&1; then
        echo "ran an incomplete play"
        exit 1
    fi
    grep -Fq 'not converted: --tags inner' log
    "$r" run partial/site.rcl --tags inner >log 2>&1 || { cat log; exit 1; }
    grep -Fq selected log
    if "$r" run partial/site.rcl >log 2>&1; then
        echo "no failure at the missing call"
        exit 1
    fi
    grep -Fq 'Not converted: --tags inner' log
    test ! -f made
    rm -rf partial
    sed 's/tags: outer/tags: [outer, inner]/g' site.yml >safe.yml
    "$r" convert safe.yml -o export >log 2>&1 || { cat log; exit 1; }
    for selection in '' '--tags inner' '--tags outer' '--skip-tags inner' '--skip-tags outer'; do
        # Each selection consists of zero or two words.
        ansible-playbook -i localhost, -c local safe.yml -e "out=$work" $selection >log
        if [ -f made ]; then mv made expected; fi
        for entry in safe.yml export/safe.rcl; do
            "$r" run "$entry" --out "$work" $selection >log 2>&1 || { cat log; exit 1; }
            if [ -f expected ]; then cmp expected made; else test ! -f made; fi
            rm -f made
        done
        rm -f expected
    done
    rm -rf export
done
