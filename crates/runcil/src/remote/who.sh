# rr_who PID: sets rr_t to a text that tells the process PID from every other
# one that had or gets this number: when it started, and in which start of the
# system. Without such a process rr_t is empty.
rr_who() {
	rr_t=
	if { IFS= read -r rr_t <"/proc/$1/stat"; } 2>/dev/null; then
		set -f
		set -- ${rr_t##*\) }
		set +f
		case $1 in
		Z | X) rr_t= ;;
		*)
			shift 19
			rr_t="$1 $(cat /proc/sys/kernel/random/boot_id 2>/dev/null)"
			;;
		esac
	elif [ ! -e /proc/self/stat ]; then
		set -f
		set -- $(LC_ALL=C TZ=UTC0 ps -o lstart= -o stat= -p "$1" 2>/dev/null)
		set +f
		case $6 in
		Z*) rr_t= ;;
		*) rr_t="$1 $2 $3 $4 $5" ;;
		esac
		[ $# -gt 0 ] || rr_t=
	fi
}
