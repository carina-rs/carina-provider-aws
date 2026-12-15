#!/bin/bash
# Multi-step acceptance tests for create_before_destroy
#
# Usage:
#   env AWS_PROFILE="<profile>" ./run.sh [filter]
#   CARINA_PREVIOUS_RELEASE=1 uses the previous release for the initial apply.
#
# Tests:
#   ec2_vpc - Replacement is rejected for a conflicting resource
#   ec2_security_group - Replacement succeeds with a fresh name from group_name_prefix
#   acm_certificate - Dependents promote a coexisting certificate replacement to CBD
#   acm_wait_cascade - Certificate replacement cascades to a reader through a wait
#   iam_role_wait_fixed_name - Replacement is rejected for a fixed-name role read through a wait
#   prefix_cascade_delete_first - Delete-first cascade keeps the generated IAM Role name
#   prefix_cascade_cbd - Create-before-destroy cascade generates a new IAM Role name
#   prefix_cascade_prefix_change - Cascade and prefix change generate a name from the new prefix
#   prefix_cascade_unchanged_read - Unchanged prefix read keeps the IAM Role name during an in-place Update
#
# Filter (optional): substring to match test names (e.g. "ec2_vpc")
#
# This ec2_vpc case verifies that a Conflicting replacement is rejected at plan
# time because the replacement cannot safely coexist with the original.
# The ec2_security_group case verifies that a UniqueName resource can coexist
# with its original by generating a fresh group_name from the configured prefix.
# The acm_certificate case verifies that DNS validation records promote their
# certificate's replacement to CBD and that the old certificate is deleted.
#
# AWS authentication:
#   Set AWS_PROFILE to one of the carina-test-00X profiles. The Carina host
#   resolves and refreshes profile/SSO credentials during each run. It never
#   starts an interactive login; if the session has expired, run
#   `aws sso login --profile <profile>`.

set -e

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
FILTER="${1:-}"

source "$SCRIPT_DIR/../shared/_helpers.sh"

if carina_previous_release_enabled; then
    carina_previous_release_prepare "$PROJECT_ROOT" carina-provider-aws || exit 1
fi

TOTAL_PASSED=0
TOTAL_FAILED=0
LAST_PLAN_OUTPUT=""
FIRST_DESTROY_OUTPUT=""
FIRST_DESTROY_STATUS=0

# Run with the selected profile, letting the host resolve and refresh credentials.
with_account_creds() {
    local account="${AWS_PROFILE:-}"
    if [ -z "$account" ]; then
        echo "ERROR: AWS_PROFILE is not set; cannot resolve credentials" >&2
        return 1
    fi
    (
        # Inherited static keys must not override the selected account profile.
        unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN AWS_SECURITY_TOKEN
        AWS_PROFILE="$account" "$@"
    )
}

# Track active work dir for signal cleanup
ACTIVE_WORK_DIR=""
ACTIVE_PREVIOUS_RELEASE=0

with_cleanup_release() {
    if [ "$ACTIVE_PREVIOUS_RELEASE" = 1 ]; then
        local CARINA_BIN="$CARINA_PREVIOUS_BIN"
        local _TEST_AWS_WASM="$CARINA_PREVIOUS_PROVIDER_WASM"
        if [ -n "${CARINA_PREVIOUS_AWSCC_WASM:-}" ]; then
            local _TEST_AWSCC_WASM="$CARINA_PREVIOUS_AWSCC_WASM"
        fi
        local PROVIDER_VERSION="$CARINA_PREVIOUS_PROVIDER_VERSION"
    fi
    "$@"
}

if carina_previous_release_enabled; then
    trap 'with_cleanup_release cleanup' EXIT
fi

signal_cleanup() {
    if [ -n "$ACTIVE_WORK_DIR" ] && [ -d "$ACTIVE_WORK_DIR" ]; then
        set +e
        echo ""
        echo "Interrupted. Cleaning up resources..."
        if carina_previous_release_enabled; then
            if [ "$ACTIVE_PREVIOUS_RELEASE" = 1 ]; then
                carina_use_previous_release_providers "$ACTIVE_WORK_DIR"
            else
                carina_use_candidate_providers "$ACTIVE_WORK_DIR"
            fi
            (cd "$ACTIVE_WORK_DIR" && with_account_creds "$CARINA_BIN" init . >/dev/null 2>&1)
        fi
        (cd "$ACTIVE_WORK_DIR" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1)
        (cd "$ACTIVE_WORK_DIR" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1)
        echo "Registry entry retained after interruption: $ACTIVE_WORK_DIR"
        ACTIVE_WORK_DIR=""
    fi
    exit 1
}

trap 'with_cleanup_release signal_cleanup' INT TERM

run_step() {
    local work_dir="$1"
    local description="$2"
    local command="$3"
    local extra_args="${4:-}"
    local command_bin="${5:-$CARINA_BIN}"

    printf "  %-55s " "$description"

    local output
    if output=$(cd "$work_dir" && with_account_creds "$command_bin" $command $extra_args . 2>&1); then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    else
        echo "FAIL"
        echo "  ERROR: $output"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi
}

