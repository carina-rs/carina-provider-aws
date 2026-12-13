#!/bin/bash
# Test: upstream exports are read from saved state across sibling work dirs.

# Shared helpers can print plan/state diagnostics on failure. Redact those too.
redact_output() {
    sed -E \
        -e 's#arn:[^[:space:]]+#[redacted ARN]#g' \
        -e 's#https?://[^[:space:]]+#[redacted URL]#g' \
        -e 's/[0-9]{12}/[redacted account]/g'
}

(
    source "$(dirname "$0")/../../shared/_helpers.sh"

    UP_DIR=""
    DOWN_DIR=""
    CONFIG_DIR=""
    ACTIVE_WORK_DIR=""

    downstream_state_is_empty() {
        local state_json

        if [ -z "$DOWN_DIR" ] || [ ! -d "$DOWN_DIR" ]; then
            return 0
        fi
        state_json=$(carina_state_json "$DOWN_DIR") || return 1
        jq -e '(.state == "absent") or (.state == "present" and .resources == [])' \
            <<< "$state_json" >/dev/null
    }

    # Called by the EXIT trap below.
    # shellcheck disable=SC2329
    cleanup_upstream_exports() {
        local exit_status=$?
        local work_dir

        if [ -n "$CONFIG_DIR" ]; then
            rm -rf "$CONFIG_DIR"
        fi
        ACTIVE_WORK_DIR=""
        for work_dir in "$DOWN_DIR" "$UP_DIR"; do
            if [ -z "$work_dir" ]; then
                continue
            fi
            if [ "$work_dir" = "$UP_DIR" ] && [ -n "$DOWN_DIR" ]; then
                echo "  Upstream retained because the downstream registry entry could not be released: $UP_DIR" >&2
                continue
            fi
            if [ -d "$work_dir" ] && \
               compgen -G "$work_dir/*.crn" >/dev/null; then
                echo "  Cleanup: destroying resources..."
                (
                    cd "$work_dir" || exit 1
                    if declare -F with_account_creds >/dev/null; then
                        with_account_creds "$CARINA_BIN" destroy --auto-approve . >/dev/null 2>&1 || true
                        with_account_creds "$CARINA_BIN" destroy --auto-approve . >/dev/null 2>&1 || true
                    else
                        "$CARINA_BIN" destroy --auto-approve . >/dev/null 2>&1 || true
                        "$CARINA_BIN" destroy --auto-approve . >/dev/null 2>&1 || true
                    fi
                ) || true
            fi
            if release_acceptance_work_dir "$work_dir"; then
                if [ "$work_dir" = "$DOWN_DIR" ]; then
                    DOWN_DIR=""
                else
                    UP_DIR=""
                fi
            else
                echo "  Registry entry retained after EXIT cleanup: $work_dir" >&2
            fi
        done
        return "$exit_status"
    }
    trap cleanup_upstream_exports EXIT

    echo "Test: upstream_state / exports"
    echo ""

    # Measured in ap-northeast-1 on 2026-12-13: AWS.SimpleQueueService.QueueDeletedRecently
    # rejects recreating a queue within 60 seconds of deletion.
    SUFFIX="$(uuidgen | tr -d - | tr 'A-Z' 'a-z' | head -c 8)"
    export SUFFIX

    # Register downstream first so orphan cleanup visits it before upstream.
    UPSTREAM_ENTRY_NAME="test_$((CARINA_CUSTOM_TEST_INDEX + 1))"
    CONFIG_DIR=$(mktemp -d)
    # shellcheck disable=SC2016
    UPSTREAM_SOURCE="../$UPSTREAM_ENTRY_NAME" envsubst '${UPSTREAM_SOURCE} ${SUFFIX}' \
        < "$SCRIPT_DIR/downstream.crn" > "$CONFIG_DIR/main.crn"
    register_acceptance_work_dir \
        "upstream_exports/downstream" "$CONFIG_DIR/main.crn" DOWN_DIR
    # shellcheck disable=SC2016
    envsubst '${SUFFIX}' < "$SCRIPT_DIR/upstream_step2.crn" > "$CONFIG_DIR/main.crn"
    register_acceptance_work_dir \
        "upstream_exports/upstream" "$CONFIG_DIR/main.crn" UP_DIR
    if [ "$(basename "$UP_DIR")" != "$UPSTREAM_ENTRY_NAME" ]; then
        echo "FAIL: expected upstream registry entry $UPSTREAM_ENTRY_NAME, got $(basename "$UP_DIR")" >&2
        exit 1
    fi
    rm -rf "$CONFIG_DIR"
    CONFIG_DIR=""

    cd "$UP_DIR"
    prepare_work_dir "$UP_DIR"
    run_step "step0: init upstream" "$CARINA_BIN" init .
    cd "$DOWN_DIR"
    prepare_work_dir "$DOWN_DIR"
    run_step "step0: init downstream" "$CARINA_BIN" init .

    PLAN_OUTPUT=""
    PLAN_RC=0
    carina_plan_verify "$DOWN_DIR" PLAN_OUTPUT || PLAN_RC=$?
    printf "  %-50s" "assert: missing upstream state fails plan"
    if [ "$PLAN_RC" -eq 1 ] && \
       grep -Fq "upstream_state 'up': no state found at" <<< "$PLAN_OUTPUT"; then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL (expected exit 1 and upstream diagnostic)"
        printf '%s\n' "$PLAN_OUTPUT"
        TEST_FAILED=$((TEST_FAILED + 1))
    fi

    cd "$UP_DIR"
    # shellcheck disable=SC2016
    envsubst '${SUFFIX}' < "$SCRIPT_DIR/upstream_step1.crn" > "$UP_DIR/main.crn"
    prepare_work_dir "$UP_DIR"
    run_step "step1: apply upstream (blue)" "$CARINA_BIN" apply --auto-approve .
    run_plan_verify_step "step1: plan-verify upstream" "$UP_DIR"

    # Changing configuration alone must not change the downstream's upstream view.
    # shellcheck disable=SC2016
    envsubst '${SUFFIX}' < "$SCRIPT_DIR/upstream_step2.crn" > "$UP_DIR/main.crn"
    prepare_work_dir "$UP_DIR"

    cd "$DOWN_DIR"
    run_step "step2: apply downstream (saved blue state)" "$CARINA_BIN" apply --auto-approve .
    run_plan_verify_step "step2: plan-verify downstream" "$DOWN_DIR"

    CONSUMER_PATH=".resources[]
        | select(.provider == \"aws\" and .resource_type == \"sqs.Queue\"
            and .current.attributes.queue_name == \"carina-acc-test-upstream-exports-consumer-${SUFFIX}\")"
    DLQ_PATH=".resources[]
        | select(.provider == \"aws\" and .resource_type == \"sqs.Queue\"
            and .current.attributes.queue_name == \"carina-acc-test-upstream-exports-dlq-${SUFFIX}\")"

    assert_state_value "assert: downstream Stage is blue" \
        "$CONSUMER_PATH | .current.attributes.tags.Stage" "blue" "$DOWN_DIR"
    assert_state_value "assert: missing export uses fallback" \
        "$CONSUMER_PATH | .current.attributes.tags.Added" "fallback" "$DOWN_DIR"

    printf "  %-50s" "assert: downstream DLQ matches upstream queue"
    DLQ_ARN=""
    REDRIVE_ARN=""
    if DLQ_ARN=$(carina_state_query "$UP_DIR" "$DLQ_PATH | .current.attributes.queue_arn") && \
       REDRIVE_ARN=$(carina_state_query "$DOWN_DIR" \
           "$CONSUMER_PATH | .current.attributes.redrive_policy
            | .dead_letter_target_arn // .deadLetterTargetArn") && \
       [ "$DLQ_ARN" = "$REDRIVE_ARN" ]; then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL (state query failed or DLQ mismatch)"
        TEST_FAILED=$((TEST_FAILED + 1))
    fi

    cd "$UP_DIR"
    run_step "step3: apply upstream (green + added)" "$CARINA_BIN" apply --auto-approve .
    run_plan_verify_step "step3: plan-verify upstream" "$UP_DIR"

    PLAN_OUTPUT=""
    PLAN_RC=0
    carina_plan_verify "$DOWN_DIR" PLAN_OUTPUT || PLAN_RC=$?
    printf "  %-50s" "assert: downstream plan sees green and present"
    if [ "$PLAN_RC" -eq 2 ] && \
       grep -Fq "'green'" <<< "$PLAN_OUTPUT" && grep -Fq "'present'" <<< "$PLAN_OUTPUT"; then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL (expected exit 2, green and present)"
        printf '%s\n' "$PLAN_OUTPUT"
        TEST_FAILED=$((TEST_FAILED + 1))
    fi

    cd "$DOWN_DIR"
    run_step "step4: apply downstream (updated exports)" "$CARINA_BIN" apply --auto-approve .
    run_plan_verify_step "step4: plan-verify downstream" "$DOWN_DIR"
    assert_state_value "assert: downstream Stage is green" \
        "$CONSUMER_PATH | .current.attributes.tags.Stage" "green" "$DOWN_DIR"
    assert_state_value "assert: downstream Added is present" \
        "$CONSUMER_PATH | .current.attributes.tags.Added" "present" "$DOWN_DIR"

    run_step "step5: destroy downstream" "$CARINA_BIN" destroy --auto-approve .
    cd "$SCRIPT_DIR"
    if release_acceptance_work_dir "$DOWN_DIR"; then
        DOWN_DIR=""
    else
        TEST_FAILED=$((TEST_FAILED + 1))
    fi
    if downstream_state_is_empty; then
        cd "$UP_DIR"
        run_step "step5: destroy upstream" "$CARINA_BIN" destroy --auto-approve .
        cd "$SCRIPT_DIR"
        if release_acceptance_work_dir "$UP_DIR"; then
            UP_DIR=""
        else
            TEST_FAILED=$((TEST_FAILED + 1))
        fi
    else
        echo "  Upstream retained because the downstream still has state: $UP_DIR" >&2
    fi
    ACTIVE_WORK_DIR=""

    finish_test
) 2>&1 | (trap '' INT TERM; redact_output)
exit "${PIPESTATUS[0]}"
