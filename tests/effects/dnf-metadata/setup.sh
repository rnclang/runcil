# The machine knows an old state of the repository, without the package.
set -eu
umask 022
mkdir -p /srv
mv /effects/repository/tree-*.rpm /srv/
createrepo_c --quiet --update /effects/repository
dnf --quiet clean all
dnf --quiet makecache
test -z "$(dnf --quiet --cacheonly repoquery tree)"
mv /srv/tree-*.rpm /effects/repository/
createrepo_c --quiet --update /effects/repository
test -z "$(dnf --quiet --cacheonly repoquery tree)"
