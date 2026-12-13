#!/bin/bash
# Test: a named aws instance assumes a test role and respects its SQS policy.
# Mask account IDs in all diagnostics, including shared helpers and EXIT cleanup.
if [ "${CARINA_PROVIDER_INSTANCES_MASKED_OUTPUT:-}" != 1 ]; then
    set -o pipefail
    CARINA_PROVIDER_INSTANCES_MASKED_OUTPUT=1 bash "$0" "$@" 2>&1 | (trap '' INT TERM; exec sed -E 's/[0-9]{12}/<P>/g')
    exit "${PIPESTATUS[0]}"
fi
source "$(dirname "$0")/../../shared/_helpers.sh"

echo "Test: provider_instances assume_role"
echo ""

SETUP_DIR=""
MAIN_DIR=""
DENIED_DIR=""
CONFIG_DIR=""

cleanup_assume_role() {
    local work_dir

    # Queues must be deleted through the assumed role before its own teardown.
    for work_dir in "$DENIED_DIR" "$MAIN_DIR" "$SETUP_DIR"; do
        if [ -n "$work_dir" ] && [ -d "$work_dir" ] && \
           compgen -G "$work_dir/*.crn" > /dev/null; then
            echo "  Cleanup: destroying resources..."
            (
                cd "$work_dir" || exit 1
                "$CARINA_BIN" destroy --auto-approve . || true
                "$CARINA_BIN" destroy --auto-approve . || true
            ) || true
            echo "  Registry entry retained after EXIT cleanup: $work_dir" >&2
        fi
    done
    if [ -n "$CONFIG_DIR" ]; then
        rm -rf "$CONFIG_DIR"
    fi
}
trap cleanup_assume_role EXIT

register_acceptance_work_dir \
    "provider_instances/assume_role_setup" "$SCRIPT_DIR/assume_role_setup.crn" SETUP_DIR
ACTIVE_WORK_DIR="$SETUP_DIR"
cd "$SETUP_DIR"

prepare_work_dir "$SETUP_DIR"
run_step "setup: init" "$CARINA_BIN" init .
run_step "setup: apply" "$CARINA_BIN" apply --auto-approve .
run_plan_verify_step "setup: plan-verify (no changes)" "$SETUP_DIR"

printf "  %-50s" "assert: setup role ARN is available"
if ROLE_ARN=$(carina_state_query "$SETUP_DIR" \
    '.resources[] | select(.resource_type == "iam.Role") | .current.attributes.arn'); then
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL (state query failed)"
    TEST_FAILED=$((TEST_FAILED + 1))
    finish_test
fi

run_assume_role_cases() {
    local apply_output
    local apply_status
    local queue_output

    CONFIG_DIR=$(mktemp -d)
    # shellcheck disable=SC2016
    ROLE_ARN="$ROLE_ARN" envsubst '${ROLE_ARN}' \
        < "$SCRIPT_DIR/assume_role_main.crn" > "$CONFIG_DIR/main.crn"
    register_acceptance_work_dir \
        "provider_instances/assume_role_main" "$CONFIG_DIR/main.crn" MAIN_DIR
    rm -rf "$CONFIG_DIR"
    CONFIG_DIR=""
    ACTIVE_WORK_DIR="$MAIN_DIR"
    cd "$MAIN_DIR"

    prepare_work_dir "$MAIN_DIR"
    run_step "main: init" "$CARINA_BIN" init .

    # Attempt the apply once so IAM propagation failures remain visible.
    printf "  %-50s" "main: apply"
    if apply_output=$("$CARINA_BIN" apply --auto-approve . 2>&1); then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL"
        printf '  %s\n' "$apply_output"
        TEST_FAILED=$((TEST_FAILED + 1))
        return 0
    fi
    run_plan_verify_step "main: plan-verify (no changes)" "$MAIN_DIR"

    assert_state_value "assert: allowed queue is in state" \
        '.resources[] | select(.current.attributes.queue_name == "carina-acc-test-instances-assumed-allowed") | .current.attributes.queue_name' \
        "carina-acc-test-instances-assumed-allowed" "$MAIN_DIR"

    printf "  %-50s" "assert: allowed queue exists in AWS"
    if queue_output=$(aws sqs get-queue-url \
        --queue-name carina-acc-test-instances-assumed-allowed \
        --region ap-northeast-1 --query QueueUrl --output text 2>&1); then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL"
        printf '  %s\n' "$queue_output"
        TEST_FAILED=$((TEST_FAILED + 1))
    fi

    CONFIG_DIR=$(mktemp -d)
    # shellcheck disable=SC2016
    ROLE_ARN="$ROLE_ARN" envsubst '${ROLE_ARN}' \
        < "$SCRIPT_DIR/assume_role_denied.crn" > "$CONFIG_DIR/main.crn"
    register_acceptance_work_dir \
        "provider_instances/assume_role_denied" "$CONFIG_DIR/main.crn" DENIED_DIR
    rm -rf "$CONFIG_DIR"
    CONFIG_DIR=""
    ACTIVE_WORK_DIR="$DENIED_DIR"
    cd "$DENIED_DIR"

    prepare_work_dir "$DENIED_DIR"
    run_step "denied: init" "$CARINA_BIN" init .

    printf "  %-50s" "step: apply outside the role's policy is denied"
    apply_status=0
    apply_output=$("$CARINA_BIN" apply --auto-approve . 2>&1) || apply_status=$?
    if [ "$apply_status" -ne 0 ] && \
        printf '%s\n' "$apply_output" | grep -Eq 'AccessDenied|not authorized'; then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL (exit $apply_status)"
        printf '  %s\n' "$apply_output"
        TEST_FAILED=$((TEST_FAILED + 1))
    fi

    printf "  %-50s" "assert: denied queue was not created"
    if queue_output=$(aws sqs get-queue-url \
        --queue-name carina-acc-test-instances-assumed-denied \
        --region ap-northeast-1 --query QueueUrl --output text 2>&1); then
        echo "FAIL (denied queue exists)"
        printf '  %s\n' "$queue_output"
        TEST_FAILED=$((TEST_FAILED + 1))
    else
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    fi
}

run_assume_role_cases

if [ -n "$DENIED_DIR" ]; then
    cd "$DENIED_DIR"
    run_step "denied: destroy" "$CARINA_BIN" destroy --auto-approve .
    if ! release_acceptance_work_dir "$DENIED_DIR"; then
        TEST_FAILED=$((TEST_FAILED + 1))
        finish_test
    fi
    DENIED_DIR=""
    ACTIVE_WORK_DIR=""
fi

cd "$MAIN_DIR"
run_step "main: destroy" "$CARINA_BIN" destroy --auto-approve .
if ! release_acceptance_work_dir "$MAIN_DIR"; then
    TEST_FAILED=$((TEST_FAILED + 1))
    finish_test
fi
MAIN_DIR=""
ACTIVE_WORK_DIR=""

cd "$SETUP_DIR"
run_step "setup: destroy" "$CARINA_BIN" destroy --auto-approve .
if ! release_acceptance_work_dir "$SETUP_DIR"; then
    TEST_FAILED=$((TEST_FAILED + 1))
    finish_test
fi
SETUP_DIR=""
ACTIVE_WORK_DIR=""

finish_test
