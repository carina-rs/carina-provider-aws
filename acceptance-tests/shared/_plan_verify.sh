#!/bin/bash
# Post-apply plan verification for Carina acceptance tests.
#
# This file is shared by provider repositories. Keep it repo-agnostic and
# side-effect-free: only function definitions belong here.

# carina_plan_verify: Capture a post-apply plan and normalize its exit status.
# Returns 0 for no changes, 2 for changes, and 1 for any other failure.
# Args: work_dir output_variable [command_prefix...]
carina_plan_verify() {
    local work_dir="$1"
    local output_variable="$2"
    shift 2
    local verify_output
    local rc=0

    verify_output=$(cd "$work_dir" && "$@" "$CARINA_BIN" plan --detailed-exitcode "$work_dir" 2>&1) || rc=$?
    printf -v "$output_variable" '%s' "$verify_output"

    case "$rc" in
        0|2) return "$rc" ;;
        *) return 1 ;;
    esac
}

# carina_plan_verify_report: Report whether a post-apply plan has no changes.
# Args: work_dir description [command_prefix...]
carina_plan_verify_report() {
    local work_dir="$1"
    local description="$2"
    shift 2
    local output
    local rc=0

    printf "  %-55s " "$description"
    carina_plan_verify "$work_dir" output "$@" || rc=$?

    if [ "$rc" -eq 2 ]; then
        echo "FAIL"
        echo "  ERROR: Post-apply plan detected changes (not idempotent):"
        echo "  $output"
        return 1
    elif [ "$rc" -ne 0 ]; then
        echo "FAIL"
        echo "  ERROR: $output"
        return 1
    fi

    echo "OK"
    return 0
}
