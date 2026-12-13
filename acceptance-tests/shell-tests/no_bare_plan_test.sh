#!/bin/bash
# Exercise the direct-plan static check against real and temporary suites.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECK="$SCRIPT_DIR/no_bare_plan.sh"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

check_fixture() {
    local expected_rc="$1"
    local name="$2"
    shift 2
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
       [[ "$output" != *"$root/suite/tests/x.sh:1: "* ]]; then
        echo "FAIL: $name: missing offending path and line number" >&2
        echo "$output" >&2
        exit 1
    fi
    echo "PASS: $name"
}

bash "$CHECK"

check_fixture 1 run_step 'run_step "plan" "$CARINA_BIN" plan .'
check_fixture 1 detailed_exitcode '"$CARINA_BIN" plan --detailed-exitcode .'
check_fixture 1 unquoted '$CARINA_BIN plan .'
check_fixture 0 allowed '"$CARINA_BIN" plan . # plan-verify-check: allow expects a replacement diff'
check_fixture 0 comment '# "$CARINA_BIN" plan .'
check_fixture 0 apply '"$CARINA_BIN" apply --auto-approve .'
check_fixture 1 empty_reason '"$CARINA_BIN" plan . # plan-verify-check: allow '
check_fixture 1 blank_reason '"$CARINA_BIN" plan . # plan-verify-check: allow    '

echo "no_bare_plan_test: OK"
