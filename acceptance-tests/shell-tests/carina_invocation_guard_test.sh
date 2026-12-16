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
check_fixture 1 credential_marker suite/run.sh ':1: real carina' 'export _CARINA_ACCEPTANCE_CREDS_ACCOUNT=account'
check_fixture 1 credential_marker_unlisted_test shell-tests/other.sh ':1: real carina' 'echo "$_CARINA_ACCEPTANCE_CREDS_ACCOUNT"'
check_fixture 1 helper_here_string shared/_account_creds.sh ':1: credential helpers' 'read -r line <<< "$credentials"'
check_fixture 1 shim_here_doc shared/bin/carina ':1: credential helpers' 'cat <<EOF' 'credentials' 'EOF'
check_fixture 1 helper_here_comment shared/_account_creds.sh ':1: credential helpers' '# No << in credential helpers'
check_fixture 1 bare_start suite/run.sh ':1: bare carina' 'carina apply .'
check_fixture 1 bare_indented suite/run.sh ':1: bare carina' '    carina plan .'
check_fixture 1 bare_semicolon suite/run.sh ':1: bare carina' 'true; carina apply .'
check_fixture 1 bare_and suite/run.sh ':1: bare carina' 'true && carina plan .'
check_fixture 1 bare_or suite/run.sh ':1: bare carina' 'false || carina plan .'
check_fixture 1 bare_pipe suite/run.sh ':1: bare carina' 'true | carina plan .'
check_fixture 1 bare_subshell suite/run.sh ':1: bare carina' '(carina plan .)'
check_fixture 1 bare_substitution suite/run.sh ':1: bare carina' 'x=$(carina plan .)'
check_fixture 1 bare_backticks suite/run.sh ':1: bare carina' 'x=`carina plan .`'
check_fixture 1 bare_quoted_substitution suite/run.sh ':1: bare carina' 'x="$(carina plan .)"'
check_fixture 1 bare_then suite/run.sh ':1: bare carina' 'if true; then carina plan .; fi'
check_fixture 1 bare_do suite/run.sh ':1: bare carina' 'while true; do carina plan .; done'
check_fixture 1 bare_else suite/run.sh ':1: bare carina' 'if false; then :; else carina apply .; fi'
check_fixture 1 bare_exec suite/run.sh ':1: bare carina' 'exec carina apply .'
check_fixture 1 bare_env suite/run.sh ':1: bare carina' 'env FOO=bar carina apply .'
check_fixture 1 bare_env_unset suite/run.sh ':1: bare carina' 'env -u FOO carina apply .'
check_fixture 1 bare_command suite/run.sh ':1: bare carina' 'command carina apply .'
check_fixture 1 bare_time suite/run.sh ':1: bare carina' 'time carina apply .'
check_fixture 1 bare_timeout suite/run.sh ':1: bare carina' 'timeout 30 carina apply .'
check_fixture 1 bare_timeout_signal suite/run.sh ':1: bare carina' 'timeout -s TERM 30 carina apply .'
check_fixture 1 bare_nohup suite/run.sh ':1: bare carina' 'nohup carina apply .'
check_fixture 1 bare_nice suite/run.sh ':1: bare carina' 'nice -n 5 carina apply .'
check_fixture 1 bare_xargs suite/run.sh ':1: bare carina' 'xargs -n 1 carina apply .'
check_fixture 1 bare_sudo suite/run.sh ':1: bare carina' 'sudo -u root carina apply .'
check_fixture 1 bare_unlisted_test shell-tests/other.sh ':1: bare carina' 'carina apply .'
check_fixture 1 path_literal suite/run.sh ':1: literal carina' '"../target/release/carina" apply .'
check_fixture 1 path_variable suite/run.sh ':1: literal carina' '$SIBLING_BASE/carina/target/debug/carina plan .'
check_fixture 1 path_single_quote suite/run.sh ':1: literal carina' "'/tmp/carina' plan ."
check_fixture 1 path_unlisted_test shared/tests/other.sh ':1: literal carina' '"/tmp/carina" plan .'
check_fixture 1 path_outside_resolution shared/_helpers.sh ':4: literal carina' \
    'if [ -z "${CARINA_BIN:-}" ]; then' '    CARINA_BIN=/real/carina' 'fi' '"/other/carina" plan .'
check_fixture 1 profile_prefix suite/run.sh ':1: AWS_PROFILE' 'AWS_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 profile_export suite/run.sh ':1: AWS_PROFILE' 'export AWS_PROFILE=account'
check_fixture 1 profile_env suite/run.sh ':1: AWS_PROFILE' 'env AWS_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 profile_continued suite/run.sh ':2: AWS_PROFILE' '# comment' 'env \' \
    '    AWS_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 profile_double_quote suite/run.sh ':1: AWS_PROFILE' 'env "AWS_PROFILE=account" "$CARINA_BIN" apply .'
