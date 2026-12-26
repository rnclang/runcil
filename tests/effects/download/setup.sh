mkdir -p /srv/in /srv/app /tmp/made/bin
echo run >/tmp/made/bin/run
chmod 750 /tmp/made/bin/run
touch --date '2026-01-02 03:04:05 UTC' /tmp/made/bin/run /tmp/made/bin
tar --create --gzip --owner 0 --group 0 --file /srv/in/app.tar.gz --directory /tmp/made bin
rm -r /tmp/made
