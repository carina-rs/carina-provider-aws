#!/bin/bash
# Exercise credential expansion and both shims without AWS or a real carina.

if [ -x /bin/bash ] && [ "$BASH" != /bin/bash ]; then
    exec /bin/bash "$0" "$@"
fi

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
CREDS_HELPER="$SCRIPT_DIR/../shared/_account_creds.sh"
TEST_TMP="$(mktemp -d)"
TEST_TMP="$(cd "$TEST_TMP" && pwd -P)"
pid=
cleanup() {
    if [ -n "$pid" ]; then
        kill -KILL "$pid" 2>/dev/null || :
        wait "$pid" 2>/dev/null || :
    fi
    rm -rf "$TEST_TMP"
}
trap cleanup EXIT
mkdir -p "$TEST_TMP/bin" "$TEST_TMP/record"
export AWS_CALL_LOG="$TEST_TMP/aws.log" CARINA_RECORD_DIR="$TEST_TMP/record"
export ACCOUNT_TEST_MARKER="$TEST_TMP/executed"
export AWS_CONFIG_FILE="$TEST_TMP/host-config" AWS_SHARED_CREDENTIALS_FILE="$TEST_TMP/host-credentials"
export PATH="$TEST_TMP/bin:$PATH"
unset AWS_PROFILE AWS_DEFAULT_PROFILE _CARINA_ACCEPTANCE_CREDS_ACCOUNT

cat > "$TEST_TMP/bin/aws" <<'STUB'
#!/bin/bash
set -euo pipefail
printf '%s\n' "$*" >> "$AWS_CALL_LOG"
if [ "$*" = 'sts get-caller-identity' ]; then
    [ "${AWS_PROFILE:-}" = carina-test-cli ] || exit 64
    [ -z "${AWS_DEFAULT_PROFILE+x}${AWS_ACCESS_KEY_ID+x}${AWS_SECRET_ACCESS_KEY+x}${AWS_SESSION_TOKEN+x}${AWS_SECURITY_TOKEN+x}${AWS_CREDENTIAL_EXPIRATION+x}" ] || exit 65
    [ -z "${_CARINA_ACCEPTANCE_CREDS_ACCOUNT+x}" ] || exit 65
    [ "$AWS_CONFIG_FILE" = "${CARINA_RECORD_DIR%/record}/host-config" ] || exit 66
    [ "$AWS_SHARED_CREDENTIALS_FILE" = "${CARINA_RECORD_DIR%/record}/host-credentials" ] || exit 66
    printf '%s\n' "$AWS_PROFILE"
    exit 0
fi
[ "$#" -eq 6 ] && [ "$1 $2 $3" = 'configure export-credentials --profile' ] &&
    [ "$5 $6" = '--format env' ] || exit 64
[ -z "${AWS_PROFILE+x}${AWS_DEFAULT_PROFILE+x}${AWS_ACCESS_KEY_ID+x}${AWS_SECRET_ACCESS_KEY+x}${AWS_SESSION_TOKEN+x}${AWS_SECURITY_TOKEN+x}${AWS_CREDENTIAL_EXPIRATION+x}" ] || exit 65
[ -z "${_CARINA_ACCEPTANCE_CREDS_ACCOUNT+x}" ] || exit 65
case "${FAKE_AWS_MODE:-valid}" in
    fail) echo 'fake aws export failed' >&2; exit 17 ;;
    malformed|malformed_only)
        printf '%s\n' 'export PATH=/evil' 'rm -rf x' 'touch "$ACCOUNT_TEST_MARKER"' \
            'export AWS_PROFILE=$(touch "$ACCOUNT_TEST_MARKER")' \
            'export AWS_SECURITY_TOKEN=UNEXPECTEDTOKEN'
        [ "$FAKE_AWS_MODE" != malformed_only ] || exit 0
        ;;
esac
if [ "${FAKE_AWS_MODE:-}" != missing_access ]; then
    printf '%s\n' 'export AWS_ACCESS_KEY_ID=ASIAFAKEFAKEFAKEFAKE'
