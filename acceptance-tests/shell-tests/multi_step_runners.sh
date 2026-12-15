#!/bin/bash
# Exercise multi-step runner control flow with stubbed helpers and credentials.
# AWS and carina are fakes; no network or builds are needed.
# Optional arguments: suite substring, exact failure scenario.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SUITE_FILTER="${1:-}"
SCENARIO_FILTER="${2:-}"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT
export TEST_TMP
mkdir -p "$TEST_TMP/acceptance-tests/shared/bin" "$TEST_TMP/bin"
cp "$SCRIPT_DIR/../shared/_plan_verify.sh" "$TEST_TMP/acceptance-tests/shared/_plan_verify.sh"
cp "$SCRIPT_DIR/../shared/_previous_release.sh" "$TEST_TMP/acceptance-tests/shared/_previous_release.sh"
cp "$SCRIPT_DIR/../shared/_account_creds.sh" "$TEST_TMP/acceptance-tests/shared/_account_creds.sh"
cp "$SCRIPT_DIR/../shared/bin/"* "$TEST_TMP/acceptance-tests/shared/bin/"
export AWS_PROFILE=offline-test

cat > "$TEST_TMP/acceptance-tests/shared/_helpers.sh" <<'STUB'
source "$TEST_TMP/acceptance-tests/shared/_plan_verify.sh"
source "$TEST_TMP/acceptance-tests/shared/_previous_release.sh"
CARINA_BIN="$TEST_TMP/carina-stub"
carina_install_account_creds_shim
INJECTION_INDEX=0
REGISTRATION_INDEX=0
SWAP_INDEX=0

inject_provider_source() {
    if [ -z "${ACTIVE_WORK_DIR:-}" ]; then
        echo attempt >> "$CASE_LOG"
        SWAP_INDEX=0
    elif [ "$FAIL_AT" = restore ] || [ "$FAIL_AT" = restore_swap ]; then
        SWAP_INDEX=$((SWAP_INDEX + 1))
        echo "swap$SWAP_INDEX" >> "$CASE_LOG"
        if [ "$FAIL_AT" = restore_swap ] && [ "$SWAP_INDEX" -eq 2 ]; then
            return 1
        fi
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
[ -z "${AWS_PROFILE+x}${AWS_DEFAULT_PROFILE+x}" ] || exit 80
[ "${AWS_ACCESS_KEY_ID:-}" = ASIAFAKEFAKEFAKEFAKE ] || exit 81
[ "${AWS_SECRET_ACCESS_KEY:-}" = FAKESECRETVALUE0123456789 ] || exit 82
[ "${AWS_SESSION_TOKEN:-}" = FAKESESSIONTOKEN ] || exit 83
echo "$1" >> "$CASE_LOG"
case "$1" in
    init) [ "$FAIL_AT" != init ] ;;
    apply) [ "$FAIL_AT" != apply ] && [ "$FAIL_AT" != cleanup ] ;;
    plan)
        if [ "$FAIL_AT" = plan_diff ]; then
            exit 2
        fi
        if [ "$FAIL_AT" = restore ] || [ "$FAIL_AT" = restore_swap ]; then
            index=0
            [ ! -f .plan-index ] || index=$(<.plan-index)
            index=$((index + 1))
            echo "$index" > .plan-index
            if [ "$index" -eq 2 ]; then
                echo "resource type 'aws.ec2.Vpc' does not support create_before_destroy: the replacement cannot coexist with the original" >&2
                exit 1
            fi
        fi
        [ "$FAIL_AT" != plan ]
        ;;
    destroy) [ "$FAIL_AT" != cleanup ] ;;
    *) echo "Unexpected carina command: $*" >&2; exit 64 ;;
esac
STUB
chmod +x "$TEST_TMP/carina-stub"

cat > "$TEST_TMP/bin/aws" <<'STUB'
#!/bin/bash
printf '%s\n' "$*" >> "$TEST_TMP/aws.log"
[ "$*" = 'configure export-credentials --profile offline-test --format env' ] || exit 64
printf '%s\n' 'export AWS_ACCESS_KEY_ID=ASIAFAKEFAKEFAKEFAKE' \
    'export AWS_SECRET_ACCESS_KEY=FAKESECRETVALUE0123456789' \
    'export AWS_SESSION_TOKEN=FAKESESSIONTOKEN'
