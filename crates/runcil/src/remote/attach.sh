# attach: follows the run rr_id, or the newest one, from the byte rr_from on.
rr_base || rr_fail "the machine has no run"
if [ -z "$rr_id" ]; then
	rr_f=$(ls -td runs/*/process 2>/dev/null)
	rr_f=${rr_f%%/process*}
	rr_id=${rr_f#runs/}
	[ -n "$rr_id" ] || rr_fail "the machine has no run"
fi
[ -e "runs/$rr_id/report" ] || rr_fail "the machine has no run $rr_id: it did not start, or it is older than 30 days"
printf 'run %s\n' "$rr_id"
rr_follow "runs/$rr_id" "$rr_from"
