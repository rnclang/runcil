# The Debian machine with systemd as its first process, for the cases about
# services. compare-effects.sh gives such a container more rights than the
# others: systemd mounts file systems and makes control groups. What logs users
# in makes directories with random names and fails without a console, so it is
# masked.
FROM debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

RUN apt-get update \
    && apt-get install --yes --no-install-recommends dbus python3 python3-venv systemd \
    && rm -rf /var/lib/apt/lists/* \
    && find /etc/systemd/system /usr/lib/systemd/system -name '*.timer' -path '*.wants/*' -delete \
    && systemctl mask console-getty.service getty.target systemd-logind.service \
    && python3 -m venv /opt/ansible \
    && /opt/ansible/bin/pip install --no-cache-dir ansible-core==2.22.1

# Version 2.2.2, for mount, from its source as in alpine.Dockerfile
ADD https://github.com/ansible-collections/ansible.posix.git#e98d9a0756458be1ac710988498000973889075c \
    /usr/share/ansible/collections/ansible_collections/ansible/posix

COPY attributes.py call.sh ignore run.sh serve.py snapshot.sh /effects/
RUN mkdir /effects/state /effects/tmp && : >/effects/calls