fi
if [ "${FAKE_AWS_MODE:-}" != missing_secret ]; then
    printf '%s\n' 'export AWS_SECRET_ACCESS_KEY=FAKESECRETVALUE0123456789'
fi
printf '%s\n' 'export AWS_SESSION_TOKEN=FAKESESSIONTOKEN' \
    'export AWS_CREDENTIAL_EXPIRATION=2099-01-01T00:00:00Z'
if [ "${FAKE_AWS_MODE:-}" = literal_value ]; then
    printf '%s\n' 'export AWS_SESSION_TOKEN=$(touch "$ACCOUNT_TEST_MARKER")'
fi
STUB

cat > "$TEST_TMP/candidate carina" <<'STUB'
#!/bin/bash
set -euo pipefail
[ "${AWS_CONFIG_FILE:-}" = /dev/null ] || exit 66
[ "${AWS_SHARED_CREDENTIALS_FILE:-}" = /dev/null ] || exit 66
[ -z "${AWS_PROFILE+x}${AWS_DEFAULT_PROFILE+x}" ] || exit 67
compgen -e | LC_ALL=C sort > "$CARINA_RECORD_DIR/names"
printf '%s\n' "${0##*/}" > "$CARINA_RECORD_DIR/binary"
printf '%s\n' "$0" "$@" >> "$CARINA_RECORD_DIR/argv"
printf '%s\n' "${AWS_ACCESS_KEY_ID:-}" > "$CARINA_RECORD_DIR/access"
printf '%s\n' "${AWS_SECRET_ACCESS_KEY:-}" > "$CARINA_RECORD_DIR/secret"
printf '%s\n' "${AWS_SESSION_TOKEN:-}" > "$CARINA_RECORD_DIR/token"
printf '%s\n' "${AWS_CREDENTIAL_EXPIRATION:-}" > "$CARINA_RECORD_DIR/expiration"
printf '%s\n' "${_CARINA_ACCEPTANCE_CREDS_ACCOUNT:-}" > "$CARINA_RECORD_DIR/account"
printf '%s\n' "$PATH" > "$CARINA_RECORD_DIR/path"
printf '%s\n' "$$" > "$CARINA_RECORD_DIR/pid"
if [ "${FAKE_CARINA_TRAP_TERM:-0}" = 1 ]; then
    trap ': > "$CARINA_RECORD_DIR/term"; exit 0' TERM
    : > "$CARINA_RECORD_DIR/ready"
    while :; do sleep 0.1; done
fi
exit "${FAKE_CARINA_STATUS:-0}"
STUB
cp "$TEST_TMP/candidate carina" "$TEST_TMP/previous carina"
cat > "$TEST_TMP/bin/carina" <<'STUB'
#!/bin/bash
printf '%s\n' bypassed > "$CARINA_RECORD_DIR/bypassed"
STUB
chmod +x "$TEST_TMP/bin/aws" "$TEST_TMP/bin/carina" "$TEST_TMP/candidate carina" "$TEST_TMP/previous carina"

