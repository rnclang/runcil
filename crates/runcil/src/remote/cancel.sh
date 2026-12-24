# cancel: asks the run rr_id to end.
rr_base || rr_fail "the machine has no run"
[ -e "runs/$rr_id/report" ] || rr_fail "the machine has no run $rr_id: it did not start, or it is older than 30 days"
rr_n=99
if [ -e "runs/$rr_id/status" ] || ! rr_lives "runs/$rr_id"; then
	printf 'ended\n'
	exit 0
fi
kill -TERM "$rr_p" 2>/dev/null || rr_fail "the program cannot be signaled"
printf 'canceled\n'
