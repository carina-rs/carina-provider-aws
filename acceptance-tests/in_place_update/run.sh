#!/bin/bash
# Multi-step acceptance tests for in-place updates
#
# Usage:
#   env AWS_PROFILE="<profile>" ./run.sh [filter]
#   CARINA_PREVIOUS_RELEASE=1 uses the previous release for the initial apply.
#
# Tests:
#   ec2_vpc            - Toggle enable_dns_hostnames (false -> true)
#   ec2_route_table    - Update tags
#   ec2_security_group - Update tags
#   ec2_subnet         - Toggle map_public_ip_on_launch (false -> true)
#   ec2_route          - Change route target (IGW -> NAT Gateway)
#   s3_bucket          - Toggle versioning (Enabled -> Suspended)
#
# Filter (optional): substring to match test names (e.g. "ec2_vpc", "s3_bucket")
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
ACTIVE_STEP1=""
ACTIVE_STEP2=""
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
        swap_crn "$ACTIVE_STEP2" "$ACTIVE_WORK_DIR"
        if carina_previous_release_enabled; then
            (cd "$ACTIVE_WORK_DIR" && with_account_creds "$CARINA_BIN" init . >/dev/null 2>&1)
        fi
        (cd "$ACTIVE_WORK_DIR" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1)
        swap_crn "$ACTIVE_STEP1" "$ACTIVE_WORK_DIR"
        (cd "$ACTIVE_WORK_DIR" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1)
        swap_crn "$ACTIVE_STEP2" "$ACTIVE_WORK_DIR"
        (cd "$ACTIVE_WORK_DIR" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1)
        swap_crn "$ACTIVE_STEP1" "$ACTIVE_WORK_DIR"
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

# Extract all resource identifiers through `carina state show --json`.
# Args: work_dir
# Outputs: sorted identifiers (one per line); fails if any identifier is missing
get_identifiers() {
    local work_dir="$1"
    carina_state_identifiers "$work_dir"
}

# Assert that two identifier sets match the expected relationship
# Args: description ids_after_step1 ids_after_step2 expected("equal"|"different")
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
        if [ "$ids1" != "$ids2" ]; then
            echo "OK"
            TOTAL_PASSED=$((TOTAL_PASSED + 1))
            return 0
        else
            echo "FAIL"
            echo "  ERROR: Identifiers unchanged (expected different): $ids1"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            return 1
        fi
    fi
}

