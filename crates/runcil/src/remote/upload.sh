# upload: takes the program rr_digest with rr_bytes bytes and the checksum
# rr_sum from the input, unless the machine has it. rr_id is the id of the run.
rr_base make
rr_e=$(mkdir -p programs runs 2>&1) || rr_fail "$rr_e"
if [ -x "programs/$rr_digest" ]; then
	printf 'there\n'
	exit 0
fi
rr_f=programs/$rr_digest.$rr_id
: >>"$rr_f" || rr_fail "the directory $rr_dir cannot be written"
rr_size "$rr_f"
[ $rr_s -le "$rr_bytes" ] || { : >"$rr_f" && rr_s=0; }
printf 'from %s\n' $rr_s
rr_e=$(cat 2>&1 >>"$rr_f") || rr_fail "the program cannot be written: $rr_e"
rr_size "$rr_f"
if [ $rr_s -lt "$rr_bytes" ]; then
	printf 'short\n'
	exit 0
fi
if [ "$(cksum <"$rr_f")" != "$rr_sum" ]; then
	rm -f "$rr_f"
	printf 'damaged\n'
	exit 0
fi
rr_e=$(chmod 700 "$rr_f" 2>&1 && mv -f "$rr_f" "programs/$rr_digest" 2>&1) || rr_fail "$rr_e"
printf 'there\n'