run_expected_error() {
    local work_dir="$1"
    local description="$2"
    local command="$3"
    local expected_fragment="$4"
    local extra_args="${5:-}"

    printf "  %-55s " "$description"

    local output
    if output=$(cd "$work_dir" && with_account_creds "$CARINA_BIN" $command $extra_args . 2>&1); then
        echo "FAIL"
        echo "  ERROR: command unexpectedly succeeded; expected error containing:"
        echo "    $expected_fragment"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if grep -Fq "$expected_fragment" <<< "$output"; then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    fi

    echo "FAIL"
    echo "  ERROR: expected error containing:"
    echo "    $expected_fragment"
    echo "  Actual output:"
    echo "  $output"
    TOTAL_FAILED=$((TOTAL_FAILED + 1))
    return 1
}

# Extract all resource identifiers through `carina state show --json`.
# Args: work_dir
# Outputs: sorted identifiers (one per line); fails if any identifier is missing
get_identifiers() {
    local work_dir="$1"
    carina_state_identifiers "$work_dir"
}

# Assert that two identifier sets match the expected relationship
# Args: description ids_after_step1 ids_after_step2 expected("equal"|"different")
#
# For "different" mode, uses set-based comparison (comm -3) to check if at least
# one identifier differs between the two sets. This handles the case where most
# resources keep the same identifiers but only the replaced resource changes.
assert_identifiers() {
    local description="$1"
    local ids1="$2"
    local ids2="$3"
    local expected="$4"

    printf "  %-55s " "$description"

    if [ -z "$ids1" ] || [ -z "$ids2" ]; then
        echo "FAIL"
        echo "  ERROR: Could not extract identifiers (step1='$ids1', step2='$ids2')"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if [ "$expected" = "equal" ]; then
        if [ "$ids1" = "$ids2" ]; then
            echo "OK"
            TOTAL_PASSED=$((TOTAL_PASSED + 1))
            return 0
        else
            echo "FAIL"
            echo "  ERROR: Identifiers changed (expected same):"
            echo "    before: $ids1"
            echo "    after:  $ids2"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            return 1
        fi
    else
        # Use comm -3 to find lines unique to either set (symmetric difference).
        # If there are any unique lines, at least one identifier changed.
        local diff_lines
        diff_lines=$(comm -3 <(echo "$ids1") <(echo "$ids2"))
        if [ -n "$diff_lines" ]; then
            echo "OK"
            TOTAL_PASSED=$((TOTAL_PASSED + 1))
            return 0
        else
            echo "FAIL"
            echo "  ERROR: Identifiers unchanged (expected at least one to differ): $ids1"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            return 1
        fi
    fi
}

prefix_cascade_name_attr() {
    case "$1" in
        prefix_cascade_delete_first|prefix_cascade_cbd|prefix_cascade_prefix_change|prefix_cascade_unchanged_read)
            echo "iam.Role role_name"
            ;;
        *) return 1 ;;
    esac
}

run_plan_expect_replace() {
    local work_dir="$1"
    local description="$2"
    local expected_lines="${3:-}"

    printf "  %-55s " "$description"

    local output
    local rc=0
    output=$(cd "$work_dir" && with_account_creds "$CARINA_BIN" plan --detailed-exitcode . 2>&1) || rc=$? # plan-verify-check: allow expects a replacement diff
    LAST_PLAN_OUTPUT="$output"

    if [ $rc -ne 2 ]; then
        echo "FAIL"
        echo "  ERROR: expected replacement plan with exit code 2, got $rc:"
        echo "  $output"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if ! grep -Eq "must be replaced|[1-9][0-9]* to replace" <<< "$output"; then
        echo "FAIL"
        echo "  ERROR: plan exited with changes but did not show a replacement:"
        echo "  $output"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if [ -n "$expected_lines" ]; then
        local expected_line
        while IFS= read -r expected_line; do
            if ! grep -Fq -- "$expected_line" <<< "$output"; then
                echo "FAIL"
                echo "  ERROR: replacement plan is missing expected line:"
                echo "    $expected_line"
                echo "  $output"
                TOTAL_FAILED=$((TOTAL_FAILED + 1))
                return 1
            fi
        done <<< "$expected_lines"
    fi

    echo "OK"
    TOTAL_PASSED=$((TOTAL_PASSED + 1))
    return 0
}

assert_plan_nested_under() {
    local output="$1"
    local parent_fragment="$2"
    local child_fragment="$3"

    printf "  %-55s " "assert: reader update nested under the wait"

    # Compare byte columns, including tree characters in each prefix.
    if LC_ALL=C awk -v parent="$parent_fragment" -v child="$child_fragment" '
        index($0, parent) {
            parent_column = index($0, parent)
            next
        }
        parent_column && index($0, child) > parent_column {
            found = 1
            exit
        }
        END { exit !found }
    ' <<< "$output"; then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    fi

    echo "FAIL"
    echo "  ERROR: expected '$child_fragment' after and nested under '$parent_fragment' in step-2 plan output:"
    echo "  $output"
    TOTAL_FAILED=$((TOTAL_FAILED + 1))
    return 1
}