check_fixture 1 profile_single_quote suite/run.sh ':1: AWS_PROFILE' "env 'AWS_PROFILE=account' \"\$CARINA_BIN\" apply ."
check_fixture 1 profile_export_name suite/run.sh ':1: AWS_PROFILE' 'export AWS_PROFILE'
check_fixture 1 profile_export_list suite/run.sh ':1: AWS_PROFILE' 'export OTHER AWS_PROFILE'
check_fixture 1 default_profile suite/run.sh ':1: AWS_PROFILE' 'AWS_DEFAULT_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 default_profile_quote suite/run.sh ':1: AWS_PROFILE' 'env "AWS_DEFAULT_PROFILE=account" "$CARINA_BIN" apply .'
check_fixture 1 default_profile_export suite/run.sh ':1: AWS_PROFILE' 'export AWS_DEFAULT_PROFILE'
check_fixture 1 profile_declare suite/run.sh ':1: AWS_PROFILE' 'declare -x "AWS_PROFILE=account"'
check_fixture 1 profile_declare_name suite/run.sh ':1: AWS_PROFILE' 'declare -x AWS_PROFILE'
check_fixture 1 profile_typeset_name suite/run.sh ':1: AWS_PROFILE' 'typeset -x AWS_PROFILE'
check_fixture 1 profile_local suite/run.sh ':1: AWS_PROFILE' 'local AWS_PROFILE=account'
check_fixture 1 profile_error_suffix suite/run.sh ':1: AWS_PROFILE' 'echo "ERROR: bad profile"; AWS_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 profile_printf_suffix suite/run.sh ':1: AWS_PROFILE' 'printf "ERROR: bad profile" && export AWS_PROFILE'
check_fixture 1 profile_error_or suite/run.sh ':1: AWS_PROFILE' 'echo "ERROR: bad profile" || AWS_DEFAULT_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 profile_single_message suite/run.sh ':1: AWS_PROFILE' "echo 'ERROR: AWS_PROFILE=account is invalid'"
check_fixture 1 profile_after_hash suite/run.sh ':1: AWS_PROFILE' 'echo "ERROR: # profile"; AWS_PROFILE=account "$CARINA_BIN" apply .'
check_fixture 1 assignment_after_hash suite/run.sh ':1: CARINA_BIN' 'echo "# binary"; CARINA_BIN=/other/binary'
check_fixture 1 bare_after_hash suite/run.sh ':1: bare carina' 'echo "# binary"; carina apply .'
check_fixture 1 path_after_hash suite/run.sh ':1: literal carina' 'echo "# binary"; "/tmp/carina" apply .'
check_fixture 1 profile_helper_carina suite/run.sh ':1: with_account_profile' 'with_account_profile "$account" "$CARINA_BIN" apply .'
check_fixture 1 profile_helper_previous suite/run.sh ':1: with_account_profile' 'with_account_profile "$account" "$CARINA_PREVIOUS_BIN" plan .'
check_fixture 1 profile_helper_quoted_hash suite/run.sh ':1: with_account_profile' 'with_account_profile "$account" aws sts get-caller-identity "# CARINA"'
check_fixture 1 profile_helper_single_hash suite/run.sh ':1: with_account_profile' "with_account_profile \"\$account\" aws sts get-caller-identity '# CARINA'"
check_fixture 1 profile_helper_escaped_hash suite/run.sh ':1: with_account_profile' 'with_account_profile "$account" aws sts get-caller-identity \# CARINA'
check_fixture 1 profile_helper_escaped_space suite/run.sh ':1: with_account_profile' 'with_account_profile "$account" aws sts get-caller-identity \ #CARINA'
check_fixture 1 profile_helper_after_hash suite/run.sh ':1: with_account_profile' 'echo "# comment"; with_account_profile "$account" "$CARINA_BIN" apply .'
check_fixture 1 profile_helper_comment_assignment suite/run.sh ':1: AWS_PROFILE' 'with_account_profile "$account" aws sts get-caller-identity # AWS_PROFILE=account'
check_fixture 0 profile_helper_trailing_comment suite/run.sh '' 'with_account_profile "$account" aws sts get-caller-identity # CARINA uses expanded keys'
check_fixture 1 binary_assignment suite/run.sh ':1: CARINA_BIN' 'CARINA_BIN=/real/carina'
check_fixture 1 binary_export suite/run.sh ':1: CARINA_BIN' 'export CARINA_BIN=/real/carina'
check_fixture 1 binary_unlisted_test shell-tests/other.sh ':1: CARINA_BIN' 'CARINA_BIN=/real/carina'
check_fixture 1 previous_assignment suite/run.sh ':1: CARINA_PREVIOUS_BIN' 'CARINA_PREVIOUS_BIN=/other/binary'
check_fixture 1 previous_unlisted_test shell-tests/other.sh ':1: CARINA_PREVIOUS_BIN' 'CARINA_PREVIOUS_BIN=/other/binary'
check_fixture 1 binary_printf suite/run.sh ':1: CARINA_BIN' 'printf -v CARINA_BIN "%s" /other/binary'
check_fixture 1 previous_printf suite/run.sh ':1: CARINA_PREVIOUS_BIN' 'printf -v CARINA_PREVIOUS_BIN "%s" /other/binary'
check_fixture 1 binary_read suite/run.sh ':1: CARINA_BIN' 'read -r CARINA_BIN'
check_fixture 1 previous_read suite/run.sh ':1: CARINA_PREVIOUS_BIN' 'read CARINA_PREVIOUS_BIN'
check_fixture 1 binary_read_list suite/run.sh ':1: CARINA_BIN' 'read -r OTHER CARINA_BIN LAST'
check_fixture 1 binary_declare suite/run.sh ':1: CARINA_BIN' 'declare -x "CARINA_BIN=/other/binary"'
check_fixture 1 binary_local suite/run.sh ':1: CARINA_BIN' 'local CARINA_BIN=/other/binary'
check_fixture 1 previous_declare suite/run.sh ':1: CARINA_PREVIOUS_BIN' 'declare CARINA_PREVIOUS_BIN=/other/binary'
check_fixture 1 previous_export suite/run.sh ':1: CARINA_PREVIOUS_BIN' 'export "CARINA_PREVIOUS_BIN=/other/binary"'
check_fixture 1 previous_local suite/run.sh ':1: CARINA_PREVIOUS_BIN' 'local CARINA_PREVIOUS_BIN=/other/binary'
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
    '# AWS_PROFILE=account carina apply .' 'echo "ERROR: AWS_PROFILE=account is invalid"' \
    'printf "ERROR: AWS_DEFAULT_PROFILE=account is invalid" >&2' \
    'echo "then carina apply .; carina plan ."' 'echo "# comment"; "$CARINA_BIN" plan .' \
    'with_account_profile "$account" aws sts get-caller-identity'
