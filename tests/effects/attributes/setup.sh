mkdir /srv/shared
for name in replaced right edited mode; do
    echo "$name" >"/srv/$name"
    setfacl --modify user:daemon:r "/srv/$name"
    setfattr --name user.origin --value setup "/srv/$name"
done
setfacl --modify default:user:daemon:rx /srv/shared
echo symbolic >/srv/symbolic
chmod 0751 /srv/symbolic