assert_ec2_security_group_state() {
    local work_dir="$1"
    local description="$2"
    local group_name_prefix="$3"
    local expected_description="$4"
    local previous_group_name="${5:-}"

    printf "  %-55s " "$description"

    local state_json
    if ! state_json=$(carina_state_json "$work_dir"); then
        echo "FAIL"
        echo "  ERROR: could not read state"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    local summary
    if ! summary=$(jq -r \
        --arg group_name_prefix "$group_name_prefix" \
        --arg previous_group_name "$previous_group_name" \
        --arg expected_description "$expected_description" '
        [.resources[] | select(.resource_type == "ec2.SecurityGroup")] as $security_groups
        | if (($security_groups | length) == 1
            and (($security_groups[0].current.attributes.group_name // "") | test("\\A" + $group_name_prefix + "[0-9a-f]{8}\\z"))
            and ($security_groups[0].current.attributes.group_name != $previous_group_name)
            and ($security_groups[0].current.attributes.description == $expected_description)) then
            "ok"
          else
            "count=\($security_groups | length) group_names=\($security_groups | map(.current.attributes.group_name // "<missing>") | join(",")) descriptions=\($security_groups | map(.current.attributes.description // "<missing>") | join(","))"
          end
    ' <<< "$state_json" 2>&1); then
        echo "FAIL"
        echo "  ERROR: could not inspect state:"
        echo "  $summary"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if [ "$summary" = "ok" ]; then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    fi

    echo "FAIL"
    echo "  ERROR: expected exactly 1 ec2.SecurityGroup with name matching ${group_name_prefix}[0-9a-f]{8}, different from '$previous_group_name', and description '$expected_description', got $summary"
    TOTAL_FAILED=$((TOTAL_FAILED + 1))
    return 1
}

run_acm_certificate_replace() {
    local work_dir="$1"
    local description="$2"

    printf "  %-55s " "$description"

    local output
    if output=$(cd "$work_dir" && with_account_creds "$CARINA_BIN" apply --auto-approve . 2>&1); then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
    else
        echo "FAIL"
        echo "  ERROR: $output"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    local cert_create_line cert_delete_line record_create_line
    cert_create_line=$(grep -nFm1 "✓ Create aws.acm.Certificate cert" <<< "$output" | cut -d: -f1)
    cert_delete_line=$(grep -nFm1 "✓ Delete aws.acm.Certificate cert" <<< "$output" | cut -d: -f1)
    record_create_line=$(grep -nFm1 "✓ Create aws.route53.RecordSet validation_records[0]" <<< "$output" | cut -d: -f1)

    printf "  %-55s " "assert: certificate created before deletion"
    if [ -z "$cert_create_line" ] || [ -z "$cert_delete_line" ] || \
        [ "$cert_create_line" -ge "$cert_delete_line" ]; then
        echo "FAIL"
        echo "  ERROR: expected certificate Create before Delete in step-2 apply output:"
        echo "  $output"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    echo "OK"
    TOTAL_PASSED=$((TOTAL_PASSED + 1))

    printf "  %-55s " "assert: record created before certificate deletion"
    if [ -z "$record_create_line" ] || [ "$record_create_line" -ge "$cert_delete_line" ]; then
        echo "FAIL"
        echo "  ERROR: expected validation record Create before certificate Delete in step-2 apply output:"
        echo "  $output"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    echo "OK"
    TOTAL_PASSED=$((TOTAL_PASSED + 1))
    return 0
}

run_acm_wait_cascade_replace() {
    local work_dir="$1"
    local description="$2"

    printf "  %-55s " "$description"

    local output
    if output=$(cd "$work_dir" && with_account_creds "$CARINA_BIN" apply --auto-approve . 2>&1); then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
    else
        echo "FAIL"
        echo "  ERROR: $output"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    local cert_create_line wait_line reader_update_line cert_delete_line
    cert_create_line=$(grep -nFm1 "✓ Create aws.acm.Certificate cert" <<< "$output" | cut -d: -f1)
    wait_line=$(grep -nFm1 "✓ Wait cert_ready" <<< "$output" | cut -d: -f1)
    reader_update_line=$(grep -nFm1 "✓ Update aws.logs.LogGroup" <<< "$output" | cut -d: -f1)
    cert_delete_line=$(grep -nFm1 "✓ Delete aws.acm.Certificate cert" <<< "$output" | cut -d: -f1)

    printf "  %-55s " "assert: apply order create, wait, update reader, delete"
    if [ -z "$cert_create_line" ] || [ -z "$wait_line" ] || \
        [ -z "$reader_update_line" ] || [ -z "$cert_delete_line" ] || \
        [ "$cert_create_line" -ge "$wait_line" ] || \
        [ "$wait_line" -ge "$reader_update_line" ] || \
        [ "$reader_update_line" -ge "$cert_delete_line" ]; then
        echo "FAIL"
        echo "  ERROR: expected certificate Create, cert_ready Wait, reader Update, certificate Delete in step-2 apply output:"
        echo "  $output"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    echo "OK"
    TOTAL_PASSED=$((TOTAL_PASSED + 1))
    return 0
}

# carina_state_query requires exactly one non-empty value, so this also checks
# that state contains exactly one ACM certificate.
get_acm_certificate_arn() {
    carina_state_query "$1" \
        '.resources[] | select(.resource_type == "acm.Certificate") | .current.identifier'
}

get_acm_validation_record_name() {
    carina_state_query "$1" \
        '.resources[] | select(.resource_type == "acm.Certificate") | .current.attributes.domain_validation_options[0].resource_record.name | ascii_downcase | rtrimstr(".")'
}

get_acm_validation_record_value() {
    carina_state_query "$1" \
        '.resources[] | select(.resource_type == "acm.Certificate") | .current.attributes.domain_validation_options[0].resource_record.value | ascii_downcase | rtrimstr(".")'
}

assert_acm_certificate_replaced() {
    local work_dir="$1"
    local description="$2"
    local old_arn="$3"

    printf "  %-55s " "$description"

    local new_arn
    if ! new_arn=$(get_acm_certificate_arn "$work_dir"); then
        echo "FAIL"
        echo "  ERROR: expected exactly 1 acm.Certificate with an ARN in state"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if [ "$new_arn" = "$old_arn" ]; then
        echo "FAIL"
        echo "  ERROR: certificate ARN unchanged after replacement: $old_arn"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    echo "OK"
    TOTAL_PASSED=$((TOTAL_PASSED + 1))
    return 0
}

assert_acm_certificate_deleted() {
    local description="$1"
    local old_arn="$2"

    printf "  %-55s " "$description"

    local output
    if output=$(with_account_creds aws acm describe-certificate \
        --certificate-arn "$old_arn" --region ap-northeast-1 2>&1); then
        echo "FAIL"
        echo "  ERROR: old certificate still exists: $old_arn"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if grep -Fq "ResourceNotFoundException" <<< "$output"; then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    fi

    echo "FAIL"
    echo "  ERROR: expected ResourceNotFoundException for $old_arn, got:"
    echo "  $output"
    TOTAL_FAILED=$((TOTAL_FAILED + 1))
    return 1
}

assert_iam_role_deleted() {
    local description="$1"
    local old_name="$2"

    printf "  %-55s " "$description"

    local output
    if output=$(with_account_creds aws iam get-role --role-name "$old_name" 2>&1); then
        echo "FAIL"
        echo "  ERROR: old role still exists: $old_name"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if grep -Fq "NoSuchEntity" <<< "$output"; then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    fi

    echo "FAIL"
    echo "  ERROR: expected NoSuchEntity for $old_name, got:"
    echo "  $output"
    TOTAL_FAILED=$((TOTAL_FAILED + 1))
    return 1
}

assert_acm_validation_record_present() {
    local work_dir="$1"
    local description="$2"
    local old_record_name="$3"
    local old_record_value="$4"

    printf "  %-55s " "assert: validation record name/value unchanged"

    local record_name record_value zone_id
    if ! record_name=$(get_acm_validation_record_name "$work_dir") || \
        ! record_value=$(get_acm_validation_record_value "$work_dir") || \
        ! zone_id=$(carina_state_query "$work_dir" \
            '.resources[] | select(.provider == "awscc" and .resource_type == "route53.HostedZone") | .current.attributes.id'); then
        echo "FAIL"
        echo "  ERROR: validation record missing after replacement (carina-rs/carina#4283)"
        echo "  Could not read the validation record and hosted zone ID from state"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    if [ "$record_name" != "$old_record_name" ] || [ "$record_value" != "$old_record_value" ]; then
        echo "FAIL"
        echo "  ERROR: validation record changed after replacement"
        echo "    before: $old_record_name -> $old_record_value"
        echo "    after:  $record_name -> $record_value"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi

    echo "OK"
    TOTAL_PASSED=$((TOTAL_PASSED + 1))

    printf "  %-55s " "$description"

    local output
    if output=$(with_account_creds aws route53 list-resource-record-sets \
        --hosted-zone-id "$zone_id" \
        --start-record-name "$record_name" \
        --start-record-type CNAME --max-items 1 --output json 2>&1) && \
        jq -e --arg name "$record_name" --arg value "$record_value" '
            def normalize: ascii_downcase | rtrimstr(".");
            any(.ResourceRecordSets[];
                .Type == "CNAME"
                and ((.Name | normalize) == ($name | normalize))
                and ((.ResourceRecords | length) == 1)
                and ((.ResourceRecords[0].Value | normalize) == ($value | normalize)))
        ' <<< "$output" >/dev/null; then
        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    fi

    echo "FAIL"
    echo "  ERROR: validation record missing after replacement (carina-rs/carina#4283)"
    echo "  Expected CNAME: $record_name -> $record_value"
    echo "  $output"
    TOTAL_FAILED=$((TOTAL_FAILED + 1))
    return 1
}

run_plan_verify() {
    if carina_plan_verify_report "$1" "$2" with_account_creds; then
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    fi

    TOTAL_FAILED=$((TOTAL_FAILED + 1))
    return 1
}

# destroy_work_dir: destroy resources in work_dir, retrying to handle dependencies
# Returns 0 if at least one destroy succeeded, 1 if ALL failed
# (Named distinctly from `cleanup` so the EXIT trap in _helpers.sh keeps using
# its own cleanup() — overriding it would call this with no args at exit and
# emit "No .crn files found in .".)
# Pass true as the second argument to capture the first attempt's output/status.
destroy_work_dir() {
    local work_dir="$1"
    local capture_first_output="${2:-false}"
    local any_success=false

    if [ "$ACTIVE_PREVIOUS_RELEASE" = 1 ]; then
        carina_use_previous_release_providers "$work_dir" &&
            (cd "$work_dir" && with_account_creds "$CARINA_BIN" init . >/dev/null 2>&1) || {
                report_failed_destroy "$work_dir"
                return 1
            }
    fi

    # Disable set -e to ensure all destroy attempts run
    set +e
    echo "  Cleanup: destroying resources..."
    if [ "$capture_first_output" = true ]; then
        FIRST_DESTROY_STATUS=0
        if FIRST_DESTROY_OUTPUT=$(cd "$work_dir" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1); then
            any_success=true
        else
            FIRST_DESTROY_STATUS=$?
        fi
        echo "$FIRST_DESTROY_OUTPUT"
    elif (cd "$work_dir" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1); then
        any_success=true
    fi
    # Retry: resources may have dependencies that prevent deletion on first pass
    if (cd "$work_dir" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1); then
        any_success=true
    fi
    set -e

    if [ "$any_success" = false ]; then
        report_failed_destroy "$work_dir"
        return 1
    fi
    release_acceptance_work_dir "$work_dir"
}

# Swap the active .crn into work_dir/main.crn (with provider source injected).
# Args: source_crn target_work_dir
swap_crn() {
    local src="$1"
    local target="$2"
    local injected_dir
    inject_provider_source "$src" injected_dir || return 1
    if ! cp "$injected_dir/main.crn" "$target/main.crn"; then
        rm -rf "$injected_dir"
        return 1
    fi
    rm -rf "$injected_dir"
}

# Run a single multi-step test
# Args: test_name step1_crn step2_crn description
run_test() {
    local test_name="$1"
    local step1="$2"
    local step2="$3"
    local desc="$4"
    local expected_step2_error="${5:-}"

    # Apply filter
    if [ -n "$FILTER" ] && [[ "$test_name" != *"$FILTER"* ]]; then
        return 0
    fi

    local work_dir
    local injected_dir
    if ! inject_provider_source "$step1" injected_dir; then
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi
    if ! register_acceptance_work_dir \
        "create_before_destroy/$test_name" "$injected_dir/main.crn" work_dir; then
        rm -rf "$injected_dir"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi
    rm -rf "$injected_dir"

    # Register for signal cleanup
    ACTIVE_WORK_DIR="$work_dir"

    echo "$desc"
    echo ""

    # Initialize step 1 with the same release that will apply it.
    local step1_bin="$CARINA_BIN"
    local step1_description="step1: apply initial"
    local init_status=0
    ACTIVE_PREVIOUS_RELEASE=0
    if carina_previous_release_enabled; then
        ACTIVE_PREVIOUS_RELEASE=1
        step1_bin="$CARINA_PREVIOUS_BIN"
        step1_description="step1: apply initial (previous release $CARINA_PREVIOUS_CARINA_TAG)"
        carina_use_previous_release_providers "$work_dir" || init_status=$?
    fi
    if [ "$init_status" -eq 0 ]; then
        (cd "$work_dir" && with_account_creds "$step1_bin" init . >/dev/null 2>&1) || init_status=$?
    fi
    if [ "$init_status" -ne 0 ]; then
        echo "  step0: init                                             FAIL"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        release_acceptance_work_dir "$work_dir" || true
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Step 1: Apply initial config
    local step1_status=0
    run_step "$work_dir" "$step1_description" "apply" "--auto-approve" "$step1_bin" || step1_status=$?
    if carina_previous_release_enabled; then
        if [ "$step1_status" -eq 0 ]; then
            echo "  state format version after previous apply: $(carina_state_format_version "$work_dir")"
        fi
        # Keep cleanup on the previous release until the candidate is initialized.
        # TODO: measure whether init needs a flag when the provider source changes.
        if ! carina_use_candidate_providers "$work_dir" ||
           ! (cd "$work_dir" && with_account_creds "$CARINA_BIN" init . >/dev/null 2>&1); then
            echo "  step1: candidate re-init                                FAIL"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            step1_status=1
        else
            ACTIVE_PREVIOUS_RELEASE=0
        fi
    fi
    if [ "$step1_status" -ne 0 ]; then
        with_cleanup_release destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Step 1b: Plan-verify initial state
    local plan_verify_status=0
    run_plan_verify "$work_dir" "step1: plan-verify initial" || plan_verify_status=$?
    if carina_previous_release_enabled; then
        echo "  state format version after candidate plan: $(carina_state_format_version "$work_dir")"
    fi
    if [ "$plan_verify_status" -ne 0 ]; then
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Capture identifiers after step 1
    local ids_after_step1
    if ! ids_after_step1=$(get_identifiers "$work_dir"); then
        echo "  assert: read identifiers after step 1                 FAIL"
        echo "  ERROR: could not read identifiers after step 1"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    local old_security_group_name=""
    if [ "$test_name" = "ec2_security_group" ]; then
        if ! assert_ec2_security_group_state \
            "$work_dir" \
            "assert: one SG with a name from prefix" \
            "carina-acc-test-cbd-sg-" \
            "Carina create_before_destroy security group"; then
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi

        if ! old_security_group_name=$(carina_state_query "$work_dir" \
            '.resources[] | select(.resource_type == "ec2.SecurityGroup") | .current.attributes.group_name'); then
            echo "  assert: read group name after step 1                  FAIL"
            echo "  ERROR: expected exactly 1 ec2.SecurityGroup with a group_name in state"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    fi

    local old_acm_certificate_arn=""
    local old_acm_validation_record_name="" old_acm_validation_record_value=""
    if [ "$test_name" = "acm_certificate" ] || [ "$test_name" = "acm_wait_cascade" ] || \
        [[ "$test_name" == prefix_cascade_* ]]; then
        if ! old_acm_certificate_arn=$(get_acm_certificate_arn "$work_dir"); then
            echo "  assert: read certificate ARN after step 1             FAIL"
            echo "  ERROR: expected exactly 1 acm.Certificate with an ARN in state"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    fi

    if [ "$test_name" = "acm_certificate" ]; then
        if ! old_acm_validation_record_name=$(get_acm_validation_record_name "$work_dir") || \
            ! old_acm_validation_record_value=$(get_acm_validation_record_value "$work_dir"); then
            echo "  assert: read validation record after step 1           FAIL"
            echo "  ERROR: could not read the validation record name and value from state"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    fi

    local consumer_name_spec="" consumer_type="" consumer_name_attr=""
    local old_consumer_name=""
    if consumer_name_spec=$(prefix_cascade_name_attr "$test_name"); then
        read -r consumer_type consumer_name_attr <<< "$consumer_name_spec"
        if ! old_consumer_name=$(carina_state_query "$work_dir" \
            ".resources[] | select(.resource_type == \"$consumer_type\") | .current.attributes.$consumer_name_attr"); then
            printf "  %-55s FAIL\n" "assert: read consumer name after step 1"
            echo "  ERROR: expected exactly 1 $consumer_type with a $consumer_name_attr in state"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi

        local step1_consumer_prefix=""
        case "$test_name" in
            prefix_cascade_delete_first) step1_consumer_prefix="carina-acc-test-pfx-del-" ;;
            prefix_cascade_cbd) step1_consumer_prefix="carina-acc-test-pfx-cbd-" ;;
            prefix_cascade_prefix_change) step1_consumer_prefix="carina-acc-test-pfx-chg-" ;;
            prefix_cascade_unchanged_read) step1_consumer_prefix="carina-acc-test-pfx-u.carina-rs-test.com" ;;
        esac

        printf "  %-55s " "assert: step-1 name has the prefix and a suffix"
        if [[ "$old_consumer_name" == "$step1_consumer_prefix"* &&
            "${#old_consumer_name}" -gt "${#step1_consumer_prefix}" ]]; then
            echo "OK"
            TOTAL_PASSED=$((TOTAL_PASSED + 1))
        else
            echo "FAIL"
            echo "  ERROR: consumer name does not have the step-1 prefix and a suffix:"
            echo "    expected: name starting with '$step1_consumer_prefix' and a suffix"
            echo "    actual:   $old_consumer_name"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    fi

    # Swap in step2 config (providers are the same, lock already present)
    if ! swap_crn "$step2" "$work_dir"; then
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    if [ -n "$expected_step2_error" ]; then
        if ! run_expected_error "$work_dir" "step2: plan replace fails as expected" "plan" "$expected_step2_error"; then
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi

        # Restore the applied config so destroy uses the same resource identities
        # as the initial apply.
        if ! swap_crn "$step1" "$work_dir"; then
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi

        if ! destroy_work_dir "$work_dir"; then
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            ACTIVE_WORK_DIR=""
            echo ""
            return 1
        fi

        ACTIVE_WORK_DIR=""
        echo ""
        return 0
    fi

    # Step 2a: Plan modified config and verify it is a replacement
    local expected_plan_lines=""
    if [ "$test_name" = "prefix_cascade_delete_first" ] || [ "$test_name" = "prefix_cascade_prefix_change" ]; then
        expected_plan_lines=$'+/- aws.acm.Certificate pfx_cert\n-/+ aws.iam.Role pfx_role'
    elif [ "$test_name" = "prefix_cascade_cbd" ]; then
        expected_plan_lines=$'+/- aws.acm.Certificate pfx_cert\n+/- aws.iam.Role pfx_role'
    elif [ "$test_name" = "prefix_cascade_unchanged_read" ]; then
        expected_plan_lines=$'+/- aws.acm.Certificate pfx_cert\n~ aws.iam.Role pfx_role'
    fi

    if ! run_plan_expect_replace "$work_dir" "step2: plan replace" "$expected_plan_lines"; then
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    if [ "$test_name" = "acm_wait_cascade" ] && ! assert_plan_nested_under \
        "$LAST_PLAN_OUTPUT" "> cert_ready (until" "~ aws.logs.LogGroup"; then
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Step 2: Apply modified config (triggers create_before_destroy replacement)
    if [ "$test_name" = "acm_certificate" ]; then
        if ! run_acm_certificate_replace "$work_dir" "step2: apply replace (create_before_destroy)"; then
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    elif [ "$test_name" = "acm_wait_cascade" ]; then
        if ! run_acm_wait_cascade_replace "$work_dir" "step2: apply replace (create_before_destroy)"; then
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    elif ! run_step "$work_dir" "step2: apply replace (create_before_destroy)" "apply" "--auto-approve"; then
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi
    if carina_previous_release_enabled; then
        echo "  state format version after candidate apply: $(carina_state_format_version "$work_dir")"
    fi

    # Capture identifiers after step 2
    local ids_after_step2
    if ! ids_after_step2=$(get_identifiers "$work_dir"); then
        echo "  assert: read identifiers after step 2                 FAIL"
        echo "  ERROR: could not read identifiers after step 2"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Assert identifiers changed (create_before_destroy should replace at least one resource)
    if ! assert_identifiers "assert: identifiers changed after replace" "$ids_after_step1" "$ids_after_step2" "different"; then
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    if [ -n "$consumer_type" ]; then
        local consumer_count=""
        printf "  %-55s " "assert: one consumer in state"
        if consumer_count=$(carina_state_query "$work_dir" \
            "[.resources[] | select(.resource_type == \"$consumer_type\")] | length") && \
            [ "$consumer_count" = "1" ]; then
            echo "OK"
            TOTAL_PASSED=$((TOTAL_PASSED + 1))
        else
            echo "FAIL"
            echo "  ERROR: expected exactly one $consumer_type in state:"
            echo "    expected: 1"
            echo "    actual:   $consumer_count"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi

        local new_consumer_name="" expected_consumer_prefix=""
        local name_assertion="assert: consumer keeps its generated name"
        local expected_consumer_name="$old_consumer_name"
        case "$test_name" in
            prefix_cascade_cbd)
                name_assertion="assert: consumer gets a new name from the prefix"
                expected_consumer_prefix="carina-acc-test-pfx-cbd-"
                ;;
            prefix_cascade_prefix_change)
                name_assertion="assert: consumer gets a new name from the new prefix"
                expected_consumer_prefix="carina-acc-test-pfx-chg2-"
                ;;
        esac
        if [ -n "$expected_consumer_prefix" ]; then
            expected_consumer_name="name starting with '$expected_consumer_prefix' and a suffix, different from '$old_consumer_name'"
        fi

        printf "  %-55s " "$name_assertion"
        if new_consumer_name=$(carina_state_query "$work_dir" \
            ".resources[] | select(.resource_type == \"$consumer_type\") | .current.attributes.$consumer_name_attr") && \
            [[ ( -z "$expected_consumer_prefix" && "$new_consumer_name" == "$old_consumer_name" ) ||
                ( -n "$expected_consumer_prefix" && "$new_consumer_name" != "$old_consumer_name" &&
                    "$new_consumer_name" == "$expected_consumer_prefix"* &&
                    "${#new_consumer_name}" -gt "${#expected_consumer_prefix}" ) ]]; then
            echo "OK"
            TOTAL_PASSED=$((TOTAL_PASSED + 1))
        else
            echo "FAIL"
            echo "  ERROR: consumer name does not match the expected name after step 2:"
            echo "    expected: $expected_consumer_name"
            echo "    actual:   $new_consumer_name"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    fi

    if [ "$test_name" = "prefix_cascade_cbd" ] && ! assert_iam_role_deleted \
        "assert: old role deleted" "$old_consumer_name"; then
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Assert exactly one Security Group remains with a fresh name from the prefix.
    if [ "$test_name" = "ec2_security_group" ] && ! assert_ec2_security_group_state \
        "$work_dir" \
        "assert: one SG with a new name from prefix" \
        "carina-acc-test-cbd-sg-" \
        "Carina create_before_destroy replacement security group" \
        "$old_security_group_name"; then
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    if [ "$test_name" = "acm_certificate" ] || [ "$test_name" = "acm_wait_cascade" ] || \
        [[ "$test_name" == prefix_cascade_* ]]; then
        if ! assert_acm_certificate_replaced \
            "$work_dir" "assert: one certificate with a new ARN" "$old_acm_certificate_arn" || \
            ! assert_acm_certificate_deleted \
                "assert: old certificate deleted" "$old_acm_certificate_arn"; then
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    fi

    if [ "$test_name" = "acm_certificate" ]; then
        # carina-rs/carina#4283: deleting the old record must preserve the shared CNAME.
        if ! assert_acm_validation_record_present \
            "$work_dir" "assert: validation record survives replacement" \
            "$old_acm_validation_record_name" "$old_acm_validation_record_value"; then
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    fi

    if [ "$test_name" = "acm_wait_cascade" ]; then
        local new_acm_certificate_arn="" reader_cert_arn=""
        printf "  %-55s " "assert: reader tag follows the new certificate"
        if new_acm_certificate_arn=$(get_acm_certificate_arn "$work_dir") && \
            reader_cert_arn=$(carina_state_query "$work_dir" \
                '.resources[] | select(.resource_type == "logs.LogGroup") | .current.attributes.tags.CertArn') && \
            [ "$reader_cert_arn" = "$new_acm_certificate_arn" ]; then
            echo "OK"
            TOTAL_PASSED=$((TOTAL_PASSED + 1))
        else
            echo "FAIL"
            echo "  ERROR: reader tag does not match the new certificate ARN:"
            echo "    expected: $new_acm_certificate_arn"
            echo "    actual:   $reader_cert_arn"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            destroy_work_dir "$work_dir"
            ACTIVE_WORK_DIR=""
            return 1
        fi
    fi

    # Step 3: Plan-verify after replacement
    if ! run_plan_verify "$work_dir" "step3: plan-verify after replace"; then
        destroy_work_dir "$work_dir"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Step 4: Destroy
    local capture_destroy_output=false
    if [ "$test_name" = "acm_wait_cascade" ]; then
        capture_destroy_output=true
    fi
    if ! destroy_work_dir "$work_dir" "$capture_destroy_output"; then
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        ACTIVE_WORK_DIR=""
        echo ""
        return 1
    fi

    ACTIVE_WORK_DIR=""

    if [ "$test_name" = "acm_wait_cascade" ]; then
        local reader_delete_line cert_delete_line
        reader_delete_line=$(grep -nFm1 "✓ Delete aws.logs.LogGroup" <<< "$FIRST_DESTROY_OUTPUT" | cut -d: -f1)
        cert_delete_line=$(grep -nFm1 "✓ Delete aws.acm.Certificate cert" <<< "$FIRST_DESTROY_OUTPUT" | cut -d: -f1)

        printf "  %-55s " "assert: destroy deletes the reader before the certificate"
        if [ "$FIRST_DESTROY_STATUS" -ne 0 ] || \
            [ -z "$reader_delete_line" ] || [ -z "$cert_delete_line" ] || \
            [ "$reader_delete_line" -ge "$cert_delete_line" ]; then
            echo "FAIL"
            echo "  ERROR: expected first destroy to succeed and delete the reader before the certificate (exit code $FIRST_DESTROY_STATUS):"
            echo "  $FIRST_DESTROY_OUTPUT"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            return 1
        fi

        echo "OK"
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
    fi

    echo ""
}

