# Compare real names on this machine and simulate a selection of other IDs
# without changing its release files.
set -eu
r=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export RUNCIL_HISTORY=off
cat >site.yml <<'YML'
- hosts: all
  connection: local
  tasks:
    - copy:
        dest: "{{ out }}/os"
        content: "{{ ansible_distribution }} / {{ ansible_facts.os_family }} / {{ ansible_facts.distribution | lower }} / {{ ansible_os_family }}"
        mode: "0600"
      when: selected | default(true)
YML
"$r" convert site.yml -o export >notes 2>&1 || { cat notes; exit 1; }
grep -q 'unknown' notes || { cat notes; exit 1; }
mkdir ref result
ansible-playbook -i localhost, -c local site.yml -e "out=$work/ref" >log 2>&1 || { cat log; exit 1; }
for entry in site.yml export/site.rcl; do
    rm -f result/os
    "$r" run "$entry" --out "$work/result" >log 2>&1 || { cat log; exit 1; }
    cmp ref/os result/os
done

# Supply the two IDs in place of facts. A parameter keeps the lookup
# dependent on the machine, even in a program compiled with folding on.
awk '
    /^facts as system$/ {
        print "param id: string"
        print "param family: string"
        print "values:"
        print "    system: {os: {id: id, family: family}}"
        next
    }
    {print}
' export/site.rcl >pretend.rcl
while IFS='|' read -r id short name family; do
    rm -f ref/os result/os
    ansible-playbook -i localhost, -c local site.yml -e "out=$work/ref" \
        -e "{\"ansible_distribution\":\"$name\",\"ansible_os_family\":\"$family\",\"ansible_facts\":{\"distribution\":\"$name\",\"os_family\":\"$family\"}}" \
        >log 2>&1 || { cat log; exit 1; }
    "$r" run pretend.rcl --out "$work/result" --id "$id" --family "$short" >log 2>&1 ||
        { cat log; exit 1; }
    cmp ref/os result/os || { echo "system name for $id"; exit 1; }
done <<'SYSTEMS'
debian|debian|Debian|Debian
ubuntu|debian|Ubuntu|Debian
rhel|redhat|RedHat|RedHat
centos|redhat|CentOS|RedHat
fedora|redhat|Fedora|RedHat
rocky|redhat|Rocky|RedHat
almalinux|redhat|AlmaLinux|RedHat
amzn|redhat|Amazon|RedHat
ol|redhat|OracleLinux|RedHat
arch|arch|Archlinux|Archlinux
sles|suse|SLES|Suse
opensuse-leap|suse|openSUSE Leap|Suse
alpine|alpine|Alpine|Alpine
raspbian|debian|Raspbian|Debian
SYSTEMS
rm -f result/os
for pair in "unknown debian" "debian unknown"; do
    set -- $pair
    "$r" run pretend.rcl --out "$work/result" --id "$1" --family "$2" --selected=false >log 2>&1 ||
        { cat log; exit 1; }
    test ! -e result/os
    if "$r" run pretend.rcl --out "$work/result" --id "$1" --family "$2" >log 2>&1; then
        echo "unknown name accepted for $pair"
        exit 1
    fi
    grep -Eq 'index|bounds' log || { cat log; exit 1; }
    test ! -e result/os
done
