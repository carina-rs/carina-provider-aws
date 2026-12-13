#!/bin/bash
# Test: provider default_tags merged with authored logs.LogGroup tags.
source "$(dirname "$0")/../../shared/_helpers.sh"

echo "Test: default_tags logs_log_group"
echo ""

register_acceptance_work_dir \
    "default_tags/logs_log_group.crn" "$SCRIPT_DIR/logs_log_group.crn" WORK_DIR
ACTIVE_WORK_DIR="$WORK_DIR"
cd "$WORK_DIR"

prepare_work_dir "$WORK_DIR"
run_step "step0: init (resolve provider)" "$CARINA_BIN" init .
run_step "step1: apply (create log group)" "$CARINA_BIN" apply --auto-approve .
run_plan_verify_step "step1: plan-verify (no changes)" "$WORK_DIR"

assert_state_resource_count "assert: 1 resource in state" "1" "$WORK_DIR"

FAILED_BEFORE_TAGS="$TEST_FAILED"
assert_state_value "assert: merged tags match exactly" \
    '.resources[0].current.attributes.tags == {"Environment":"acceptance-test","Owner":"authored-owner","Suite":"default-tags"}' \
    "true" \
    "$WORK_DIR"
if [ "$TEST_FAILED" -ne "$FAILED_BEFORE_TAGS" ]; then
    if ACTUAL_TAGS=$(carina_state_query "$WORK_DIR" \
        '.resources[0].current.attributes.tags | tojson'); then
        echo "  Actual tags: $ACTUAL_TAGS"
    fi
fi

run_step "step2: destroy" "$CARINA_BIN" destroy --auto-approve .
if ! release_acceptance_work_dir "$WORK_DIR"; then
    TEST_FAILED=$((TEST_FAILED + 1))
fi
ACTIVE_WORK_DIR=""

finish_test