STUB
chmod +x "$TEST_TMP/bin/aws"
export PATH="$TEST_TMP/bin:$PATH"

fail() {
    echo "FAIL: $suite ($FAIL_AT): $*" >&2
    cat "$CASE_DIR/output" >&2
    exit 1
}

for suite in tag_deletion in_place_update create_before_destroy; do
    [ -z "$SUITE_FILTER" ] || [[ "$suite" == *"$SUITE_FILTER"* ]] || continue
    runner_dir="$TEST_TMP/acceptance-tests/$suite"
    mkdir -p "$runner_dir"
    cp "$SCRIPT_DIR/../$suite/run.sh" "$runner_dir/run.sh"
    case "$suite" in
        tag_deletion) expected=10; destroy_attempts=2 ;;
        in_place_update) expected=6; destroy_attempts=4 ;;
        create_before_destroy) expected=9; destroy_attempts=2 ;;
    esac

    scenarios="injection registration init apply plan plan_diff swap copy cleanup"
    [ "$suite" != create_before_destroy ] || scenarios="$scenarios restore restore_swap"
    for FAIL_AT in $scenarios; do
        [ -z "$SCENARIO_FILTER" ] || [ "$FAIL_AT" = "$SCENARIO_FILTER" ] || continue
        export FAIL_AT
        export CASE_DIR="$TEST_TMP/$suite-$FAIL_AT"
        export CASE_LOG="$CASE_DIR/commands"
        mkdir -p "$CASE_DIR"
        : > "$CASE_LOG"
        expected_tests=$expected
        expected_failed=$expected
        expected_status=1
        runner_filter=""
        case "$FAIL_AT" in
            restore|restore_swap)
                # Exercise the real expected-error path without the unrelated
                # Security Group and ACM replacement assertions.
                runner_filter=ec2_vpc
                expected_tests=1
                expected_failed=1
                if [ "$FAIL_AT" = restore ]; then
                    expected_failed=0
                    expected_status=0
                fi
                ;;
        esac
        status=0
        bash "$runner_dir/run.sh" "$runner_filter" > "$CASE_DIR/output" 2>&1 || status=$?
        [ "$status" -eq "$expected_status" ] || fail "expected exit $expected_status, got $status"
        [ "$(grep -c '^attempt$' "$CASE_LOG")" -eq "$expected_tests" ] || \
            fail "did not attempt every test"
        grep -Eq "^Total: [0-9]+ passed, $expected_failed failed$" "$CASE_DIR/output" || \
            fail "missing summary or incorrect failure count"

        case "$FAIL_AT" in
            injection|registration) expected_destroy=0; expected_release=0 ;;
            init) expected_destroy=0; expected_release=$expected_tests ;;
            cleanup) expected_destroy=$((expected_tests * destroy_attempts)); expected_release=0 ;;
            *) expected_destroy=$((expected_tests * destroy_attempts)); expected_release=$expected_tests ;;
        esac
        actual_destroy=$(grep -c '^destroy$' "$CASE_LOG" || true)
        actual_release=$(grep -c '^release$' "$CASE_LOG" || true)
        [ "$actual_destroy" -eq "$expected_destroy" ] || \
            fail "expected $expected_destroy cleanup attempts, got $actual_destroy"
        [ "$actual_release" -eq "$expected_release" ] || \
            fail "expected $expected_release registry releases, got $actual_release"
        case "$FAIL_AT" in
            restore|restore_swap)
                expected_commands=$'attempt\ninit\napply\nplan\nswap1\nplan\nswap2\ndestroy\ndestroy\nrelease'
                [ "$(<"$CASE_LOG")" = "$expected_commands" ] ||
                    fail "expected step2 swap, expected-error plan, step1 restore, and cleanup in order"
                ;;
        esac
        echo "PASS: $suite continues and counts $FAIL_AT failures with cleanup"
    done
done
