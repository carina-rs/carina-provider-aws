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

# SQS name reuse <60s: AWS.SimpleQueueService.QueueDeletedRecently (ap-northeast-1, 2026-12-13).
SUFFIX="$(uuidgen | tr -d - | tr 'A-Z' 'a-z' | head -c 8)"
export SUFFIX

SETUP_DIR=""
MAIN_DIR=""
DENIED_DIR=""
CONFIG_DIR=""

assume_role_queues_empty() {
    local work_dir
    local state_json
    local state_remains=0

    for work_dir in "$DENIED_DIR" "$MAIN_DIR"; do
        if [ -n "$work_dir" ] && [ -d "$work_dir" ]; then
            if ! state_json=$(carina_state_json "$work_dir") || \
               ! jq -e '
                    (.state == "absent")
                    or (.state == "present" and .resources == [])
                ' <<< "$state_json" >/dev/null; then
                if [ "$state_remains" -eq 0 ]; then
                    echo "  Setup entry (role) retained because queue state remains: $SETUP_DIR" >&2
                fi
                echo "    Queue work dir: $work_dir" >&2
                state_remains=1
            fi
        fi
    done
    [ "$state_remains" -eq 0 ]
}

cleanup_assume_role() {
    local work_dir

    # Queues must be deleted through the assumed role before its own teardown.
    for work_dir in "$DENIED_DIR" "$MAIN_DIR" "$SETUP_DIR"; do
        if [ -n "$work_dir" ] && [ -d "$work_dir" ] && \
           compgen -G "$work_dir/*.crn" > /dev/null; then
            if [ "$work_dir" = "$SETUP_DIR" ] && ! assume_role_queues_empty; then
                continue
            fi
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

CONFIG_DIR=$(mktemp -d)
# shellcheck disable=SC2016
envsubst '${SUFFIX}' < "$SCRIPT_DIR/assume_role_setup.crn" > "$CONFIG_DIR/main.crn"
register_acceptance_work_dir \
    "provider_instances/assume_role_setup" "$CONFIG_DIR/main.crn" SETUP_DIR
rm -rf "$CONFIG_DIR"
CONFIG_DIR=""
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
    local propagation_attempt
    local role_assumable=0

    for propagation_attempt in {1..30}; do
        if aws sts assume-role --role-arn "$ROLE_ARN" \
            --role-session-name carina-acc-propagation \
            --query 'Credentials.Expiration' --output text >/dev/null 2>&1; then
            role_assumable=1
            break
        fi
        if [ "$propagation_attempt" -lt 30 ]; then
            perl -e 'select(undef,undef,undef,2)'
        fi
    done
    printf "  %-50s" "setup: wait for role propagation"
    if [ "$role_assumable" -eq 1 ]; then
        echo "OK (role became assumable after $propagation_attempt attempts)"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL (role not assumable after $propagation_attempt attempts)"
        TEST_FAILED=$((TEST_FAILED + 1))
        return 0
    fi

    CONFIG_DIR=$(mktemp -d)
    # shellcheck disable=SC2016
    ROLE_ARN="$ROLE_ARN" envsubst '${ROLE_ARN} ${SUFFIX}' \
        < "$SCRIPT_DIR/assume_role_main.crn" > "$CONFIG_DIR/main.crn"
    register_acceptance_work_dir \
        "provider_instances/assume_role_main" "$CONFIG_DIR/main.crn" MAIN_DIR
    rm -rf "$CONFIG_DIR"
    CONFIG_DIR=""
    ACTIVE_WORK_DIR="$MAIN_DIR"
    cd "$MAIN_DIR"

    prepare_work_dir "$MAIN_DIR"
    run_step "main: init" "$CARINA_BIN" init .

    # IAM propagation was checked above; keep the main apply to a single attempt.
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
        ".resources[] | select(.current.attributes.queue_name == \"carina-acc-test-instances-assumed-allowed-${SUFFIX}\") | .current.attributes.queue_name" \
        "carina-acc-test-instances-assumed-allowed-${SUFFIX}" "$MAIN_DIR"

    printf "  %-50s" "assert: allowed queue exists in AWS"
    if queue_output=$(aws sqs get-queue-url \
        --queue-name "carina-acc-test-instances-assumed-allowed-${SUFFIX}" \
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
    ROLE_ARN="$ROLE_ARN" envsubst '${ROLE_ARN} ${SUFFIX}' \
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
    # AWS reports "sqs:createqueue" in lowercase (ap-northeast-1, 2026-12-13).
    if [ "$apply_status" -ne 0 ] && \
        printf '%s\n' "$apply_output" | grep -E 'AccessDenied|not authorized' | \
        grep -qi 'sqs:CreateQueue'; then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL (exit $apply_status)"
        printf '  %s\n' "$apply_output"
        TEST_FAILED=$((TEST_FAILED + 1))
    fi

    printf "  %-50s" "assert: denied queue was not created"
    if queue_output=$(aws sqs get-queue-url \
        --queue-name "carina-acc-test-instances-assumed-denied-${SUFFIX}" \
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
    FAILED_BEFORE_DESTROY="$TEST_FAILED"
    run_step "denied: destroy" "$CARINA_BIN" destroy --auto-approve .
    if [ "$TEST_FAILED" -ne "$FAILED_BEFORE_DESTROY" ]; then
        finish_test
    fi
    if ! release_acceptance_work_dir "$DENIED_DIR"; then
        TEST_FAILED=$((TEST_FAILED + 1))
        finish_test
    fi
    DENIED_DIR=""
    ACTIVE_WORK_DIR=""
fi

if [ -n "$MAIN_DIR" ]; then
    cd "$MAIN_DIR"
    FAILED_BEFORE_DESTROY="$TEST_FAILED"
    run_step "main: destroy" "$CARINA_BIN" destroy --auto-approve .
    if [ "$TEST_FAILED" -ne "$FAILED_BEFORE_DESTROY" ]; then
        finish_test
    fi
    if ! release_acceptance_work_dir "$MAIN_DIR"; then
        TEST_FAILED=$((TEST_FAILED + 1))
        finish_test
    fi
    MAIN_DIR=""
    ACTIVE_WORK_DIR=""
fi

cd "$SETUP_DIR"
run_step "setup: destroy" "$CARINA_BIN" destroy --auto-approve .
if ! release_acceptance_work_dir "$SETUP_DIR"; then
    TEST_FAILED=$((TEST_FAILED + 1))
    finish_test
fi
SETUP_DIR=""
ACTIVE_WORK_DIR=""

finish_test
