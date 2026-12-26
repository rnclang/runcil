printf '# The app\n#port 80\ndebug on\nuser app\ndebug off' >/etc/app.conf
chmod 640 /etc/app.conf
printf '10.0.0.9 nine\n' >/etc/hosts.extra
printf 'first\n# BEGIN ANSIBLE MANAGED BLOCK\nold\n# END ANSIBLE MANAGED BLOCK\nlast\n' >/etc/hosts.old
