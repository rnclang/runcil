# The Rocky Linux machine of the cases of tests/effects/, see debian.Dockerfile.
# Ansible needs a newer Python than the one of the system, which has the module
# of dnf.
FROM rockylinux/rockylinux:10@sha256:d24beedc58f79b9e0e9289fedaa4fcbcbe692b1438883a86f177fd7c51053ca8

RUN dnf install --assumeyes createrepo_c dnf-plugins-core findutils less python3-dnf python3.14 \
    && mkdir --parents /effects/repository \
    && dnf download --destdir /effects/repository jq oniguruma tree \
    && createrepo_c /effects/repository \
    && rm /etc/yum.repos.d/*.repo \
    && printf '[local]\nname=local\nbaseurl=file:///effects/repository\ngpgcheck=0\n' \
        >/etc/yum.repos.d/local.repo \
    && dnf clean all \
    && dnf makecache \
    && python3.14 -m venv /opt/ansible \
    && /opt/ansible/bin/pip install --no-cache-dir ansible-core==2.22.1

# The tools of the accounts write the day of a change to /etc/shadow. With this
# they take 2026-01-01, and a run over midnight gives no difference.
ENV SOURCE_DATE_EPOCH=1767225600

COPY attributes.py call.sh ignore run.sh serve.py snapshot.sh /effects/
RUN mkdir /effects/state /effects/tmp && : >/effects/calls
