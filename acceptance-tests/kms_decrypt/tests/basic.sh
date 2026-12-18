#!/bin/bash
# Test: KMS decrypt at plan, saved-plan apply, and live apply, with no plaintext leaks.
source "$(dirname "$0")/../../shared/_helpers.sh"

capture_output() {
    local output_file="$1"
    shift
    "$@" > "$output_file" 2>&1
}

cleanup_test() {
    local exit_status=$?
    local log

    cleanup > "$TEMP_DIR/cleanup.log" 2>&1 || true
    if [ "$exit_status" -ne 0 ] || [ "$TEST_FAILED" -gt 0 ]; then
        for log in "$TEMP_DIR"/*.log; do
            [ -f "$log" ] || continue
            printf '\n--- %s ---\n' "$(basename "$log")"
            sed "s/$PLAINTEXT/<plaintext>/g" "$log"
        done
    fi
    rm -rf "$TEMP_DIR"
    return "$exit_status"
}

assert_invalid_ciphertext_plan() {
    if capture_output "$TEMP_DIR/invalid-plan.log" \
        "$CARINA_BIN" plan .; then # plan-verify-check: allow expects KMS to reject valid base64 that is not a ciphertext
        return 1
    fi
    grep -Fq -- 'kms.decrypt:' "$TEMP_DIR/invalid-plan.log"
}

assert_no_plaintext() {
    local description="$1"
    local file="$2"
    local rc=0

    printf "  %-50s" "$description"
    LC_ALL=C grep -Fq -- "$PLAINTEXT" "$file" 2>/dev/null || rc=$?
    case "$rc" in
        0)
            echo "FAIL (plaintext found)"
            TEST_FAILED=$((TEST_FAILED + 1))
            ;;
        1)
            echo "OK"
            TEST_PASSED=$((TEST_PASSED + 1))
            ;;
        *)
            echo "FAIL (could not inspect file)"
            TEST_FAILED=$((TEST_FAILED + 1))
            ;;
    esac
}

assert_vpc_tag() {
    local tag="$1"
    local actual

    printf "  %-50s" "assert: real VPC tag $tag matches plaintext"
    if ! actual=$(with_account_profile "$AWS_PROFILE" aws ec2 describe-tags --region "$REGION" \
        --filters "Name=resource-id,Values=$VPC_ID" "Name=key,Values=$tag" \
        --query 'Tags[0].Value' --output text 2>/dev/null); then
        echo "FAIL (could not read VPC tag)"
        TEST_FAILED=$((TEST_FAILED + 1))
    elif [ "$actual" = "$PLAINTEXT" ]; then
        echo "OK"
        TEST_PASSED=$((TEST_PASSED + 1))
    else
        echo "FAIL (unexpected tag value)"
        TEST_FAILED=$((TEST_FAILED + 1))
    fi
}

echo "Test: secret(aws.kms.decrypt(...)) with real KMS"
echo ""

acceptance_registry_account > /dev/null
REGION="ap-northeast-1"
SUFFIX="$(uuidgen | tr -d - | tr 'A-Z' 'a-z' | head -c 8)"
PLAINTEXT="carina-kms-decrypt-${SUFFIX}"
TEMP_DIR=$(mktemp -d)
trap cleanup_test EXIT

# AWS CLI v2 treats a bare --plaintext as base64; fileb:// supplies raw bytes.
printf '%s' "$PLAINTEXT" > "$TEMP_DIR/plaintext"
if ! CIPHERTEXT=$(with_account_profile "$AWS_PROFILE" aws kms encrypt --region "$REGION" \
    --key-id alias/carina-test --plaintext "fileb://$TEMP_DIR/plaintext" \
    --query CiphertextBlob --output text 2>/dev/null) || \
    [ -z "$CIPHERTEXT" ] || [ "$CIPHERTEXT" = "None" ]; then
    echo "ERROR: KMS encryption failed. kms_decrypt needs a pool account with the alias/carina-test key in $REGION (carina-test-000 has it). Select it with AWS_PROFILE." >&2
    exit 1
fi
rm -f "$TEMP_DIR/plaintext"
export SUFFIX CIPHERTEXT

INVALID_WORK_DIR="$TEMP_DIR/invalid-ciphertext"
mkdir -p "$INVALID_WORK_DIR"
cp "$SCRIPT_DIR/invalid_ciphertext.crn" "$INVALID_WORK_DIR/main.crn"
cd "$INVALID_WORK_DIR"
inject_provider_source_dir "$INVALID_WORK_DIR"
capture_output "$TEMP_DIR/invalid-init.log" "$CARINA_BIN" init .
run_step "step0: plan rejects invalid KMS ciphertext" assert_invalid_ciphertext_plan
assert_no_plaintext "assert: invalid init output excludes plaintext" "$TEMP_DIR/invalid-init.log"
assert_no_plaintext "assert: invalid plan output excludes plaintext" "$TEMP_DIR/invalid-plan.log"

envsubst '${SUFFIX} ${CIPHERTEXT}' < "$SCRIPT_DIR/basic.crn" > "$TEMP_DIR/main.crn"
register_acceptance_work_dir \
    "kms_decrypt/basic.crn" "$TEMP_DIR/main.crn" WORK_DIR
ACTIVE_WORK_DIR="$WORK_DIR"
cd "$WORK_DIR"
PLAN_FILE="$WORK_DIR/kms-decrypt.plan.json"

inject_provider_source_dir "$WORK_DIR"
capture_output "$TEMP_DIR/init.log" "$CARINA_BIN" init .
# Capture the commands themselves: run_step suppresses their stdout and stderr.
run_step "step1: plan (save create plan)" capture_output "$TEMP_DIR/plan.log" \
    "$CARINA_BIN" plan --out "$PLAN_FILE" . # plan-verify-check: allow saves the initial create plan for apply
run_step "step2: apply saved plan" capture_output "$TEMP_DIR/apply.log" \
    "$CARINA_BIN" apply --auto-approve "$PLAN_FILE"
# The shared verifier forwards this capture prefix to its actual plan command.
run_step "step3: plan-verify (no changes)" \
    carina_plan_verify "$WORK_DIR" PLAN_VERIFY_OUTPUT \
    capture_output "$TEMP_DIR/plan-verify.log"
run_step "step4: apply (live plan)" capture_output "$TEMP_DIR/live-apply.log" \
    "$CARINA_BIN" apply --auto-approve .

assert_no_plaintext "assert: init output excludes plaintext" "$TEMP_DIR/init.log"
assert_no_plaintext "assert: plan output excludes plaintext" "$TEMP_DIR/plan.log"
assert_no_plaintext "assert: apply output excludes plaintext" "$TEMP_DIR/apply.log"
assert_no_plaintext "assert: plan-verify output excludes plaintext" "$TEMP_DIR/plan-verify.log"
assert_no_plaintext "assert: live apply output excludes plaintext" "$TEMP_DIR/live-apply.log"
assert_no_plaintext "assert: raw state excludes plaintext" "$WORK_DIR/carina.state.json"
assert_no_plaintext "assert: saved plan excludes plaintext" "$PLAN_FILE"

assert_state_resource_count "assert: 1 resource in state" "1" "$WORK_DIR"
# Compare markers as booleans so even a failure cannot print an unredacted tag.
assert_state_value "assert: Decrypted is redacted" \
    '.resources[0].current.attributes.tags.Decrypted == {"redacted": true}' \
    "true" "$WORK_DIR"
assert_state_value "assert: DecryptedWithKey is redacted" \
    '.resources[0].current.attributes.tags.DecryptedWithKey == {"redacted": true}' \
    "true" "$WORK_DIR"

if VPC_ID=$(carina_state_query "$WORK_DIR" '.resources[0].current.identifier' 2>/dev/null); then
    assert_vpc_tag Decrypted
    assert_vpc_tag DecryptedWithKey
else
    echo "  FAIL (could not read VPC identifier from state)"
    TEST_FAILED=$((TEST_FAILED + 1))
fi

run_step "step5: destroy" capture_output "$TEMP_DIR/destroy.log" \
    "$CARINA_BIN" destroy --auto-approve .
assert_no_plaintext "assert: destroy output excludes plaintext" "$TEMP_DIR/destroy.log"
if release_acceptance_work_dir "$WORK_DIR"; then
    ACTIVE_WORK_DIR=""
else
    TEST_FAILED=$((TEST_FAILED + 1))
fi

finish_test
