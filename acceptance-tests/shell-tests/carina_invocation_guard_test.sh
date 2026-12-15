#!/bin/bash
# Exercise the invocation guard against real scripts and temporary fixtures.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CHECK="$SCRIPT_DIR/carina_invocation_guard.sh"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

check_fixture() {
    local expected_rc="$1" name="$2" path="$3" diagnostic="$4"
    shift 4
    local root="$TEST_TMP/$name" output rc=0

    mkdir -p "$root/$(dirname "$path")"
    printf '%s\n' "$@" > "$root/$path"
    output=$(bash "$CHECK" "$root" 2>&1) || rc=$?
    if [ "$rc" -ne "$expected_rc" ]; then
        echo "FAIL: $name: expected exit $expected_rc, got $rc" >&2
        echo "$output" >&2
        exit 1
    fi
    if [ "$expected_rc" -eq 1 ] && [[ "$output" != *"$root/$path$diagnostic"* ]]; then
        echo "FAIL: $name: missing diagnostic: $diagnostic" >&2
        echo "$output" >&2
        exit 1
    fi
    echo "PASS: $name"
}

bash "$CHECK"

check_fixture 1 duplicate suite/run.sh ':1: with_account_creds' 'with_account_creds() { :; }'
check_fixture 1 duplicate_function suite/run.sh ':1: with_account_creds' 'function with_account_creds { :; }'
check_fixture 1 duplicate_spaced suite/run.sh ':1: with_account_creds' 'with_account_creds () (' ':' ')'
check_fixture 1 duplicate_shell_test shell-tests/account_creds.sh ':1: with_account_creds' 'with_account_creds() { :; }'
check_fixture 1 duplicate_shared_test shared/tests/run_registry_test.sh ':1: with_account_creds' 'with_account_creds() { :; }'
check_fixture 1 real_binary suite/run.sh ':1: real carina' '"$_CARINA_ACCEPTANCE_REAL_BIN" apply .'
check_fixture 1 previous_binary suite/run.sh ':1: real carina' '"${_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN}" apply .'
check_fixture 1 real_binary_unlisted_test shell-tests/other.sh ':1: real carina' 'echo "$_CARINA_ACCEPTANCE_REAL_BIN"'
check_fixture 1 profile_prefix suite/run.sh ':1: AWS_PROFILE' 'AWS_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 profile_export suite/run.sh ':1: AWS_PROFILE' 'export AWS_PROFILE=account'
check_fixture 1 profile_env suite/run.sh ':1: AWS_PROFILE' 'env AWS_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 profile_continued suite/run.sh ':2: AWS_PROFILE' '# comment' 'env \' \
    '    AWS_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 binary_assignment suite/run.sh ':1: CARINA_BIN' 'CARINA_BIN=/real/carina'
check_fixture 1 binary_export suite/run.sh ':1: CARINA_BIN' 'export CARINA_BIN=/real/carina'
check_fixture 1 binary_unlisted_test shell-tests/other.sh ':1: CARINA_BIN' 'CARINA_BIN=/real/carina'
check_fixture 1 outside_resolution shared/_helpers.sh ':4: CARINA_BIN' \
    'if [ -z "${CARINA_BIN:-}" ]; then' '    CARINA_BIN=/real/carina' 'fi' 'CARINA_BIN=/other/carina'
check_fixture 1 indented_resolution_end shared/_helpers.sh ':4: CARINA_BIN' \
    'if [ -z "${CARINA_BIN:-}" ]; then' '    CARINA_BIN=/real/carina' '    fi' 'CARINA_BIN=/other/carina'
check_fixture 1 remote_assignment_suffix remote_init/run.sh ':1: CARINA_BIN' \
    'CARINA_BIN="$(command -v "$CARINA_BIN")"; CARINA_BIN=/other/carina'
check_fixture 1 outside_installer shared/_account_creds.sh ':4: CARINA_BIN' \
    'carina_install_account_creds_shim() {' '    CARINA_BIN=/shim/carina' '}' 'CARINA_BIN=/real/carina'
check_fixture 0 clean suite/tests/basic.sh '' '"$CARINA_BIN" apply .' \
    'local CARINA_BIN="$CARINA_PREVIOUS_BIN"' '"$CARINA_BIN" destroy .' \
    '# AWS_PROFILE=account carina apply .' 'echo "ERROR: AWS_PROFILE=account is invalid"'
check_fixture 0 shared_helper shared/_account_creds.sh '' 'with_account_creds() (' '    set +x' ')' \
    'carina_install_account_creds_shim() {' '    export _CARINA_ACCEPTANCE_REAL_BIN=/fake/carina' \
    '    export CARINA_BIN=/shim/carina' '}'
check_fixture 0 shim shared/bin/carina '' 'carina_shim_exec "${_CARINA_ACCEPTANCE_REAL_BIN:-}" "$@"'
check_fixture 0 previous_shim shared/bin/carina-previous '' 'carina_shim_exec "${_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN:-}" "$@"'
check_fixture 0 fake_binary_test shell-tests/account_creds.sh '' \
    'CARINA_BIN=/fake/carina' 'export _CARINA_ACCEPTANCE_REAL_BIN=/fake/carina' 'AWS_PROFILE=account "$CARINA_BIN" plan .'
check_fixture 0 runner_resolution run-tests.sh '' 'if [ -z "${CARINA_BIN:-}" ]; then' \
    '    if [ -f /real/carina ]; then' '        CARINA_BIN=/real/carina' '    fi' 'fi'
check_fixture 0 helper_resolution shared/_helpers.sh '' 'if [ -z "${CARINA_BIN:-}" ]; then' \
    '    CARINA_BIN=/real/carina' 'fi'
check_fixture 0 remote_resolution remote_init/run.sh '' 'if [ -z "${CARINA_BIN:-}" ]; then' \
    '    CARINA_BIN=/real/carina' 'fi' 'CARINA_BIN="$(command -v "$CARINA_BIN")"' \
    'if [[ "$CARINA_BIN" != /* ]]; then' '    CARINA_BIN="$(pwd)/$CARINA_BIN"' 'fi'

echo 'carina_invocation_guard_test: OK'