fail() { echo "FAIL: $*" >&2; exit 1; }
assert_equal() { [ "$2" = "$3" ] || fail "$1"; }
assert_contains() { [[ "$2" == *"$3"* ]] || fail "$1"; }
assert_no_fake_values() {
    local contents="$2"
    case "$contents" in
        *ASIAFAKEFAKEFAKEFAKE*|*FAKESECRETVALUE0123456789*|*FAKESESSIONTOKEN*)
            fail "$1 contains credentials" ;;
    esac
}
reset_case() {
    rm -f "$CARINA_RECORD_DIR/"* "$ACCOUNT_TEST_MARKER"
    : > "$AWS_CALL_LOG"
    export FAKE_AWS_MODE=valid
    unset FAKE_CARINA_STATUS FAKE_CARINA_TRAP_TERM
}
assert_isolated() {
    local name
    [ -f "$CARINA_RECORD_DIR/names" ] || fail 'fake carina did not run'
    while IFS= read -r name; do
        case "$name" in
            AWS_PROFILE|AWS_DEFAULT_PROFILE)
                fail "carina received $name" ;;
        esac
    done < "$CARINA_RECORD_DIR/names"
}
assert_expanded() {
    assert_isolated
    if [[ "$(<"$CARINA_RECORD_DIR/names")" == *AWS_SECURITY_TOKEN* ]]; then
        fail 'carina received AWS_SECURITY_TOKEN'
    fi
    assert_equal 'access key was not expanded' ASIAFAKEFAKEFAKEFAKE "$(<"$CARINA_RECORD_DIR/access")"
    assert_equal 'secret key was not expanded' FAKESECRETVALUE0123456789 "$(<"$CARINA_RECORD_DIR/secret")"
    assert_equal 'session token was not expanded' FAKESESSIONTOKEN "$(<"$CARINA_RECORD_DIR/token")"
    assert_equal 'expiration was not expanded' 2099-01-01T00:00:00Z "$(<"$CARINA_RECORD_DIR/expiration")"
    assert_no_fake_values 'carina argv' "$(<"$CARINA_RECORD_DIR/argv")"
}
assert_no_credentials() {
    assert_isolated
    local name
    while IFS= read -r name; do
        case "$name" in
            AWS_ACCESS_KEY_ID|AWS_SECRET_ACCESS_KEY|AWS_SESSION_TOKEN|AWS_SECURITY_TOKEN|AWS_CREDENTIAL_EXPIRATION)
                fail "no-profile invocation received $name" ;;
        esac
    done < "$CARINA_RECORD_DIR/names"
}
assert_export_call() {
    assert_equal 'wrong export command or number of calls' \
        "configure export-credentials --profile $1 --format env" "$(<"$AWS_CALL_LOG")"
}
expect_failure() {
    local expected_status="$1" status=0
    shift
    "$@" > "$TEST_TMP/output" 2>&1 || status=$?
    assert_equal 'wrong failure status' "$expected_status" "$status"
    [ ! -f "$CARINA_RECORD_DIR/binary" ] || fail 'carina ran after a credential or shim failure'
    assert_no_fake_values 'failure output' "$(<"$TEST_TMP/output")"
}

options_before="$-"
trap_before="$(trap -p EXIT)"
source "$CREDS_HELPER"
assert_equal 'sourcing changed shell options' "$options_before" "$-"
assert_equal 'sourcing changed traps' "$trap_before" "$(trap -p EXIT)"
export CARINA_BIN="$TEST_TMP/candidate carina"
export CARINA_PREVIOUS_BIN="$TEST_TMP/previous carina"
carina_install_account_creds_shim
carina_install_previous_account_creds_shim
carina_install_account_creds_shim
carina_install_previous_account_creds_shim
assert_equal 'candidate installer is not idempotent' "$TEST_TMP/candidate carina" "$_CARINA_ACCEPTANCE_REAL_BIN"
assert_equal 'previous installer is not idempotent' "$TEST_TMP/previous carina" "$_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN"
(
    cd "$TEST_TMP"
    CARINA_BIN='./candidate carina'
    carina_install_account_creds_shim
    assert_equal 'relative real binary was not made absolute' "$TEST_TMP/candidate carina" "$_CARINA_ACCEPTANCE_REAL_BIN"
    CARINA_BIN='candidate carina'
    carina_install_account_creds_shim
    assert_equal 'bare relative binary was not made absolute' "$TEST_TMP/candidate carina" "$_CARINA_ACCEPTANCE_REAL_BIN"
)
echo 'PASS: sourcing is side-effect-free and installers are absolute and idempotent'

for installation in fresh existing; do
    (
        unset -f carina
        if [ "$installation" = fresh ]; then
            CARINA_BIN="$TEST_TMP/candidate carina"
        fi
        carina_install_account_creds_shim

        reset_case
        AWS_PROFILE=carina-test-bare carina plan .
        [ ! -f "$CARINA_RECORD_DIR/bypassed" ] || fail 'bare carina bypassed the shim'
        assert_expanded
        assert_export_call carina-test-bare
        assert_equal 'bare carina ran the wrong binary' 'candidate carina' "$(<"$CARINA_RECORD_DIR/binary")"

        reset_case
        AWS_PROFILE=carina-test-bare-child bash -c 'carina plan .'
        [ ! -f "$CARINA_RECORD_DIR/bypassed" ] || fail 'bare carina in a Bash child bypassed the shim'
        assert_expanded
        assert_export_call carina-test-bare-child
        assert_equal 'bare carina in a Bash child ran the wrong binary' 'candidate carina' "$(<"$CARINA_RECORD_DIR/binary")"
    )
