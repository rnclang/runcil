cp /effects/case/starts.service /etc/systemd/system/
systemctl daemon-reload
systemctl --quiet enable starts
