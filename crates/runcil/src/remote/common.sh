# The functions of every call to a remote machine (tool.md of
# rnclang/rnclang, section "A run on a remote machine"). A call is one ssh
# connection, whose shell runs this file and one of the others. rr_mark is a
# word that only this call has: what the machine prints before it, such as the
# greeting of a login script, is not from the call. rr_dir is the value of
# --remote-dir, or empty. On the machine of the tool there is no ssh, and
# rr_home is the working directory of the tool. Elsewhere it is empty.
#
# Every answer is a line. A line that brings bytes has their number at its end,
# and they follow.
rr_umask=$(umask)
umask 077
printf '\n%s\n' "$rr_mark"
rr_fail() {
	printf 'fail %s\n' "$*"
	exit 0
}
# rr_base: goes to the directory of the tool and sets rr_dir to its path.
# With the argument "make" it makes the directory.
rr_base() {
	if [ -z "$rr_dir" ]; then
		if [ "$(id -u)" = 0 ]; then
			rr_dir=/var/lib
			[ "$(uname -s)" != Darwin ] || rr_dir=/var/db
		else
			case $XDG_STATE_HOME in
			/*) rr_dir=$XDG_STATE_HOME ;;
			*) rr_dir=$HOME/.local/state ;;
			esac
		fi
		rr_dir=$rr_dir/runcil/remote
	fi
	if [ "$1" = make ]; then
		rr_e=$(mkdir -p "$rr_dir" 2>&1) || rr_fail "$rr_e"
	fi
	[ -d "$rr_dir" ] || return 1
	rr_dir=$(cd "$rr_dir" && pwd -P) && cd "$rr_dir" || rr_fail "the directory $rr_dir cannot be entered"
	set -- $(ls -ldn .)
	# S and T are bits of the directory that let nobody in. A home directory of
	# Alpine has the first one, and every directory in it gets it.
	case $1 in
	drwx--[-S]--[-T]*) ;;
	*) rr_fail "others can enter the directory $rr_dir: its mode must be 0700" ;;
	esac
	[ "$3" = "$(id -u)" ] || rr_fail "the directory $rr_dir belongs to another user"
}
# rr_lives RUN: whether the program of the run is there. A run whose program
# has not said yet who it is counts as one that lives for a while.
rr_lives() {
	rr_p= rr_w=
	{ { IFS= read -r rr_p && IFS= read -r rr_w; } <"$1/process"; } 2>/dev/null
	if [ -z "$rr_w" ]; then
		rr_n=$((${rr_n:-0} + 1))
		[ $rr_n -le 50 ]
		return
	fi
	rr_who "$rr_p"
	[ "$rr_t" = "$rr_w" ]
}
# rr_part N: copies N bytes of a file that is its input. The next reader of
# the same descriptor goes on behind them.
rr_part() {
	[ "$1" -lt 65536 ] || dd bs=65536 count=$(($1 / 65536)) 2>/dev/null
	[ $(($1 % 65536)) = 0 ] || dd bs=$(($1 % 65536)) count=1 2>/dev/null
}
rr_size() {
	rr_s=$(($(wc -c <"$1")))
}
# rr_follow RUN N: gives the report from the byte N on until the run ends,
# and then its output and its exit status.
rr_follow() {
	exec 3<"$1/report" </dev/null
	rr_part "$2" <&3 >/dev/null
	rr_at=$2 rr_i=0 rr_n=0 rr_g=0
	while :; do
		rr_end=
		if [ -e "$1/status" ]; then
			rr_end=status
		elif rr_lives "$1"; then
			rr_g=0
		else
			# The shell that waited for the program writes the status a moment
			# after its end, and a busy machine takes its time.
			rr_g=$((rr_g + 1))
			[ $rr_g -le 100 ] || rr_end=gone
		fi
		rr_size "$1/report"
		rr_i=$((rr_i + 1))
		if [ $rr_s -gt $rr_at ]; then
			printf 'report %s\n' $((rr_s - rr_at)) || exit 1
			rr_part $((rr_s - rr_at)) <&3
			rr_at=$rr_s rr_i=0
		elif [ $rr_i -ge 20 ]; then
			# Without a reader, the call ends here.
			printf 'alive\n' || exit 1
			rr_i=0
		fi
		[ -z "$rr_end" ] || break
		if [ $rr_g = 0 ]; then rr_t=0.5; else rr_t=0.1; fi
		sleep $rr_t 2>/dev/null || sleep 1
	done
	if [ $rr_end = status ]; then
		rr_size "$1/output"
		printf 'output %s\n' $rr_s
		cat "$1/output"
		IFS= read -r rr_t <"$1/status"
		printf 'status %s\n' "$rr_t"
	else
		printf 'gone\n'
	fi
	exit 0
}
