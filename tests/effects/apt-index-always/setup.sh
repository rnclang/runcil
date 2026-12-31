# Keep a log of unconditional updates in the isolated local APT repository.
set -eu
umask 022
mkdir -p /opt/apt-index
# Both python-apt and apt-get run this hook, including redundant updates.
printf '%s\n' 'APT::Update::Pre-Invoke { "echo update >>/opt/apt-index/requests"; };' >/etc/apt/apt.conf.d/99-log-refresh
