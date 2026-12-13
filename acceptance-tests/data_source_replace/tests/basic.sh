#!/bin/bash
# Test: data source follows a role replaced in the same plan (carina#4656).
# shellcheck source-path=SCRIPTDIR
source "$(dirname "$0")/../../shared/_helpers.sh"

echo "Test: data_source_replace data source follows replacement"
echo ""

ROLE_NAME_PREFIX="carina-acc-test-dsrep-"
ROLE_PATH='.resources[] | select(.resource_type == "iam.Role")'
CONSUMER_PATH='.resources[] | select(.resource_type == "logs.LogGroup" and .current.attributes.log_group_name == "/carina/acceptance-test/dsrep-consumer")'

OLD_NAME=""
TEST_FINISHED_CLEANLY=false
cleanup_replaced_role() {
    cleanup
    if [ "$TEST_FINISHED_CLEANLY" = false ] && [ -n "$OLD_NAME" ] && \
        aws iam get-role --role-name "$OLD_NAME" > /dev/null 2>&1; then
        aws iam delete-role --role-name "$OLD_NAME" || true
    fi
}
trap cleanup_replaced_role EXIT

# Preserve plan diagnostics without exposing ARNs or account IDs.
print_plan_output() {
    printf '  %s\n' "$PLAN_OUTPUT" | sed -E \
        's/arn:[^[:space:]",]+/<redacted-arn>/g; s/[0-9]{12}/<redacted-account-id>/g'
}

WORK_DIR=""
register_acceptance_work_dir \
    "data_source_replace/basic" "$SCRIPT_DIR/step1.crn" WORK_DIR
ACTIVE_WORK_DIR="$WORK_DIR"
cd "$WORK_DIR" || exit 1

prepare_work_dir "$WORK_DIR"
run_step "step0: init (resolve provider)" "$CARINA_BIN" init .
run_step "step1: apply (create source + consumer)" "$CARINA_BIN" apply --auto-approve .
run_plan_verify_step "step1: plan-verify (no changes)" "$WORK_DIR"

printf "  %-50s" "assert: initial role name has expected prefix"
if OLD_NAME=$(carina_state_query "$WORK_DIR" \
    "$ROLE_PATH | .current.attributes.role_name") && \
    [[ "$OLD_NAME" == "$ROLE_NAME_PREFIX"* ]]; then
    echo "OK ($OLD_NAME)"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL (expected role name starting with $ROLE_NAME_PREFIX)"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

assert_state_value "assert: initial consumer FoundRole" \
    "$CONSUMER_PATH | .current.attributes.tags.FoundRole" \
    "$OLD_NAME" "$WORK_DIR"

cp "$SCRIPT_DIR/step2.crn" "$WORK_DIR/main.crn"
prepare_work_dir "$WORK_DIR"

PLAN_OUTPUT=""
PLAN_RC=0
carina_plan_verify "$WORK_DIR" PLAN_OUTPUT || PLAN_RC=$?

printf "  %-50s" "step2: plan replaces source role"
if [ "$PLAN_RC" -eq 2 ] && \
    grep -Eq '[-+]/[-+] aws\.iam\.Role source([[:space:]]|$)' <<< "$PLAN_OUTPUT"; then
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL (expected role replacement and exit code 2, got $PLAN_RC)"
    print_plan_output
    TEST_FAILED=$((TEST_FAILED + 1))
fi

printf "  %-50s" "assert: read does not use old role name"
if ! grep -Fq 'name_regex' <<< "$PLAN_OUTPUT"; then
    echo "FAIL (plan does not show name_regex)"
    print_plan_output
    TEST_FAILED=$((TEST_FAILED + 1))
elif grep -F 'name_regex' <<< "$PLAN_OUTPUT" | grep -Fq -- "$OLD_NAME"; then
    echo "FAIL (read is keyed by $OLD_NAME)"
    print_plan_output
    TEST_FAILED=$((TEST_FAILED + 1))
else
    echo "OK"
    TEST_PASSED=$((TEST_PASSED + 1))
fi

run_step "step2: apply (replace source + update consumer)" "$CARINA_BIN" apply --auto-approve .

printf "  %-50s" "assert: replacement has a new generated role name"
NEW_NAME=""
if NEW_NAME=$(carina_state_query "$WORK_DIR" \
    "$ROLE_PATH | .current.attributes.role_name") && \
    [[ "$NEW_NAME" == "$ROLE_NAME_PREFIX"* && "$NEW_NAME" != "$OLD_NAME" ]]; then
    echo "OK ($NEW_NAME)"
    TEST_PASSED=$((TEST_PASSED + 1))
else
    echo "FAIL (expected a new role name starting with $ROLE_NAME_PREFIX)"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

assert_state_value "assert: replacement consumer FoundRole" \
    "$CONSUMER_PATH | .current.attributes.tags.FoundRole" \
    "$NEW_NAME" "$WORK_DIR"

printf "  %-50s" "assert: old role deleted"
AWS_OUTPUT=""
for ATTEMPT in {1..10}; do
    if AWS_OUTPUT=$(aws iam get-role --role-name "$OLD_NAME" 2>&1); then
        if [ "$ATTEMPT" -eq 10 ]; then
            echo "FAIL (old role still exists: $OLD_NAME)"
            TEST_FAILED=$((TEST_FAILED + 1))
            break
        fi
        perl -e 'select(undef,undef,undef,3)'
    elif grep -Fq 'NoSuchEntity' <<< "$AWS_OUTPUT"; then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
        break
    else
        echo "FAIL (expected NoSuchEntity for $OLD_NAME)"
        TEST_FAILED=$((TEST_FAILED + 1))
        break
    fi
done

run_plan_verify_step "step2: plan-verify (no changes)" "$WORK_DIR"

run_step "step3: destroy" "$CARINA_BIN" destroy --auto-approve .
if ! release_acceptance_work_dir "$WORK_DIR"; then
    TEST_FAILED=$((TEST_FAILED + 1))
elif [ "$TEST_FAILED" -eq 0 ]; then
    TEST_FINISHED_CLEANLY=true
fi
ACTIVE_WORK_DIR=""

finish_test