done
echo 'PASS: fresh and existing shim installations route bare carina through the shim in Bash and its children'

for invalid in '' account-creds-test-missing-command "$TEST_TMP/missing-dir/carina"; do
    reset_case
    (
        CARINA_BIN="$invalid"
        expect_failure 1 carina_install_account_creds_shim
    )
    assert_contains 'candidate resolution diagnostic missing' "$(<"$TEST_TMP/output")" 'ERROR: cannot resolve CARINA_BIN'
    (
        CARINA_PREVIOUS_BIN="$invalid"
        expect_failure 1 carina_install_previous_account_creds_shim
    )
    assert_contains 'previous resolution diagnostic missing' "$(<"$TEST_TMP/output")" 'ERROR: cannot resolve CARINA_PREVIOUS_BIN'
done
echo 'PASS: installer resolution failures name the variable'

reset_case
expect_failure 1 with_account_creds '' "$CARINA_BIN" plan .
assert_contains 'empty-account diagnostic missing' "$(<"$TEST_TMP/output")" 'ERROR: account profile is empty'
[ ! -s "$AWS_CALL_LOG" ] || fail 'empty account invoked aws'
expect_failure 1 with_account_profile '' aws sts get-caller-identity
assert_contains 'empty AWS CLI account diagnostic missing' "$(<"$TEST_TMP/output")" 'ERROR: account profile is empty'
[ ! -s "$AWS_CALL_LOG" ] || fail 'empty AWS CLI account invoked aws'

export AWS_DEFAULT_PROFILE=stale-default AWS_ACCESS_KEY_ID=STALEACCESS
export AWS_SECRET_ACCESS_KEY=STALESECRET AWS_SESSION_TOKEN=STALETOKEN
export AWS_SECURITY_TOKEN=STALESECURITY AWS_CREDENTIAL_EXPIRATION=STALEEXPIRATION
reset_case
profile_output=$(
    export AWS_PROFILE=stale-profile _CARINA_ACCEPTANCE_CREDS_ACCOUNT=stale-account
    with_account_profile carina-test-cli aws sts get-caller-identity
)
assert_equal 'AWS CLI did not receive the selected profile' carina-test-cli "$profile_output"
assert_equal 'AWS CLI exported credentials' 'sts get-caller-identity' "$(<"$AWS_CALL_LOG")"
assert_equal 'AWS CLI wrapper changed caller keys' STALEACCESS "$AWS_ACCESS_KEY_ID"
assert_equal 'AWS CLI wrapper changed caller default profile' stale-default "$AWS_DEFAULT_PROFILE"
echo 'PASS: AWS CLI receives its profile and configuration without stale keys or exports'

reset_case
AWS_PROFILE=carina-test-000 "$CARINA_BIN" plan .
assert_expanded
assert_export_call carina-test-000
assert_equal 'shim did not mark the selected account' carina-test-000 "$(<"$CARINA_RECORD_DIR/account")"
assert_equal 'wrong candidate binary' 'candidate carina' "$(<"$CARINA_RECORD_DIR/binary")"
assert_equal 'caller access key changed' STALEACCESS "$AWS_ACCESS_KEY_ID"
assert_equal 'caller default profile changed' stale-default "$AWS_DEFAULT_PROFILE"
echo 'PASS: shim expands the selected profile and replaces stale credentials in the child'

