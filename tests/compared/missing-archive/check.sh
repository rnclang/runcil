#!/bin/sh
# A preview on a machine that does not have the archive yet: a task brings it,
# and the next one extracts it. Ansible stops there, and Runcil shows the plan.
set -eu
runcil=$1
work=$(mktemp -d)
server=
trap '[ -z "$server" ] || kill "$server"; rm -rf "$work"' EXIT
cd "$work"
export ANSIBLE_HOME="$work/ansible-home" ANSIBLE_CONFIG="$work/ansible.cfg"
export ANSIBLE_NOCOLOR=1 RUNCIL_HISTORY=off
printf '[defaults]\n' >"$ANSIBLE_CONFIG"

mkdir -p www tree/tool/bin
printf '#!/bin/sh\necho 1.0\n' >tree/tool/bin/tool
chmod 755 tree/tool/bin/tool
printf '1.0\n' >tree/tool/VERSION
tar -C tree -czf www/tool.tar.gz tool
: >requests
cat >server.py <<'PY'
import functools
import http.server
import os


class Handler(http.server.SimpleHTTPRequestHandler):
    def log_request(self, code="-", size="-"):
        with open("requests", "a") as log:
            log.write(self.path + "\n")


handler = functools.partial(Handler, directory="www")
server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), handler)
with open("port.new", "w") as file:
    file.write(str(server.server_port))
os.rename("port.new", "port")
server.serve_forever()
PY
python3 -B server.py &
server=$!
tries=0
while [ ! -e port ]; do
    tries=$((tries + 1))
    [ "$tries" -lt 100 ] || { echo "the server did not start" >&2; exit 1; }
    sleep 0.1
done

# book NAME OPTION: a play that downloads, extracts and writes a profile. The
# play `absent` has no task that brings the archive.
book() {
    cat <<YAML
- hosts: localhost
  connection: local
  gather_facts: false
  tasks:
YAML
    [ "$1" = absent ] || cat <<YAML
    - name: Download the archive
      get_url:
        url: "http://127.0.0.1:$(cat port)/tool.tar.gz"
        dest: "{{ out }}/tool.tar.gz"
        mode: "0644"
        force: true
YAML
    cat <<YAML
    - name: Extract the archive
      unarchive:
        src: "{{ out }}/tool.tar.gz"
        dest: "{{ out }}/opt"
        remote_src: true
        $2
    - name: Write the profile
      copy:
        dest: "{{ out }}/profile"
        content: "PATH={{ out }}/opt/tool/bin"
        mode: "0644"
YAML
}
book plain '' >plain.yml
book guarded 'creates: "{{ out }}/opt/tool/VERSION"' >guarded.yml
book absent '' >absent.yml

fail() {
    echo "missing-archive: $1" >&2
    cat log >&2
    exit 1
}

# clean DIR: a machine on which nothing has run
clean() {
    rm -rf "$1"
    mkdir -p "$1/opt"
    : >requests
}

# untouched DIR: a preview has written nothing
untouched() {
    [ "$(cd "$1" && find . | sort | tr '\n' ' ')" = ". ./opt " ] || fail "a preview wrote files"
}

# files DIR: all paths with the contents of the files, without DIR itself
files() {
    (cd "$1" && find . | sort | while read -r path; do
        echo "$path"
        if [ -f "$path" ] && [ "${path%.gz}" = "$path" ]; then sed "s|$1|OUT|g" "$path"; fi
    done)
}

ansible() {
    ansible-playbook -c local -i localhost, "$name.yml" -e "out=$1" ${2:+"$2"} >log 2>&1
}

for name in plain guarded absent; do
    # With creates the missing path decides, and nothing looks into the archive.
    extraction=unknown
    [ "$name" != guarded ] || extraction=true
    out=$work/ansible
    clean "$out"
    if ansible "$out" --check; then fail "Ansible previews an archive that is not there"; fi
    grep -q "Source '$out/tool.tar.gz' does not exist" log || fail "another error of Ansible"
    if grep -q 'Write the profile' log; then fail "Ansible went on"; fi
    untouched "$out"
    if [ "$name" = absent ]; then
        if ansible "$out"; then fail "Ansible extracts a missing archive"; fi
    else
        grep -q 'changed=1 .*failed=1' log || fail "the download was not reported"
        ansible "$out" || fail "the play fails"
        files "$out" >expected
    fi

    "$runcil" convert "$name.yml" -o "export-$name" 2>log || fail "$name does not convert"
    for source in "$name.yml" "export-$name/$name.rcl"; do
        for link in merged objects; do
            label="$name, $source, $link"
            "$runcil" build --link "$link" -o program "$source" 2>log || fail "$label: build"
            out=$work/runcil
            clean "$out"
            ./program --out "$out" --dry-run >log 2>&1 || fail "$label: the preview fails"
            untouched "$out"
            # A dry run sends no request (spec/network.md, section 9.3).
            [ ! -s requests ] || fail "$label: the preview sent a request"
            # The details come in the order of the steps.
            sed -n 's/^planned .*: \([A-Z][a-z]* the [a-z]*\) (changed: \([a-z]*\))$/\1 \2/p' log >plan
            {
                [ "$name" = absent ] || echo "Download the archive true"
                echo "Extract the archive $extraction"
                echo "Write the profile true"
            } | diff - plan || fail "$label: another plan"

            if [ "$name" = absent ]; then
                # The same preview, and nothing brings the archive.
                if ./program --out "$out" >log 2>&1; then fail "$label: no archive, no error"; fi
                [ ! -e "$out/profile" ] || fail "$label: the run went on"
                continue
            fi
            for run in first second; do
                ./program --out "$out" >log 2>&1 || fail "$label: the $run run fails"
                files "$out" | diff expected - || fail "$label: other files after the $run run"
            done
            # The archive is there now, so the preview looks into it.
            ./program --out "$out" --dry-run >log 2>&1 || fail "$label: the last preview fails"
            files "$out" | diff expected - || fail "$label: the last preview wrote files"
        done
    done
done
echo "a preview without the archive shows the plan, and that of Ansible fails"
