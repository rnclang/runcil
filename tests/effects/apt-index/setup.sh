# Start with a stale index in the isolated local APT repository.
set -eu
umask 022
mkdir -p /opt/apt-index
test ! -e /var/lib/apt/periodic/update-success-stamp
touch -d '2001-01-01 UTC' /var/lib/apt/lists
# Both python-apt and apt-get run this hook, including redundant updates.
printf '%s\n' 'APT::Update::Pre-Invoke { "echo update >>/opt/apt-index/requests"; };' >/etc/apt/apt.conf.d/99-log-refresh