reset_case
with_account_creds carina-test-001 "$CARINA_BIN" apply .
assert_expanded
assert_export_call carina-test-001
assert_equal 'helper did not mark the selected account' carina-test-001 "$(<"$CARINA_RECORD_DIR/account")"
assert_equal 'helper changed the caller marker' '' "${_CARINA_ACCEPTANCE_CREDS_ACCOUNT+x}"
echo 'PASS: enclosing with_account_creds expands exactly once'

reset_case
export AWS_PROFILE=carina-test-pid
( exec "$CARINA_BIN" run ) &
pid=$!
launched_pid=$pid
wait "$pid"
pid=
unset AWS_PROFILE
assert_equal 'background PID is not carina' "$launched_pid" "$(<"$CARINA_RECORD_DIR/pid")"
assert_expanded
assert_export_call carina-test-pid
echo 'PASS: shim exec preserves the background carina PID'

reset_case
export AWS_PROFILE=carina-test-term FAKE_CARINA_TRAP_TERM=1
( exec "$CARINA_BIN" run ) &
pid=$!
for ((attempt = 0; attempt < 100; attempt++)); do
    [ ! -f "$CARINA_RECORD_DIR/ready" ] || break
    kill -0 "$pid" 2>/dev/null || fail 'carina exited before installing its TERM trap'
    sleep 0.05
done
[ -f "$CARINA_RECORD_DIR/ready" ] || fail 'carina did not install its TERM trap'
kill -TERM "$pid"
wait "$pid"
pid=
unset AWS_PROFILE
[ -f "$CARINA_RECORD_DIR/term" ] || fail 'SIGTERM did not reach carina'
assert_expanded
assert_export_call carina-test-term
echo 'PASS: SIGTERM to the background PID reaches carina'

reset_case
AWS_PROFILE=carina-test-002 "$CARINA_PREVIOUS_BIN" apply .
assert_expanded
assert_export_call carina-test-002
assert_equal 'wrong previous binary' 'previous carina' "$(<"$CARINA_RECORD_DIR/binary")"
echo 'PASS: previous shim expands credentials and invokes the previous binary'

reset_case
(
    unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN AWS_SECURITY_TOKEN AWS_CREDENTIAL_EXPIRATION
    "$CARINA_BIN" validate .
)
[ ! -s "$AWS_CALL_LOG" ] || fail 'no-profile invocation exported credentials'
assert_equal 'no-profile invocation did not run' 'candidate carina' "$(<"$CARINA_RECORD_DIR/binary")"
assert_no_credentials
echo 'PASS: no-profile invocation needs no AWS export'

for shim in "$CARINA_BIN" "$CARINA_PREVIOUS_BIN"; do
    reset_case
    "$shim" validate .
    [ ! -s "$AWS_CALL_LOG" ] || fail 'inherited keys triggered an AWS export'
    assert_no_credentials
    assert_equal 'no-profile invocation gained a marker' '' "$(<"$CARINA_RECORD_DIR/account")"
done
echo 'PASS: both shims discard unmarked inherited AWS keys'

for shim in "$CARINA_BIN" "$CARINA_PREVIOUS_BIN"; do
    reset_case
    export FAKE_AWS_MODE=fail
    AWS_PROFILE=carina-test-version "$shim" --version
    assert_no_credentials
    [ ! -s "$AWS_CALL_LOG" ] || fail '--version exported credentials'
done
echo 'PASS: --version stays isolated and skips credential expansion for both shims'

for invalid in '' "$TEST_TMP/missing" "$TEST_TMP/not-executable" "$CARINA_BIN" "$CARINA_PREVIOUS_BIN"; do
    reset_case
    : > "$TEST_TMP/not-executable"
    (
        export _CARINA_ACCEPTANCE_REAL_BIN="$invalid"
        expect_failure 2 "$CARINA_BIN" plan .
    )
    assert_contains 'invalid-binary diagnostic missing' "$(<"$TEST_TMP/output")" \
        'ERROR: carina must be invoked through $CARINA_BIN (the account-credentials shim); source acceptance-tests/shared/_helpers.sh or run-tests.sh'
