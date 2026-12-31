# The Debian machine of the cases of tests/effects/, with Ansible. Every side of
# a case starts from this image, so all of them are alike before a run. A
# machine has no network, so the packages of the cases are in a repository on it.
FROM debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

RUN apt-get update \
    && apt-get install --yes --no-install-recommends \
        acl apt-utils attr gpg less python3 python3-apt python3-debian python3-venv \
    && mkdir --parents /effects/repository \
    && cd /effects/repository \
    && apt-get download jq libjq1 libonig5 tree \
    && apt-ftparchive packages . >Packages \
    && rm -rf /etc/apt/sources.list.d/* /var/lib/apt/lists/* \
    && echo 'deb [trusted=yes] file:/effects/repository ./' >/etc/apt/sources.list \
    && apt-get update \
    && python3 -m venv /opt/ansible \
    && /opt/ansible/bin/pip install --no-cache-dir ansible-core==2.22.1

# The tools of the accounts write the day of a change to /etc/shadow. With this
# they take 2026-01-01, and a run over midnight gives no difference.
ENV SOURCE_DATE_EPOCH=1767225600

COPY attributes.py call.sh ignore run.sh serve.py snapshot.sh /effects/
RUN mkdir /effects/state /effects/tmp && : >/effects/calls
