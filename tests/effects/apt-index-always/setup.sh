# Keep a log of unconditional updates in the isolated local APT repository.
set -eu
umask 022
mkdir -p /opt/apt-index
# Without Release, APT replaces the same list twice per run. The second
# replacement can reuse the first inode and hide a write from the snapshots.
# Give all three machines the same stable index before counting requests.
cd /effects/repository
apt-ftparchive -o 'APT::FTPArchive::Release::Date=Fri, 02 Jan 2026 00:00:00 +0000' release . >/effects/Release
mv /effects/Release Release
apt-get update -o Acquire::Languages=none --error-on=any >/dev/null
stat -c '%d:%i %y' /var/lib/apt/lists/*_Packages* >/effects/initial-list
# Both python-apt and apt-get run this hook, including redundant updates.
printf '%s\n' 'APT::Update::Pre-Invoke { "echo update >>/opt/apt-index/requests"; };' >/etc/apt/apt.conf.d/99-log-refresh
