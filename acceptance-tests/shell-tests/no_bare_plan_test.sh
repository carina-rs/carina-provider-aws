#!/bin/bash
# Exercise the plan-verification static checks against real and temporary suites.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECK="$SCRIPT_DIR/no_bare_plan.sh"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

check_fixture() {
    local expected_rc="$1"
    local name="$2"
    local expected_diagnostic="$3"
    shift 3
    local root="$TEST_TMP/$name"
    local output
    local rc=0

    mkdir -p "$root/suite/tests"
    printf '%s\n' "$@" > "$root/suite/tests/x.sh"
    output=$(bash "$CHECK" "$root" 2>&1) || rc=$?
    if [ "$rc" -ne "$expected_rc" ]; then
        echo "FAIL: $name: expected exit $expected_rc, got $rc" >&2
        echo "$output" >&2
        exit 1
    fi
    if [ "$expected_rc" -eq 1 ] && \
       [[ "$output" != *"$root/suite/tests/x.sh$expected_diagnostic"* ]]; then
        echo "FAIL: $name: missing expected diagnostic: $expected_diagnostic" >&2
        echo "$output" >&2
        exit 1
    fi
    echo "PASS: $name"
}

bash "$CHECK"

check_fixture 1 run_step ':1: ' 'run_step "plan" "$CARINA_BIN" plan .'
check_fixture 1 detailed_exitcode ':1: ' '"$CARINA_BIN" plan --detailed-exitcode .'
check_fixture 1 unquoted ':1: ' '$CARINA_BIN plan .'
check_fixture 1 continued ':1: ' '"$CARINA_BIN" \' '    plan --detailed-exitcode .'
check_fixture 1 continued_line_number ':3: ' '# comment' '' \
    '"$CARINA_BIN" \' '    plan \' '    --detailed-exitcode .'
check_fixture 1 quoted_braces ':1: ' '"${CARINA_BIN}" plan .'
check_fixture 1 unquoted_braces ':1: ' '${CARINA_BIN} plan .'
check_fixture 1 literal ':1: ' 'carina plan .'
check_fixture 0 allowed '' '"$CARINA_BIN" plan . # plan-verify-check: allow expects a replacement diff'
check_fixture 0 allowed_literal '' 'carina plan . # plan-verify-check: allow expects a replacement diff'
check_fixture 0 allowed_continued '' '"$CARINA_BIN" \' \
    '    plan . # plan-verify-check: allow expects a replacement diff'
check_fixture 0 comment '' '# "$CARINA_BIN" plan .' '# carina plan .' '# "${CARINA_BIN}" plan .'
check_fixture 1 comment_backslash ':2: ' '# ignored \' 'carina plan .'
check_fixture 0 hyphenated '' 'carina-plan .'
check_fixture 0 path_segment '' './carina plan .' '/tmp/carina plan .' 'carina/plan .'
check_fixture 0 longer_word '' 'other-carina plan .' 'carina planner .'
check_fixture 1 empty_reason ':1: ' '"$CARINA_BIN" plan . # plan-verify-check: allow '
check_fixture 1 blank_reason ':1: ' '"$CARINA_BIN" plan . # plan-verify-check: allow    '

missing_verify=': applies but never plan-verifies'
check_fixture 1 apply "$missing_verify" '"$CARINA_BIN" apply --auto-approve .'
check_fixture 1 apply_unquoted "$missing_verify" '$CARINA_BIN apply .'
check_fixture 1 apply_quoted_braces "$missing_verify" '"${CARINA_BIN}" apply .'
check_fixture 1 apply_unquoted_braces "$missing_verify" '${CARINA_BIN} apply .'
check_fixture 1 apply_literal "$missing_verify" 'carina apply .'
check_fixture 1 apply_continued "$missing_verify" '"$CARINA_BIN" \' '    apply .'
check_fixture 1 apply_run_step "$missing_verify" 'run_step "apply" "$CARINA_BIN" apply .'
check_fixture 1 apply_multi_step "$missing_verify" 'run_step "$work_dir" "step1: apply" "apply" "--auto-approve"'
check_fixture 1 apply_multi_step_continued "$missing_verify" \
    'run_step "$work_dir" \' '    "step1: apply" "apply" "--auto-approve"'
check_fixture 1 apply_multi_step_single_quotes "$missing_verify" "run_step work_dir 'step1: apply' 'apply'"
check_fixture 1 apply_commented_verify "$missing_verify" '"$CARINA_BIN" apply .' '# run_plan_verify_step "verify"'
check_fixture 1 apply_allow_marker "$missing_verify" \
    '"$CARINA_BIN" apply . # plan-verify-check: allow expects a replacement diff'
check_fixture 0 apply_verified '' '"$CARINA_BIN" apply .' 'run_plan_verify_step "verify"'
check_fixture 0 apply_run_plan_verify '' 'run_step "$work_dir" "apply" "apply"' 'run_plan_verify "$work_dir" "verify"'
check_fixture 0 apply_carina_plan_verify '' '"${CARINA_BIN}" apply .' 'carina_plan_verify "$work_dir" output'
check_fixture 0 apply_carina_plan_verify_report '' 'carina apply .' 'carina_plan_verify_report "$work_dir" "verify"'
check_fixture 0 destroy '' '"$CARINA_BIN" destroy --auto-approve .'
check_fixture 0 apply_comment '' '# "$CARINA_BIN" apply .' '# run_step "$work_dir" "apply" "apply"'

echo "no_bare_plan_test: OK"
