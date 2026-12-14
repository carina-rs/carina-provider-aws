#!/bin/bash
# Test: interrupt bucket emptying once (carina#4744), then complete it on rerun.
# shellcheck source=../../shared/_helpers.sh
source "$(dirname "$0")/../../shared/_helpers.sh"
# shellcheck source=_helpers.sh
source "$SCRIPT_DIR/tests/_helpers.sh"

echo "Test: state_bucket_delete interrupted rerun (carina#4744, #4749)"
echo ""

create_fixture interrupted_rerun versioned.crn

# More pages give SIGTERM time to arrive while the provider is emptying S3.
echo "  step2: upload 5,000 keys twice (10,000 versions)"
upload_objects 5000 'first upload'
upload_objects 5000 'second upload with different, longer contents'
read_version_counts
required_step "assert: 10,000 versions uploaded" test "$VERSION_COUNT" -eq 10000

prepare_probe
DELETE_LOG="$TEMP_DIR/interrupted-delete.log"
# exec replaces this background subshell: $! is Carina's PID, not a wrapper's.
(
    unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN AWS_SECURITY_TOKEN
    exec "$CARINA_BIN" state bucket-delete --force "$BUCKET" .
) > "$DELETE_LOG" 2>&1 &
DELETE_PID=$!

wait_for_emptying() {
    local attempt
    for ((attempt = 0; attempt < 120; attempt++)); do
        if grep -Fq 'Emptying bucket...' "$DELETE_LOG"; then
            return 0
        fi
        if ! kill -0 "$DELETE_PID" 2>/dev/null; then
            break
        fi
        sleep 1
    done
    echo "  Did not observe 'Emptying bucket...' before exit or timeout" >&2
    cat "$DELETE_LOG" >&2
    return 1
}

required_step "step4: wait for bucket emptying to start" wait_for_emptying
sleep 2
TERM_SENT_AT=$(date +%s)
required_step "step4: send SIGTERM to Carina" kill -TERM "$DELETE_PID"
echo "  Sent SIGTERM to Carina PID $DELETE_PID"
DELETE_STATUS=0
wait "$DELETE_PID" || DELETE_STATUS=$?
DELETE_PID=""
echo "  First deletion exit status: $DELETE_STATUS ($(($(date +%s) - TERM_SENT_AT))s after SIGTERM attempt)"
cat "$DELETE_LOG"

# Prove SIGTERM interrupted emptying after some, but not all, versions were removed.
required_step "assert: first deletion exited with interrupt status 130" test "$DELETE_STATUS" -eq 130
required_step "assert: first deletion logged no provider errors" \
    test "$(grep -c '^Error:' "$DELETE_LOG")" -eq 0
required_step "step4: read bucket status after interruption" read_bucket_status
echo "  Bucket still exists after first deletion: $BUCKET_EXISTS"
required_step "assert: bucket still exists after interruption" test "$BUCKET_EXISTS" = true
required_step "step4: read version counts after interruption" read_version_counts
cat "$TEMP_DIR/step.log"
required_step "assert: versions remain after interruption" test "$TOTAL_COUNT" -gt 0
required_step "assert: versions removed before interruption" test "$TOTAL_COUNT" -lt 10000

required_step "step4: rerun bucket-delete --force" \
    with_account_creds "$CARINA_BIN" state bucket-delete --force "$BUCKET" .

finish_bucket_test
