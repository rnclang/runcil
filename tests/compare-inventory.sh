#!/bin/sh
# Compare the converted fields with what Ansible sees on each host. The
# assertions run on the controller. No inventory host needs a connection.
set -eu
cli=$1
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
export RUNCIL_HISTORY=off ANSIBLE_HOME="$work/.ansible" ANSIBLE_CONFIG="$work/ansible.cfg"
echo '[defaults]' > ansible.cfg
cat > hosts.yml <<'EOF'
all:
  vars:
    suffix: example.test
    ansible_host: "web.{{ suffix }}"
    port: 8080
    base: "{{ suffix }}:{{ port }}"
    url: "http://{{ base }}/"
    flags: {ports: ["{{ port }}"], ready: "{{ enabled }}"}
    enabled: true
    alias: "{{ flags }}"
  children:
    web:
      hosts:
        first:
        second:
          suffix: internal.example.test
          port: 9090
          enabled: false
EOF
cat > compare.yml <<'EOF'
- hosts: localhost
  connection: local
  gather_facts: false
  vars:
    result: "{{ lookup('file', 'converted/hosts.yaml') | from_yaml }}"
  tasks:
    - ansible.builtin.assert:
        that:
          - groups.web | sort == ['first', 'second']
          - result.hosts | list | sort == groups.web | sort
    - ansible.builtin.assert:
        that:
          - result.hosts[item].address == hostvars[item].ansible_host
          - result.hosts[item].vars.url == hostvars[item].url
          - result.hosts[item].vars.alias == hostvars[item].alias
          - result.hosts[item].vars.flags.ports[0] is integer
          - result.hosts[item].vars.flags.ready is boolean
      loop: "{{ groups.web }}"
EOF
"$cli" convert hosts.yml -o converted
ansible-playbook -i hosts.yml -c local compare.yml

# These forms must name the same machines, including the transition
# from lowercase to uppercase and an empty set of host variables.
cat > names.ini <<'EOF'
alpha
[all:children]
ungrouped
top
[top:children]
web
branch
[branch:vars]
level=middle
[branch:children]
web # Also a direct child of top
[web]
no
123
2026-03-01
node[z:A][01:03:2]
EOF
cat > names.yml <<'EOF'
empty: !!null null
all:
  children:
    ungrouped:
      hosts: {alpha: {}}
    top: {}
top:
  vars: !!null null
  children:
    branch:
      vars: {level: middle}
      children: {web: {}}
    web: {}
web:
  hosts:
    "no": false
    !!str 123: 0
    "2026-03-01": []
    "node[z:A][01:03:2]": ""
EOF
cat > check-names.yml <<'EOF'
- hosts: localhost
  connection: local
  gather_facts: false
  vars:
    result: "{{ lookup('file', output) | from_yaml }}"
  tasks:
    - ansible.builtin.assert:
        that:
          - groups.web | sort == ['123', '2026-03-01', 'no', 'nodeA01', 'nodeA03', 'nodez01', 'nodez03']
          - groups.ungrouped == ['alpha']
          - result.hosts | list | sort == groups.all | sort
          - result.hosts.alpha.groups | default([]) | difference(['ungrouped']) == []
          - groups.top | sort == groups.web | sort
    - ansible.builtin.assert:
        that:
          - result.hosts[item].groups | sort == hostvars[item].group_names | sort
          - result.hosts[item].groups | sort == ['branch', 'top', 'web']
      loop: "{{ groups.web }}"
EOF
for ext in ini yml; do
    "$cli" convert "names.$ext" -o "converted-$ext"
    ansible-playbook -i "names.$ext" -c local -e "output=converted-$ext/names.yaml" check-names.yml
done
