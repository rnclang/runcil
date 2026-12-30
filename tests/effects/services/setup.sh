cp /effects/case/units/* /etc/systemd/system/
# A persistent mask occupies the name in /etc. Give each test unit a
# vendor file that remains available when the mask is removed.
mkdir -p /usr/lib/systemd/system
cp /effects/case/units/later.service /usr/lib/systemd/system/wake.service
cp /effects/case/units/old.service /usr/lib/systemd/system/retire.service
systemctl daemon-reload
systemctl --quiet mask wake.service
systemctl --quiet enable --now retire.service
systemctl --quiet enable --now web old
