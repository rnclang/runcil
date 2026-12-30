#!/bin/sh
# Compare the converted fields with what Ansible sees on each host. The
# assertion is a controller action. Neither host accepts a connection.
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
