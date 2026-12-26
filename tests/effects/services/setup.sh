cp /effects/case/units/* /etc/systemd/system/
systemctl daemon-reload
systemctl --quiet enable --now web old