check_fixture 0 shared_helper shared/_account_creds.sh '' 'with_account_creds() (' '    set +x' ')' \
    'export _CARINA_ACCEPTANCE_CREDS_ACCOUNT=account' \
    'carina_install_account_creds_shim() {' '    export _CARINA_ACCEPTANCE_REAL_BIN=/fake/carina' \
    '    export CARINA_BIN=/shim/carina' '}'
check_fixture 0 shim shared/bin/carina '' 'carina_shim_exec "${_CARINA_ACCEPTANCE_REAL_BIN:-}" "$@"' \
    'echo "${_CARINA_ACCEPTANCE_CREDS_ACCOUNT:-}"'
check_fixture 0 previous_shim shared/bin/carina-previous '' 'carina_shim_exec "${_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN:-}" "$@"' \
    'echo "${_CARINA_ACCEPTANCE_CREDS_ACCOUNT:-}"'
check_fixture 0 fake_binary_test shell-tests/account_creds.sh '' \
    'CARINA_BIN=/fake/carina' 'export _CARINA_ACCEPTANCE_REAL_BIN=/fake/carina' \
    'export _CARINA_ACCEPTANCE_CREDS_ACCOUNT=account' 'AWS_PROFILE=account "$CARINA_BIN" plan .'
check_fixture 0 previous_helper shared/_previous_release.sh '' 'CARINA_PREVIOUS_BIN=/other/binary'
check_fixture 0 profile_test shared/tests/other.sh '' 'export AWS_PROFILE=account AWS_DEFAULT_PROFILE=other'
check_fixture 0 bare_fixture shell-tests/no_bare_plan_test.sh '' "check_fixture 1 bare '' 'carina plan .'"
check_fixture 0 runner_resolution run-tests.sh '' 'if [ -z "${CARINA_BIN:-}" ]; then' \
    '    if [ -f /real/carina ]; then' '        CARINA_BIN=/real/carina' '    fi' 'fi'
check_fixture 0 helper_resolution shared/_helpers.sh '' 'if [ -z "${CARINA_BIN:-}" ]; then' \
    '    CARINA_BIN=/real/carina' 'fi'
check_fixture 0 remote_resolution remote_init/run.sh '' 'if [ -z "${CARINA_BIN:-}" ]; then' \
    '    CARINA_BIN=/real/carina' 'fi' 'CARINA_BIN="$(command -v "$CARINA_BIN")"' \
    'if [[ "$CARINA_BIN" != /* ]]; then' '    CARINA_BIN="$(pwd)/$CARINA_BIN"' 'fi'

echo 'carina_invocation_guard_test: OK'
