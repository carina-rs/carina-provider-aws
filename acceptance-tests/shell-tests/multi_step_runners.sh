#!/bin/bash
# Exercise multi-step runner control flow with stubbed helpers and credentials.
# No AWS profile, AWS CLI, cargo, or real carina invocation is needed.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT
export TEST_TMP
mkdir -p "$TEST_TMP/acceptance-tests/shared"

cat > "$TEST_TMP/acceptance-tests/shared/_helpers.sh" <<'STUB'
CARINA_BIN="$TEST_TMP/carina-stub"
INJECTION_INDEX=0
REGISTRATION_INDEX=0

inject_provider_source() {
    if [ -z "${ACTIVE_WORK_DIR:-}" ]; then
        echo attempt >> "$CASE_LOG"
    fi
    if [ "$FAIL_AT" = injection ] || \
       { [ "$FAIL_AT" = swap ] && [ -n "${ACTIVE_WORK_DIR:-}" ]; }; then
        return 1
    fi
    INJECTION_INDEX=$((INJECTION_INDEX + 1))
    local generated_dir="$CASE_DIR/injected-$INJECTION_INDEX"
    mkdir -p "$generated_dir"
    printf '%s\n' "$1" > "$generated_dir/main.crn"
    printf -v "$2" '%s' "$generated_dir"
}

register_acceptance_work_dir() {
    [ "$FAIL_AT" != registration ] || return 1
    REGISTRATION_INDEX=$((REGISTRATION_INDEX + 1))
    local registered_dir="$CASE_DIR/work-$REGISTRATION_INDEX"
    mkdir -p "$registered_dir"
    command cp "$2" "$registered_dir/main.crn"
    printf -v "$3" '%s' "$registered_dir"
}

prepare_work_dir() { "$CARINA_BIN" init; }
carina_state_identifiers() { echo stub-id; }
release_acceptance_work_dir() {
    echo release >> "$CASE_LOG"
    rm -rf "$1"
}
report_failed_destroy() { echo retained >> "$CASE_LOG"; }
cp() {
    [ "$FAIL_AT" != copy ] || return 1
    command cp "$@"
}
STUB

cat > "$TEST_TMP/carina-stub" <<'STUB'
#!/bin/bash
echo "$1" >> "$CASE_LOG"
case "$1" in
    init) [ "$FAIL_AT" != init ] ;;
    apply) [ "$FAIL_AT" != apply ] && [ "$FAIL_AT" != cleanup ] ;;
    plan) [ "$FAIL_AT" != plan ] ;;
    destroy) [ "$FAIL_AT" != cleanup ] ;;
    *) echo "Unexpected carina command: $*" >&2; exit 64 ;;
esac
STUB
chmod +x "$TEST_TMP/carina-stub"

fail() {
    echo "FAIL: $suite ($FAIL_AT): $*" >&2
    cat "$CASE_DIR/output" >&2
    exit 1
}

for suite in tag_deletion in_place_update create_before_destroy; do
    runner_dir="$TEST_TMP/acceptance-tests/$suite"
    mkdir -p "$runner_dir"
    # Replace only authentication in the copy; retain the runner's functions,
    # top-level calls, errexit setting, summary, and exit status.
    sed '/^with_account_creds() {$/,/^}$/c\
with_account_creds() { "$@"; }\
' "$SCRIPT_DIR/../$suite/run.sh" > "$runner_dir/run.sh"
    case "$suite" in
        tag_deletion) expected=10; destroy_attempts=2 ;;
        in_place_update) expected=6; destroy_attempts=4 ;;
        create_before_destroy) expected=3; destroy_attempts=2 ;;
    esac

    for FAIL_AT in injection registration init apply plan swap copy cleanup; do
        export FAIL_AT
        export CASE_DIR="$TEST_TMP/$suite-$FAIL_AT"
        export CASE_LOG="$CASE_DIR/commands"
        mkdir -p "$CASE_DIR"
        : > "$CASE_LOG"
        status=0
        bash "$runner_dir/run.sh" > "$CASE_DIR/output" 2>&1 || status=$?
        [ "$status" -eq 1 ] || fail "expected exit 1, got $status"
        [ "$(grep -c '^attempt$' "$CASE_LOG")" -eq "$expected" ] || \
            fail "did not attempt every test"
        grep -Eq "^Total: [0-9]+ passed, $expected failed$" "$CASE_DIR/output" || \
            fail "missing summary or incorrect failure count"

        case "$FAIL_AT" in
            injection|registration) expected_destroy=0; expected_release=0 ;;
            init) expected_destroy=0; expected_release=$expected ;;
            cleanup) expected_destroy=$((expected * destroy_attempts)); expected_release=0 ;;
            *) expected_destroy=$((expected * destroy_attempts)); expected_release=$expected ;;
        esac
        actual_destroy=$(grep -c '^destroy$' "$CASE_LOG" || true)
        actual_release=$(grep -c '^release$' "$CASE_LOG" || true)
        [ "$actual_destroy" -eq "$expected_destroy" ] || \
            fail "expected $expected_destroy cleanup attempts, got $actual_destroy"
        [ "$actual_release" -eq "$expected_release" ] || \
            fail "expected $expected_release registry releases, got $actual_release"
        echo "PASS: $suite continues and counts $FAIL_AT failures with cleanup"
    done
done
