# start: starts the program rr_digest as the run rr_id, unless a call before
# did, and follows it from the byte rr_from on. The tool makes three functions:
# rr_files writes the files of the arguments, rr_program runs its own arguments
# with those of the program, and rr_check does the same with those of the check.
# rr_functions is the text of who.sh. rr_plain is 1 if the terminal of the
# person has no colors, and rr_prints is 1 if the program only prints a text
# such as its help.
rr_base make
rr_run=$rr_dir/runs/$rr_id
printf 'dir %s\n' "$rr_run"
if [ ! -e "$rr_run/report" ]; then
	# A start on another connection removes old programs. The mark comes first,
	# because the secrets can take a person some time.
	rr_e=$( (printf x >"programs/$rr_digest.used") 2>&1) || rr_fail "$rr_e"
	[ -x "programs/$rr_digest" ] || rr_fail "the program is not there any longer"
	rr_e=$(mkdir -p "$rr_run" 2>&1) || rr_fail "$rr_e"
	rr_files && { [ "$rr_prints" != 1 ] || : >"$rr_run/prints"; } || rr_fail "the directory $rr_run cannot be written"
	# rr_try ARGUMENT...: lets the program check its command line.
	rr_try() {
		rr_e=$(cd "${rr_home:-.}" 2>&1 && "$rr_dir/programs/$rr_digest" --runcil:check "$@" 2>&1 </dev/null)
	}
	rr_check rr_try
	rr_i=$?
	if [ $rr_i != 0 ]; then
		# Another call can have started the program meanwhile.
		[ -e "$rr_run/report" ] || rm -rf "$rr_run"
		rr_e="$rr_e
"
		printf 'refused %s %s\n' $rr_i "$(($(printf %s "$rr_e" | wc -c)))"
		printf %s "$rr_e"
		exit 0
	fi
	printf 'ready\n'
	# The line of the secrets is empty for a program that has none. It comes in
	# every case: without it, the tool did not get the line above, and tells
	# the person that nothing has started. A line without its line feed is not
	# complete.
	IFS= read -r rr_line || exit 1
	# Only one call can make the file. The program starts once.
	if rr_e=$( (set -C && : >"$rr_run/report") 2>&1); then
		# What nobody needs any more: programs, runs that ended or whose
		# program is gone, and what a start left that was cut off.
		find programs -type f ! -name '*.used' -mtime +6 2>/dev/null | while IFS= read -r rr_f; do
			[ -n "$(find "$rr_f.used" -mtime -7 2>/dev/null)" ] || rm -f "$rr_f" "$rr_f.used"
		done
		for rr_f in runs/*; do
			if [ -e "$rr_f/status" ]; then
				# The time of its end. A program can be quiet for long.
				[ -n "$(find "$rr_f/status" -mtime +29 2>/dev/null)" ] || continue
			elif [ -e "$rr_f/report" ]; then
				rr_n=99
				[ -n "$(find "$rr_f/report" -mtime +29 2>/dev/null)" ] && ! rr_lives "$rr_f" || continue
				# A program that has just ended gets its status a moment later.
				sleep 1
				[ ! -e "$rr_f/status" ] || continue
			else
				[ -n "$(find "$rr_f" -prune -mtime +0 2>/dev/null)" ] || continue
			fi
			rm -rf "$rr_f"
		done
		# rr_exec ARGUMENT...: becomes the program. The shell with this process
		# id has said who it is before.
		rr_exec() {
			sh -c "$rr_begin" "$rr_run" "$rr_home" "$rr_dir/programs/$rr_digest" "$@"
		}
		rr_begin=$rr_functions'
rr_who $$
printf "%s\n%s\n" $$ "$rr_t" >"$0/process"
exec </dev/null >"$0/output" 2>>"$0/report"
umask '$rr_umask'
if [ -n "$1" ]; then cd "$1" || exit; else cd || cd /; fi
shift
exec "$@"'
		# A shell may close a descriptor that an earlier exec opened, and ksh93
		# does it. So the last exec names it too.
		[ "$rr_secrets" != 1 ] || rr_begin="exec 3<&0
$rr_begin 3<&3"
		(
			trap '' HUP
			[ "$rr_plain" != 1 ] || export NO_COLOR=1
			printf '%s\n' "$rr_line" | rr_program rr_exec
			printf '%s\n' $? >"$rr_run/status.new"
			mv -f "$rr_run/status.new" "$rr_run/status"
		) </dev/null >/dev/null 2>&1 &
	elif [ ! -e "$rr_run/report" ]; then
		rr_fail "$rr_e"
	fi
	rr_line=
fi
printf 'started\n'
rr_follow "$rr_run" "$rr_from"
