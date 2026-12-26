mkdir /srv/old
echo 'tmpfs /srv/old tmpfs size=1m 0 0' >>/etc/fstab
mount /srv/old
