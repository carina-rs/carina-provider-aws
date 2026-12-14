#!/bin/bash
# Suite helpers; source shared/_helpers.sh before this file.
# Globals are also consumed by the test scripts and shared cleanup.
# shellcheck disable=SC2034

TEMP_DIR=""
DELETE_PID=""

# Match tag_deletion's profile selection for uploads, assertions and cleanup.
with_account_creds() {
    local account="${AWS_PROFILE:-}"
    if [ -z "$account" ]; then
        echo "ERROR: AWS_PROFILE is not set; cannot resolve credentials" >&2
        return 1
    fi
    (
        unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN AWS_SECURITY_TOKEN
        AWS_PROFILE="$account" AWS_PAGER="" "$@"
    )
}

cleanup_state_bucket_test() {
    local status=$?
    set +e
    # Stop a pending delete before the fixture's force-delete cleanup runs.
    if [ -n "$DELETE_PID" ]; then
        kill -TERM "$DELETE_PID" 2>/dev/null
        wait "$DELETE_PID" 2>/dev/null
    fi
    cleanup
    cd "$SCRIPT_DIR" || exit "$status"
    if [ -n "$TEMP_DIR" ]; then
        rm -rf "$TEMP_DIR"
    fi
    exit "$status"
}
trap cleanup_state_bucket_test EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

capture_step_output() {
    "$@" > "$TEMP_DIR/step.log" 2>&1
}

# The shared run_step counts failures but does not return an error. Stop after
# a failed prerequisite or delete, printing its full output before EXIT cleanup.
required_step() {
    local description="$1"
    shift
    local failures_before="$TEST_FAILED"

    run_step "$description" capture_step_output "$@"
    if [ "$TEST_FAILED" -ne "$failures_before" ]; then
        cat "$TEMP_DIR/step.log" >&2
        finish_test
    fi
}

create_fixture() {
    local test_name="$1"
    local template="$2"

    REGION="ap-northeast-1"
    SUFFIX="$(uuidgen | tr -d - | tr '[:upper:]' '[:lower:]' | head -c 8)"
    BUCKET="carina-acc-test-aws-state-delete-${test_name//_/-}-${SUFFIX}"
    export BUCKET
    echo "  Bucket: $BUCKET"

    TEMP_DIR=$(mktemp -d)
    mkdir -p "$TEMP_DIR/config"
    # shellcheck disable=SC2016
    envsubst '${BUCKET}' < "$SCRIPT_DIR/$template" > "$TEMP_DIR/config/main.crn"
    register_acceptance_work_dir \
        "state_bucket_delete/$test_name" "$TEMP_DIR/config/main.crn" WORK_DIR
    ACTIVE_WORK_DIR="$WORK_DIR"
    cd "$WORK_DIR" || return $?

    prepare_work_dir "$WORK_DIR"
    required_step "step0: init fixture" with_account_creds "$CARINA_BIN" init .
    required_step "step1: apply fixture" with_account_creds "$CARINA_BIN" apply --auto-approve .
    run_plan_verify_step "step1: plan-verify (no changes)" "$WORK_DIR"
    if [ "$TEST_FAILED" -gt 0 ]; then
        finish_test
    fi
}

# Exactly 100 keys have the delete/ prefix, so recursive rm is limited to them.
# Use different content lengths on successive calls so sync uploads every key.
upload_objects() {
    local count="$1"
    local contents="$2"
    local index
    local prefix
    local key

    mkdir -p "$TEMP_DIR/objects/delete" "$TEMP_DIR/objects/keep"
    for ((index = 0; index < count; index++)); do
        prefix="keep"
        if [ "$index" -lt 100 ]; then
            prefix="delete"
        fi
        printf -v key 'key-%04d.txt' "$index"
        printf '%s: %s\n' "$contents" "$key" > "$TEMP_DIR/objects/$prefix/$key"
    done
    with_account_creds aws s3 sync "$TEMP_DIR/objects/" "s3://$BUCKET/" \
        --region "$REGION" --only-show-errors
}

read_version_counts() {
    # JSON output aggregates every CLI page; no --max-items/--no-paginate limit.
    with_account_creds aws s3api list-object-versions --bucket "$BUCKET" \
        --region "$REGION" --page-size 1000 --output json > "$TEMP_DIR/versions.json" || return $?
    VERSION_COUNT=$(jq '(.Versions // []) | length' "$TEMP_DIR/versions.json") || return $?
    MARKER_COUNT=$(jq '(.DeleteMarkers // []) | length' "$TEMP_DIR/versions.json") || return $?
    TOTAL_COUNT=$((VERSION_COUNT + MARKER_COUNT))
    printf '  Versions: %s, delete markers: %s, total: %s\n' \
        "$VERSION_COUNT" "$MARKER_COUNT" "$TOTAL_COUNT"
}

prepare_probe() {
    # Only the fixture is registered. The probe never applies any resources.
    PROBE_DIR="$TEMP_DIR/probe"
    mkdir -p "$PROBE_DIR"
    # shellcheck disable=SC2016
    envsubst '${BUCKET}' < "$SCRIPT_DIR/probe.crn" > "$PROBE_DIR/main.crn"
    cd "$PROBE_DIR" || return $?
    prepare_work_dir "$PROBE_DIR"
    required_step "step3: init backend probe" with_account_creds "$CARINA_BIN" init .
}

read_bucket_status() {
    local output
    if output=$(with_account_creds aws s3api head-bucket --bucket "$BUCKET" \
        --region "$REGION" 2>&1); then
        BUCKET_EXISTS=true
    elif grep -Eq 'An error occurred \((404|NotFound|NoSuchBucket)\) when calling the HeadBucket operation:' <<< "$output"; then
        BUCKET_EXISTS=false
    else
        # 403, expired credentials and transport errors do not prove deletion.
        printf '  Unexpected head-bucket error:\n%s\n' "$output" >&2
        return 1
    fi
}

assert_bucket_deleted() {
    local deadline=$((SECONDS + 60))
    while true; do
        read_bucket_status || return $?
        [ "$BUCKET_EXISTS" = false ] && return 0
        [ "$SECONDS" -ge "$deadline" ] && break
        sleep 2
    done
    echo "  Bucket still exists after 60 seconds: $BUCKET" >&2
    return 1
}

settle_fixture() {
    cd "$WORK_DIR" || return $?
    # Bucket deletion is confirmed. Retry refresh for S3 consistency until
    # the registry verifies empty state and releases the fixture.
    local deadline=$((SECONDS + 60))
    while true; do
        if with_account_creds "$CARINA_BIN" state refresh . && \
           release_acceptance_work_dir "$WORK_DIR"; then
            ACTIVE_WORK_DIR=""
            return 0
        fi
        [ "$SECONDS" -ge "$deadline" ] && break
        sleep 5
    done
    echo "  Fixture state did not become empty after 60 seconds: $WORK_DIR" >&2
    return 1
}

finish_bucket_test() {
    required_step "assert: head-bucket returns 404/Not Found" assert_bucket_deleted
    required_step "step5: settle and release fixture state" settle_fixture
    finish_test
}
