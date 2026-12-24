# cancel: asks the run rr_id to end.
rr_base || rr_fail "the machine has no run"
[ -e "runs/$rr_id/report" ] || rr_fail "the machine has no run $rr_id: it did not start, or it is older than 30 days"
# A run that is starting has no process for a moment.
rr_n=0
while [ ! -e "runs/$rr_id/status" ] && rr_lives "runs/$rr_id" && [ -z "$rr_w" ]; do
	sleep 0.1 2>/dev/null || sleep 1
done
if [ -e "runs/$rr_id/status" ] || ! rr_lives "runs/$rr_id"; then
	[ -e "runs/$rr_id/status" ] || [ -n "$rr_w" ] || [ -n "$(find "runs/$rr_id/report" -mmin +1 2>/dev/null)" ] ||
		rr_fail "the run $rr_id is still starting: try again in a minute"
	printf 'ended\n'
	exit 0
fi
kill -TERM "$rr_p" 2>/dev/null || rr_fail "the program cannot be signaled"
printf 'canceled\n'
