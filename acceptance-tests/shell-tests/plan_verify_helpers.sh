#!/bin/bash
# Test plan verification and helper counters without real carina or AWS.

set -euo pipefail
unset AWS_PROFILE AWS_DEFAULT_PROFILE

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SHARED_DIR="$SCRIPT_DIR/../shared"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

WORK_DIR="$TEST_TMP/work dir"
CARINA_BIN="$TEST_TMP/carina-stub"
export STUB_ARGV_LOG="$TEST_TMP/argv.log"
mkdir -p "$WORK_DIR"
: > "$TEST_TMP/provider.wasm"

cat > "$CARINA_BIN" <<'STUB'
#!/bin/bash
set -euo pipefail

printf '%s\n' "$@" > "$STUB_ARGV_LOG"
if [ "${1:-}" != "plan" ]; then
    echo "unexpected stub invocation: $*" >&2
    exit 64
fi
echo "stub plan stdout (exit $STUB_PLAN_RC)"
echo "stub plan stderr (exit $STUB_PLAN_RC)" >&2
exit "$STUB_PLAN_RC"
STUB
chmod +x "$CARINA_BIN"

assert_equal() {
    local description="$1"
    local expected="$2"
    local actual="$3"

    if [ "$actual" != "$expected" ]; then
        echo "FAIL: $description" >&2
        echo "  expected: $expected" >&2
        echo "  actual:   $actual" >&2
        exit 1
    fi
}

assert_contains() {
    local description="$1"
    local actual="$2"
    local expected_fragment="$3"

    if [[ "$actual" != *"$expected_fragment"* ]]; then
        echo "FAIL: $description" >&2
        echo "  expected fragment: $expected_fragment" >&2
        echo "  actual:            $actual" >&2
        exit 1
    fi
}

assert_not_contains() {
    local description="$1"
    local actual="$2"
    local unexpected_fragment="$3"

    if [[ "$actual" == *"$unexpected_fragment"* ]]; then
        echo "FAIL: $description" >&2
        echo "  unexpected fragment: $unexpected_fragment" >&2
        echo "  actual:              $actual" >&2
        exit 1
    fi
}

source "$SHARED_DIR/_plan_verify.sh"

expected_argv=$(printf '%s\n' plan --detailed-exitcode "$WORK_DIR")
for stub_rc in 0 2 7; do
    export STUB_PLAN_RC="$stub_rc"
    case "$stub_rc" in
        0|2) expected_rc="$stub_rc" ;;
        *) expected_rc=1 ;;
    esac
    expected_output=$(printf 'stub plan stdout (exit %s)\nstub plan stderr (exit %s)' "$stub_rc" "$stub_rc")
    output="not captured"
    rc=0
    carina_plan_verify "$WORK_DIR" output || rc=$?
    assert_equal "plan exit $stub_rc is normalized" "$expected_rc" "$rc"
    assert_equal "plan exit $stub_rc captures stdout and stderr" "$expected_output" "$output"
    assert_equal "plan exit $stub_rc argv" "$expected_argv" "$(cat "$STUB_ARGV_LOG")"

    rc=0
    report=$(carina_plan_verify_report "$WORK_DIR" "plan-verify" 2>&1) || rc=$?
    if [ "$stub_rc" -eq 0 ]; then
        assert_equal "unchanged plan report succeeds" "0" "$rc"
        assert_contains "unchanged plan reports OK" "$report" "OK"
        assert_not_contains "unchanged plan has no failure" "$report" "FAIL"
    else
        assert_equal "plan exit $stub_rc report fails" "1" "$rc"
        assert_contains "plan exit $stub_rc reports FAIL" "$report" "FAIL"
        assert_not_contains "plan exit $stub_rc never reports OK" "$report" "OK"
        assert_contains "plan exit $stub_rc report includes output" "$report" "$expected_output"
        if [ "$stub_rc" -eq 2 ]; then
            assert_contains "changed plan explains failure" "$report" "Post-apply plan detected changes"
        fi
    fi
    assert_equal "plan exit $stub_rc report argv" "$expected_argv" "$(cat "$STUB_ARGV_LOG")"
    echo "PASS: plan verification and reporting for exit $stub_rc"
done

(
    CARINA_BIN="$TEST_TMP/carina-stub"
    SCRIPT_DIR="$TEST_TMP"
    _TEST_AWS_WASM="$TEST_TMP/provider.wasm"
    unset _TEST_AWSCC_WASM CARINA_TRUST_LOCAL_PROVIDER CARINA_ACCEPT_CREDENTIALS CARINA_ACCEPT_EGRESS
    source "$SHARED_DIR/_helpers.sh"
    trap - EXIT

    expected_failed=0
    for stub_rc in 0 2 7; do
        export STUB_PLAN_RC="$stub_rc"
        rc=0
        run_plan_verify_step "plan-verify" "$WORK_DIR" > "$TEST_TMP/step.out" 2>&1 || rc=$?
        if [ "$stub_rc" -ne 0 ]; then
            expected_failed=$((expected_failed + 1))
        fi
        assert_equal "plan step exit $stub_rc returns success" "0" "$rc"
        assert_equal "plan step exit $stub_rc counts passes" "1" "$TEST_PASSED"
        assert_equal "plan step exit $stub_rc counts failures" "$expected_failed" "$TEST_FAILED"
        assert_equal "plan step exit $stub_rc argv" "$expected_argv" "$(cat "$STUB_ARGV_LOG")"
        echo "PASS: run_plan_verify_step counters for exit $stub_rc"
    done
)

echo "PASS: plan verification helpers"