echo "create_before_destroy multi-step acceptance tests (AWS)"
echo "════════════════════════════════════════"
echo ""

# Test 1: EC2 VPC - CBD fails for a Conflicting replacement
run_test "ec2_vpc" \
    "$SCRIPT_DIR/ec2_vpc_step1.crn" \
    "$SCRIPT_DIR/ec2_vpc_step2.crn" \
    "Test 1: EC2 VPC (conflicting replacement rejected)" \
    "resource type 'aws.ec2.Vpc' does not support create_before_destroy: the replacement cannot coexist with the original" || true

# Test 2: EC2 Security Group - CBD succeeds with a fresh name from group_name_prefix
# Each instance gets the prefix plus 8 random lowercase hex characters.
run_test "ec2_security_group" \
    "$SCRIPT_DIR/ec2_security_group_step1.crn" \
    "$SCRIPT_DIR/ec2_security_group_step2.crn" \
    "Test 2: EC2 Security Group (group_name_prefix)" || true

# Test 3: ACM Certificate - DNS validation records promote the replacement to CBD.
# Certificates for the same domain can coexist with distinct ARNs (#649).
run_test "acm_certificate" \
    "$SCRIPT_DIR/acm_certificate_step1.crn" \
    "$SCRIPT_DIR/acm_certificate_step2.crn" \
    "Test 3: ACM Certificate (dependent-promoted coexisting replacement)" || true

