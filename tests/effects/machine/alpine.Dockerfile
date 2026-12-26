# The Alpine machine of the cases of tests/effects/, see debian.Dockerfile. The
# cases need the tools of GNU for the snapshot, and useradd for the accounts.
# The module of Ansible for apk is in a collection.
FROM alpine:3.24@sha256:f59abe656b692d901e184be3445e084786602108599d2a51d229c0f5a48c71bf

RUN apk add --no-cache bash coreutils findutils less python3 shadow \
    && apk add --no-cache --virtual .index abuild \
    && mkdir -p "/effects/repository/$(apk --print-arch)" \
    && cd "/effects/repository/$(apk --print-arch)" \
    && apk fetch jq oniguruma tree \
    && apk index --output APKINDEX.tar.gz ./*.apk \
    && abuild-keygen -a -n \
    && cp /root/.abuild/*.pub /etc/apk/keys/ \
    && abuild-sign APKINDEX.tar.gz \
    && apk del .index \
    && rm -rf /root/.abuild \
    && echo /effects/repository >/etc/apk/repositories \
    && apk update \
    && python3 -m venv /opt/ansible \
    && /opt/ansible/bin/pip install --no-cache-dir ansible-core==2.22.1

# Version 14.1.0, from its source: the server of the collections can be down.
ADD https://github.com/ansible-collections/community.general.git#cc761228a823927e5e9e85a6d8b0683aa0269ddd \
    /usr/share/ansible/collections/ansible_collections/community/general

# The tools of the accounts write the day of a change to /etc/shadow. With this
# they take 2026-01-01, and a run over midnight gives no difference.
ENV SOURCE_DATE_EPOCH=1767225600

COPY attributes.py call.sh ignore run.sh serve.py snapshot.sh /effects/
RUN mkdir /effects/state /effects/tmp && : >/effects/calls
