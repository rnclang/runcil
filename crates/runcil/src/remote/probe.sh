# probe: says what the machine is, and what it lacks for a run.
for rr_i in cat chmod cksum dd find id ls mkdir mv ps rm sleep uname wc; do
	[ "$rr_i" != ps ] || [ ! -e /proc/self/stat ] || continue
	command -v $rr_i >/dev/null 2>&1 || rr_fail "the machine has no $rr_i"
done
# The secrets are an argument of printf, and so of a process if it is not a
# part of the shell.
[ "$(command -v printf)" = printf ] || rr_fail "the shell sh of the machine has no printf of its own"
if [ "$(id -u)" != 0 ] && command -v busctl >/dev/null 2>&1; then
	rr_e=$(busctl get-property org.freedesktop.login1 /org/freedesktop/login1 org.freedesktop.login1.Manager KillUserProcesses 2>/dev/null)
	[ "$rr_e" != 'b true' ] || rr_fail "KillUserProcesses=yes in logind.conf ends every process of a user with the login, so a run would not outlive its connection: set it to no, or log in as root"
fi
printf 'system %s %s\n' "$(uname -s)" "$(uname -m)"
