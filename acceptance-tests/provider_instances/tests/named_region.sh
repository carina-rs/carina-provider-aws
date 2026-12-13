#!/bin/bash
# Test: named aws provider instances route queues and updates across regions.
# Mask account IDs in all diagnostics, including shared helpers and EXIT cleanup.
if [ "${CARINA_PROVIDER_INSTANCES_MASKED_OUTPUT:-}" != 1 ]; then
    set -o pipefail
    CARINA_PROVIDER_INSTANCES_MASKED_OUTPUT=1 bash "$0" "$@" 2>&1 | (trap '' INT TERM; exec sed -E 's/[0-9]{12}/<P>/g')
    exit "${PIPESTATUS[0]}"
fi
source "$(dirname "$0")/../../shared/_helpers.sh"

echo "Test: provider_instances named regions"
echo ""

# SQS name reuse <60s: AWS.SimpleQueueService.QueueDeletedRecently (ap-northeast-1, 2026-12-13).
SUFFIX="$(uuidgen | tr -d - | tr 'A-Z' 'a-z' | head -c 8)"
export SUFFIX
USE1_QUEUE_NAME="carina-acc-test-instances-use1-${SUFFIX}"
DEFAULT_QUEUE_NAME="carina-acc-test-instances-default-${SUFFIX}"
USE1_PATH=".resources[] | select(.current.attributes.queue_name == \"$USE1_QUEUE_NAME\")"
DEFAULT_PATH=".resources[] | select(.current.attributes.queue_name == \"$DEFAULT_QUEUE_NAME\")"

CONFIG_DIR=$(mktemp -d)
# shellcheck disable=SC2016
envsubst '${SUFFIX}' < "$SCRIPT_DIR/named_region_step1.crn" > "$CONFIG_DIR/main.crn"
WORK_DIR=""
register_acceptance_work_dir \
    "provider_instances/named_region" "$CONFIG_DIR/main.crn" WORK_DIR
rm -rf "$CONFIG_DIR"
ACTIVE_WORK_DIR="$WORK_DIR"
cd "$WORK_DIR"

prepare_work_dir "$WORK_DIR"
run_step "step0: init" "$CARINA_BIN" init .
run_step "step1: apply" "$CARINA_BIN" apply --auto-approve .
run_plan_verify_step "step1: plan-verify (no changes)" "$WORK_DIR"

printf "  %-50s" "assert: use1 queue ARN is in us-east-1"
USE1_ARN=""
if USE1_ARN=$(carina_state_query "$WORK_DIR" "$USE1_PATH | .current.attributes.queue_arn") && \
    [[ "$USE1_ARN" == *":us-east-1:"* ]]; then
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL (got '$USE1_ARN')"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

printf "  %-50s" "assert: default queue ARN is in ap-northeast-1"
DEFAULT_ARN=""
if DEFAULT_ARN=$(carina_state_query "$WORK_DIR" "$DEFAULT_PATH | .current.attributes.queue_arn") && \
    [[ "$DEFAULT_ARN" == *":ap-northeast-1:"* ]]; then
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL (got '$DEFAULT_ARN')"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

printf "  %-50s" "assert: default RemoteQueueArn equals use1 ARN"
REMOTE_QUEUE_ARN=""
if REMOTE_QUEUE_ARN=$(carina_state_query "$WORK_DIR" \
    "$DEFAULT_PATH | .current.attributes.tags.RemoteQueueArn") && \
    [ -n "$USE1_ARN" ] && [ "$REMOTE_QUEUE_ARN" = "$USE1_ARN" ]; then
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL (expected '$USE1_ARN', got '$REMOTE_QUEUE_ARN')"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

printf "  %-50s" "assert: use1 queue exists in us-east-1"
USE1_QUEUE_URL=""
USE1_CREATED_TIMESTAMP=""
if QUEUE_OUTPUT=$(aws sqs get-queue-url --queue-name "$USE1_QUEUE_NAME" \
    --region us-east-1 --query QueueUrl --output text 2>&1); then
    USE1_QUEUE_URL="$QUEUE_OUTPUT"
    USE1_CREATED_TIMESTAMP=$(aws sqs get-queue-attributes --region us-east-1 \
        --queue-url "$USE1_QUEUE_URL" --attribute-names CreatedTimestamp \
        --query 'Attributes.CreatedTimestamp' --output text 2>/dev/null) || USE1_CREATED_TIMESTAMP=""
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL"
    printf '  %s\n' "$QUEUE_OUTPUT"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

printf "  %-50s" "assert: use1 queue is absent in ap-northeast-1"
if QUEUE_OUTPUT=$(aws sqs get-queue-url --queue-name "$USE1_QUEUE_NAME" \
    --region ap-northeast-1 --query QueueUrl --output text 2>&1); then
    echo "FAIL (queue exists in the default region)"
    printf '  %s\n' "$QUEUE_OUTPUT"
    TEST_FAILED=$((TEST_FAILED + 1))
else
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
fi

# Replacing main.crn removes its source override; prepare_work_dir injects it again.
# shellcheck disable=SC2016
envsubst '${SUFFIX}' < "$SCRIPT_DIR/named_region_step2.crn" > "$WORK_DIR/main.crn"
prepare_work_dir "$WORK_DIR"
run_step "step2: apply" "$CARINA_BIN" apply --auto-approve .
run_plan_verify_step "step2: plan-verify (no changes)" "$WORK_DIR"

printf "  %-50s" "assert: use1 queue was updated in place (CreatedTimestamp unchanged)"
UPDATED_USE1_CREATED_TIMESTAMP=""
if [ -n "$USE1_QUEUE_URL" ] && \
    UPDATED_USE1_CREATED_TIMESTAMP=$(aws sqs get-queue-attributes --region us-east-1 \
        --queue-url "$USE1_QUEUE_URL" --attribute-names CreatedTimestamp \
        --query 'Attributes.CreatedTimestamp' --output text 2>/dev/null) && \
    [ -n "$USE1_CREATED_TIMESTAMP" ] && [ -n "$UPDATED_USE1_CREATED_TIMESTAMP" ] && \
    [ "$UPDATED_USE1_CREATED_TIMESTAMP" = "$USE1_CREATED_TIMESTAMP" ]; then
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

assert_state_value "assert: use1 visibility_timeout is 60" \
    "$USE1_PATH | .current.attributes.visibility_timeout" "60" "$WORK_DIR"

printf "  %-50s" "assert: AWS use1 VisibilityTimeout is 60"
VISIBILITY_TIMEOUT=""
if [ -n "$USE1_QUEUE_URL" ] && \
    VISIBILITY_TIMEOUT=$(aws sqs get-queue-attributes --region us-east-1 \
        --queue-url "$USE1_QUEUE_URL" --attribute-names VisibilityTimeout \
        --query Attributes.VisibilityTimeout --output text 2>&1) && \
    [ "$VISIBILITY_TIMEOUT" = "60" ]; then
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL (expected '60', got '$VISIBILITY_TIMEOUT')"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

run_step "step3: destroy" "$CARINA_BIN" destroy --auto-approve .
if ! release_acceptance_work_dir "$WORK_DIR"; then
    TEST_FAILED=$((TEST_FAILED + 1))
    finish_test
fi
ACTIVE_WORK_DIR=""

finish_test