run_plan_verify() {
    if carina_plan_verify_report "$1" "$2" with_account_creds; then
        TOTAL_PASSED=$((TOTAL_PASSED + 1))
        return 0
    fi

    TOTAL_FAILED=$((TOTAL_FAILED + 1))
    return 1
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

# destroy_work_dir: try to destroy with both step configs, then retry
# Returns 0 if at least one destroy succeeded, 1 if ALL failed
# (Named distinctly from `cleanup` so the EXIT trap in _helpers.sh keeps using
# its own cleanup() — overriding it would call this with no args at exit and
# emit "No .crn files found in .".)
destroy_work_dir() {
    local work_dir="$1"
    local step2="$2"
    local step1="$3"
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
    swap_crn "$step2" "$work_dir"
    if (cd "$work_dir" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1); then
        any_success=true
    fi
    swap_crn "$step1" "$work_dir"
    if (cd "$work_dir" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1); then
        any_success=true
    fi
    # Retry: resources may have dependencies that prevent deletion on first pass
    swap_crn "$step2" "$work_dir"
    if (cd "$work_dir" && with_account_creds "$CARINA_BIN" destroy --auto-approve . 2>&1); then
        any_success=true
    fi
    swap_crn "$step1" "$work_dir"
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

# Run a single multi-step test
# Args: test_name step1_crn step2_crn description
run_test() {
    local test_name="$1"
    local step1="$2"
    local step2="$3"
    local desc="$4"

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
        "in_place_update/$test_name" "$injected_dir/main.crn" work_dir; then
        rm -rf "$injected_dir"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        return 1
    fi
    rm -rf "$injected_dir"

    # Initialize step 1 with the same release that will apply it.
    local step1_bin="$CARINA_BIN"
    local step1_description="step1: apply initial"
    local init_status=0
    ACTIVE_PREVIOUS_RELEASE=0
    if carina_previous_release_enabled; then
        ACTIVE_PREVIOUS_RELEASE=1
        step1_bin="$CARINA_PREVIOUS_BIN"
        step1_description="step1: apply initial (previous release $CARINA_PREVIOUS_CARINA_TAG)"
        carina_use_previous_release_providers "$work_dir" &&
            (cd "$work_dir" && with_account_creds "$step1_bin" init . >/dev/null) || init_status=$?
    else
        prepare_work_dir "$work_dir" || init_status=$?
    fi
    if [ "$init_status" -ne 0 ]; then
        echo "  step0: init                                             FAIL"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        release_acceptance_work_dir "$work_dir" || true
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Register for signal cleanup
    ACTIVE_WORK_DIR="$work_dir"
    ACTIVE_STEP1="$step1"
    ACTIVE_STEP2="$step2"

    echo "$desc"
    echo ""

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
           ! (cd "$work_dir" && with_account_creds "$CARINA_BIN" init . >/dev/null); then
            echo "  step1: candidate re-init                                FAIL"
            TOTAL_FAILED=$((TOTAL_FAILED + 1))
            step1_status=1
        else
            ACTIVE_PREVIOUS_RELEASE=0
        fi
    fi
    if [ "$step1_status" -ne 0 ]; then
        with_cleanup_release destroy_work_dir "$work_dir" "$step2" "$step1"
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
        destroy_work_dir "$work_dir" "$step2" "$step1"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Capture identifiers after step 1
    local ids_after_step1
    if ! ids_after_step1=$(get_identifiers "$work_dir"); then
        echo "  assert: read identifiers after step 1                 FAIL"
        echo "  ERROR: could not read identifiers after step 1"
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        destroy_work_dir "$work_dir" "$step2" "$step1"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Swap in step2 config (providers are the same, lock already present).
    if ! swap_crn "$step2" "$work_dir"; then
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        destroy_work_dir "$work_dir" "$step2" "$step1"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Step 2: Apply modified config (in-place update)
    if ! run_step "$work_dir" "step2: apply in-place update" "apply" "--auto-approve"; then
        destroy_work_dir "$work_dir" "$step2" "$step1"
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
        destroy_work_dir "$work_dir" "$step2" "$step1"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Assert identifiers preserved (in-place update should NOT replace any resource)
    if ! assert_identifiers "assert: identifiers preserved after update" "$ids_after_step1" "$ids_after_step2" "equal"; then
        destroy_work_dir "$work_dir" "$step2" "$step1"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Step 3: Plan-verify after update
    if ! run_plan_verify "$work_dir" "step3: plan-verify after update"; then
        destroy_work_dir "$work_dir" "$step2" "$step1"
        ACTIVE_WORK_DIR=""
        return 1
    fi

    # Step 4: Destroy (use destroy_work_dir to try both configs and retry)
    if ! destroy_work_dir "$work_dir" "$step2" "$step1"; then
        TOTAL_FAILED=$((TOTAL_FAILED + 1))
        ACTIVE_WORK_DIR=""
        echo ""
        return 1
    fi

    ACTIVE_WORK_DIR=""
    echo ""
}

echo "in_place_update multi-step acceptance tests (AWS)"
echo "════════════════════════════════════════"
echo ""

# Test 1: EC2 VPC - toggle enable_dns_hostnames (false -> true)
run_test "ec2_vpc" \
    "$SCRIPT_DIR/ec2_vpc_step1.crn" \
    "$SCRIPT_DIR/ec2_vpc_step2.crn" \
    "Test 1: EC2 VPC (enable_dns_hostnames false -> true)" || true

# Test 2: EC2 Route Table - update tags
run_test "ec2_route_table" \
    "$SCRIPT_DIR/ec2_route_table_step1.crn" \
    "$SCRIPT_DIR/ec2_route_table_step2.crn" \
    "Test 2: EC2 Route Table (tags update)" || true

# Test 3: EC2 Security Group - update tags
run_test "ec2_security_group" \
    "$SCRIPT_DIR/ec2_security_group_step1.crn" \
    "$SCRIPT_DIR/ec2_security_group_step2.crn" \
    "Test 3: EC2 Security Group (tags update)" || true

# Test 4: EC2 Subnet - toggle map_public_ip_on_launch (false -> true)
run_test "ec2_subnet" \
    "$SCRIPT_DIR/ec2_subnet_step1.crn" \
    "$SCRIPT_DIR/ec2_subnet_step2.crn" \
    "Test 4: EC2 Subnet (map_public_ip_on_launch false -> true)" || true

# Test 5: EC2 Route - change route target (IGW -> NAT Gateway)
run_test "ec2_route" \
    "$SCRIPT_DIR/ec2_route_step1.crn" \
    "$SCRIPT_DIR/ec2_route_step2.crn" \
    "Test 5: EC2 Route (gateway_id -> nat_gateway_id)" || true

# Test 6: S3 Bucket - toggle versioning (Enabled -> Suspended)
run_test "s3_bucket" \
    "$SCRIPT_DIR/s3_bucket_step1.crn" \
    "$SCRIPT_DIR/s3_bucket_step2.crn" \
    "Test 6: S3 Bucket (versioning Enabled -> Suspended)" || true

echo "════════════════════════════════════════"
echo "Total: $TOTAL_PASSED passed, $TOTAL_FAILED failed"
echo "════════════════════════════════════════"

if [ $TOTAL_FAILED -gt 0 ]; then
    exit 1
fi