# Test 4: ACM Certificate - Replacement cascades to the reader through a wait.
run_test "acm_wait_cascade" \
    "$SCRIPT_DIR/acm_wait_cascade_step1.crn" \
    "$SCRIPT_DIR/acm_wait_cascade_step2.crn" \
    "Test 4: ACM Certificate read through a wait (replacement cascades to the reader)" || true

# Test 5: IAM Role - A fixed-name replacement read only through a wait is rejected.
run_test "iam_role_wait_fixed_name" \
    "$SCRIPT_DIR/iam_role_wait_fixed_name_step1.crn" \
    "$SCRIPT_DIR/iam_role_wait_fixed_name_step2.crn" \
    "Test 5: IAM Role with a fixed name read only through a wait (replacement rejected)" \
    "must be replaced before it is deleted (create before destroy)" || true

# Test 6: IAM Role - A delete-first cascade keeps the generated name.
run_test "prefix_cascade_delete_first" \
    "$SCRIPT_DIR/prefix_cascade_delete_first_step1.crn" \
    "$SCRIPT_DIR/prefix_cascade_delete_first_step2.crn" \
    "Test 6: IAM Role with role_name_prefix in a delete-first cascade (keeps its name)" || true

# Test 7: IAM Role - A create_before_destroy cascade generates a new name.
run_test "prefix_cascade_cbd" \
    "$SCRIPT_DIR/prefix_cascade_cbd_step1.crn" \
    "$SCRIPT_DIR/prefix_cascade_cbd_step2.crn" \
    "Test 7: IAM Role with role_name_prefix in a create_before_destroy cascade (new name)" || true

# Test 8: IAM Role - A delete-first cascade and prefix change use the new prefix.
run_test "prefix_cascade_prefix_change" \
    "$SCRIPT_DIR/prefix_cascade_prefix_change_step1.crn" \
    "$SCRIPT_DIR/prefix_cascade_prefix_change_step2.crn" \
    "Test 8: cascade and prefix change in one plan, delete-first (new name from the new prefix)" || true

# Test 9: IAM Role - An unchanged prefix read keeps the name (carina-rs/carina#4734).
run_test "prefix_cascade_unchanged_read" \
    "$SCRIPT_DIR/prefix_cascade_unchanged_read_step1.crn" \
    "$SCRIPT_DIR/prefix_cascade_unchanged_read_step2.crn" \
    "Test 9: prefix reads an unchanged value of a replaced resource (in-place Update, pinned carina#4734)" || true

echo "════════════════════════════════════════"
echo "Total: $TOTAL_PASSED passed, $TOTAL_FAILED failed"
echo "════════════════════════════════════════"

if [ $TOTAL_FAILED -gt 0 ]; then
    exit 1
fi
