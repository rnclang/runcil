# The Debian machine that both sides reach over SSH, with systemd, so that it can
# restart. The machine from which Ansible works has the same image.
FROM debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

RUN apt-get update \
    && apt-get install --yes --no-install-recommends \
        acl attr dbus openssh-client openssh-server python3 python3-venv systemd systemd-sysv \
    && rm -rf /var/lib/apt/lists/* \
    && find /etc/systemd/system /usr/lib/systemd/system -name '*.timer' -path '*.wants/*' -delete \
    && systemctl mask console-getty.service getty.target systemd-logind.service \
    && systemctl enable ssh.service \
    && python3 -m venv /opt/ansible \
    && /opt/ansible/bin/pip install --no-cache-dir ansible-core==2.22.1

# Version 2.2.2, for mount, from its source as in alpine.Dockerfile
ADD https://github.com/ansible-collections/ansible.posix.git#e98d9a0756458be1ac710988498000973889075c \
    /usr/share/ansible/collections/ansible_collections/ansible/posix

# Every start of a container has the boot id of the kernel below it. A machine
# has a new one, and both sides look at it to see a restart.
COPY boot-id.service /etc/systemd/system/
RUN systemctl enable boot-id.service

# The tools of the accounts write the day of a change to /etc/shadow, see
# debian.Dockerfile. The commands of a session get it from PAM.
RUN echo SOURCE_DATE_EPOCH=1767225600 >>/etc/environment
ENV SOURCE_DATE_EPOCH=1767225600

COPY attributes.py call.sh ignore run.sh serve.py snapshot.sh /effects/
RUN mkdir /effects/state /effects/tmp && : >/effects/calls
