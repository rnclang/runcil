# The machine of the cases of tests/effects/: Debian with Ansible. Every side
# of a case starts from this image, so all of them are alike before a run.
FROM debian:13-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

RUN apt-get update \
    && apt-get install --yes --no-install-recommends python3 python3-venv \
    && rm -rf /var/lib/apt/lists/* \
    && python3 -m venv /opt/ansible \
    && /opt/ansible/bin/pip install --no-cache-dir ansible-core==2.22.1

# The tools of the accounts write the day of a change to /etc/shadow. With this
# they take 2026-01-01, and a run over midnight gives no difference.
ENV SOURCE_DATE_EPOCH=1767225600

COPY snapshot.sh run.sh call.sh serve.py /effects/
RUN mkdir /effects/state /effects/tmp && : >/effects/calls
