# probe: says what the machine is, and what it lacks for a run.
for rr_i in cat chmod cksum dd find id ls mkdir mv ps rm sleep uname wc; do
	[ "$rr_i" != ps ] || [ ! -e /proc/self/stat ] || continue
	command -v $rr_i >/dev/null 2>&1 || rr_fail "the machine has no $rr_i"
done
# The secrets are an argument of printf, and so of a process if it is not a
# part of the shell.
[ "$(command -v printf)" = printf ] || rr_fail "the shell sh of the machine has no printf of its own"
# rr_login UID: whether the processes of the user outlive the login.
rr_login() {
	[ "$1" != 0 ] && command -v busctl >/dev/null 2>&1 || return 0
	rr_e=$(busctl get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager KillUserProcesses 2>/dev/null)
	[ "$rr_e" != 'b true' ] || rr_fail "KillUserProcesses=yes in logind.conf ends every process of a user with the login, so a run would not outlive it: set it to no, or log in as root"
}
# rr_unit PATH: whether a process outlives the unit of systemd with this
# control group. A path below user@UID.service is of a manager that ends with
# the last login of the user.
rr_unit() {
	rr_u=$1 rr_m=--system rr_d=
	while :; do
		case ${rr_u##*/} in
		'' | *.service | *.scope) break ;;
		esac
		rr_u=${rr_u%/*}
	done
	case $rr_u in
	*/user@*.service/*)
		rr_m=${rr_u#*/user@}
		rr_m=${rr_m%%.service/*}
		[ "$(loginctl show-user "$rr_m" --property=Linger 2>/dev/null)" != Linger=no ] ||
			rr_fail "the programs of the user $rr_m end with the last login, and so would the run: \"loginctl enable-linger $rr_m\" changes that"
		# The variable of the shell can be that of another user.
		rr_d=/run/user/$rr_m
		rr_m=--user
		;;
	*/user-*.slice/session-*.scope)
		rr_m=${rr_u#*/user-}
		rr_login "${rr_m%%.slice/*}"
		;;
	esac
	rr_u=${rr_u##*/}
	case $rr_u in
	*.service)
		case $(XDG_RUNTIME_DIR=$rr_d systemctl $rr_m show --property=KillMode -- "$rr_u" 2>/dev/null) in
		KillMode=control-group | KillMode=mixed)
			rr_fail "$rr_u ends every process that it started when it stops, and so it would end the run: start runcil with \"systemd-run --scope\", or set KillMode=process in the unit"
			;;
		esac
		;;
	esac
}
if [ -z "$rr_home" ]; then
	rr_login "$(id -u)"
elif [ -d /run/systemd/system ]; then
	rr_u=
	while IFS= read -r rr_t; do
		case $rr_t in
		0::* | *:name=systemd:*) rr_u=${rr_t#*:*:} ;;
		esac
	done </proc/self/cgroup
	rr_unit "$rr_u"
fi
printf 'system %s %s\n' "$(uname -s)" "$(uname -m)"