done
reset_case
(
    unset _CARINA_ACCEPTANCE_REAL_BIN
    expect_failure 2 "$CARINA_BIN" plan .
)
(
    unset _CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN
    expect_failure 2 "$CARINA_PREVIOUS_BIN" plan .
)
echo 'PASS: missing, invalid, and recursive real binaries fail with exit 2'

reset_case
export FAKE_AWS_MODE=fail
AWS_PROFILE=carina-test-expired expect_failure 1 "$CARINA_BIN" plan .
assert_contains 'export failure lost stderr' "$(<"$TEST_TMP/output")" 'fake aws export failed'
assert_contains 'export failure diagnostic missing' "$(<"$TEST_TMP/output")" \
    'ERROR: cannot export credentials for profile carina-test-expired; if the SSO session expired run: aws sso login --profile carina-test-expired'
for mode in missing_access missing_secret malformed_only; do
    reset_case
    export FAKE_AWS_MODE="$mode"
    expect_failure 1 with_account_creds carina-test-incomplete "$CARINA_BIN" apply .
    assert_contains 'missing-key diagnostic missing' "$(<"$TEST_TMP/output")" \
        'exported credentials for profile carina-test-incomplete are missing'
done
echo 'PASS: failed or incomplete exports stop before carina'

reset_case
export FAKE_AWS_MODE=malformed
mkdir -p "$TEST_TMP/malformed"
touch "$TEST_TMP/malformed/x"
(
    cd "$TEST_TMP/malformed"
    with_account_creds carina-test-malformed "$CARINA_BIN" plan .
)
assert_expanded
assert_equal 'malformed output changed PATH' "$PATH" "$(<"$CARINA_RECORD_DIR/path")"
[ -f "$TEST_TMP/malformed/x" ] && [ ! -e "$ACCOUNT_TEST_MARKER" ] || fail 'malformed output was executed'
reset_case
export FAKE_AWS_MODE=literal_value
with_account_creds carina-test-literal "$CARINA_BIN" plan .
assert_equal 'credential shell syntax was interpreted' '$(touch "$ACCOUNT_TEST_MARKER")' "$(<"$CARINA_RECORD_DIR/token")"
[ ! -e "$ACCOUNT_TEST_MARKER" ] || fail 'credential value was executed'
echo 'PASS: malformed lines are ignored and credential values are never evaluated'

reset_case
export FAKE_CARINA_STATUS=23
status=0
AWS_PROFILE=carina-test-status "$CARINA_BIN" plan . || status=$?
assert_equal 'shim did not preserve carina status' 23 "$status"
reset_case
AWS_PROFILE=carina-test-trace "$BASH" -x "$CARINA_BIN" plan . > "$TEST_TMP/trace" 2>&1
assert_expanded
assert_no_fake_values 'bash -x shim output' "$(<"$TEST_TMP/trace")"
reset_case
AWS_PROFILE=carina-test-trace "$BASH" -x "$CARINA_PREVIOUS_BIN" plan . > "$TEST_TMP/trace" 2>&1
assert_expanded
assert_no_fake_values 'bash -x previous shim output' "$(<"$TEST_TMP/trace")"
reset_case
"$BASH" -x -c 'source "$1"; with_account_creds carina-test-trace "$CARINA_BIN" apply .' \
    "$BASH" "$CREDS_HELPER" > "$TEST_TMP/trace" 2>&1
assert_expanded
assert_no_fake_values 'bash -x helper output' "$(<"$TEST_TMP/trace")"
reset_case
"$BASH" -c '
    source "$1"
    set -x
    export SHELLOPTS
    AWS_PROFILE=carina-test-inherited "$CARINA_BIN" plan .
    with_account_creds carina-test-inherited "$CARINA_BIN" apply .
' "$BASH" "$CREDS_HELPER" > "$TEST_TMP/trace" 2>&1
assert_expanded
assert_no_fake_values 'inherited xtrace output' "$(<"$TEST_TMP/trace")"
assert_equal 'inherited xtrace export count' 2 "$(wc -l < "$AWS_CALL_LOG" | tr -d ' ')"
echo 'PASS: bash -x and inherited xtrace leak no credentials to output or argv'

echo 'account_creds: OK'
