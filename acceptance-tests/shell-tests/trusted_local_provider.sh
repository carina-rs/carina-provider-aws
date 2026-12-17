#!/bin/bash
# Test local-provider credential and egress consent setup without invoking carina or AWS.
#
# Usage:
#   bash acceptance-tests/shell-tests/trusted_local_provider.sh

set -euo pipefail
unset AWS_PROFILE AWS_DEFAULT_PROFILE

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
HELPERS_SH="$SCRIPT_DIR/../shared/_helpers.sh"
WORK_DIR="$(mktemp -d)"
WORK_DIR="$(cd "$WORK_DIR" && pwd -P)"

cleanup() {
    rm -rf "$WORK_DIR"
}
trap cleanup EXIT

mkdir -p "$WORK_DIR/providers" "$WORK_DIR/relative"
AWS_WASM="$WORK_DIR/providers/aws.wasm"
AWSCC_WASM="$WORK_DIR/providers/awscc.wasm"
RELATIVE_AWS_WASM="$WORK_DIR/relative/aws.wasm"
OPERATOR_WASM="$WORK_DIR/providers/operator.wasm"
COLON_AWS_WASM="$WORK_DIR/providers/aws:local.wasm"
COMMA_AWS_WASM="$WORK_DIR/providers/aws,local.wasm"
COLON_TARGET_DIR="$WORK_DIR/provider:target"
COMMA_TARGET_DIR="$WORK_DIR/provider,target"
COLON_LINK_DIR="$WORK_DIR/colon-link"
COMMA_LINK_DIR="$WORK_DIR/comma-link"
COLON_LINK_AWS_WASM="$COLON_LINK_DIR/aws.wasm"
COMMA_LINK_AWS_WASM="$COMMA_LINK_DIR/aws.wasm"
mkdir -p "$COLON_TARGET_DIR" "$COMMA_TARGET_DIR"
touch "$AWS_WASM" "$AWSCC_WASM" "$RELATIVE_AWS_WASM" "$OPERATOR_WASM" \
    "$COLON_AWS_WASM" "$COMMA_AWS_WASM" \
    "$COLON_TARGET_DIR/aws.wasm" "$COMMA_TARGET_DIR/aws.wasm"
ln -s "$COLON_TARGET_DIR" "$COLON_LINK_DIR"
ln -s "$COMMA_TARGET_DIR" "$COMMA_LINK_DIR"
MIXED_CRN="$WORK_DIR/mixed.crn"
printf '%s\n' 'provider aws {' '}' 'provider awscc {' '}' > "$MIXED_CRN"

read_exported_access() {
    local working_dir="$1"
    local aws_wasm="$2"
    local awscc_wasm="$3"
    local operator_credentials="$4"
    local operator_acceptance="$5"
    local config_file="${6:-}"
    local aws_block
    local awscc_block

    (
        cd "$working_dir"
        CARINA_BIN=/bin/true
        _TEST_AWS_WASM="$aws_wasm"
        if [ -n "$awscc_wasm" ]; then
            _TEST_AWSCC_WASM="$awscc_wasm"
        else
            unset _TEST_AWSCC_WASM
        fi
        unset CARINA_TRUST_LOCAL_PROVIDER CARINA_PREVIOUS_PROVIDER_WASM CARINA_PREVIOUS_AWSCC_WASM
        # Operator settings are consumed by the sourced provider environment.
        if [ -n "$operator_credentials" ]; then
            # shellcheck disable=SC2034
            CARINA_ACCEPT_CREDENTIALS="$operator_credentials"
        else
            unset CARINA_ACCEPT_CREDENTIALS
        fi
        if [ -n "$operator_acceptance" ]; then
            # shellcheck disable=SC2034
            CARINA_ACCEPT_EGRESS="$operator_acceptance"
        else
            unset CARINA_ACCEPT_EGRESS
        fi

        # shellcheck source=../shared/_helpers.sh
        source "$HELPERS_SH"

        if [ -n "$config_file" ]; then
            injected_dir=""
            inject_provider_source "$config_file" injected_dir
            grep -F "source = \"file://$_TEST_AWS_WASM\"" "$injected_dir/main.crn" >/dev/null
            grep -F "source = \"file://$_TEST_AWSCC_WASM\"" "$injected_dir/main.crn" >/dev/null
            aws_block=$(sed -n '/^provider aws {/,/^}/p' "$injected_dir/main.crn")
            if ! grep -Fq "  version = \"$PROVIDER_VERSION\"" <<< "$aws_block"; then
                echo "provider aws block did not receive the aws provider version" >&2
                return 1
            fi
            awscc_block=$(sed -n '/^provider awscc {/,/^}/p' "$injected_dir/main.crn")
            if grep -q '^  version = ' <<< "$awscc_block"; then
                echo "provider awscc block unexpectedly received the aws provider version" >&2
                return 1
            fi
            rm -rf "$injected_dir"
        fi

        [ -z "${CARINA_TRUST_LOCAL_PROVIDER:-}" ] || {
            echo "current providers must not receive legacy trust grants" >&2
            return 1
        }
        # A fresh process sees only exported variables, just like carina does.
        bash -c 'printf "%s\n%s\n" "$CARINA_ACCEPT_CREDENTIALS" "$CARINA_ACCEPT_EGRESS"'
    )
}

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

assert_rejected_provider_path() {
    local description="$1"
    local provider_path="$2"
    local expected_fragment="$3"
    local output=""
    local status=0

    output="$(read_exported_access "$WORK_DIR" "$provider_path" "" "" "" 2>&1)" || status=$?
    if [ "$status" -eq 0 ]; then
        echo "FAIL: $description unexpectedly succeeded" >&2
        exit 1
    fi
    if [[ "$output" != *"$expected_fragment"* ]]; then
        echo "FAIL: $description did not name the configured variable" >&2
        echo "  output: $output" >&2
        exit 1
    fi
}

actual="$(read_exported_access "$WORK_DIR" "$AWS_WASM" "" "" "")"
expected="file://$AWS_WASM"$'\n'"file://$AWS_WASM"
assert_equal "single provider" "$expected" "$actual"

actual="$(read_exported_access "$WORK_DIR" "$AWS_WASM" "$AWSCC_WASM" "" "" "$MIXED_CRN")"
expected="file://$AWS_WASM,file://$AWSCC_WASM"$'\n'"file://$AWS_WASM,file://$AWSCC_WASM"
assert_equal "two providers" "$expected" "$actual"

INJECTION_DIR="$WORK_DIR/upstream-source"
mkdir -p "$INJECTION_DIR"
cat > "$INJECTION_DIR/main.crn" <<'CRN'
provider aws {
  region = aws.Region.ap_northeast_1
}

let up = upstream_state {
  source = '../x'
}
CRN

(
    CARINA_BIN=true
    _TEST_AWS_WASM="$AWS_WASM"
    unset _TEST_AWSCC_WASM CARINA_ACCEPT_CREDENTIALS CARINA_ACCEPT_EGRESS
    # shellcheck source=../shared/_helpers.sh
    source "$HELPERS_SH"

    for attempt in 1 2; do
        prepare_work_dir "$INJECTION_DIR"
        aws_block=$(sed -n '/^provider aws {/,/^}/p' "$INJECTION_DIR/main.crn")
        assert_equal "upstream source: one injected source after prepare $attempt" "1" \
            "$(grep -c '^  source = "file://' "$INJECTION_DIR/main.crn" || true)"
        assert_equal "upstream source: injection is in aws block after prepare $attempt" "1" \
            "$(grep -c '^  source = "file://' <<< "$aws_block" || true)"
        assert_equal "upstream source is preserved after prepare $attempt" "1" \
            "$(grep -Fc "  source = '../x'" "$INJECTION_DIR/main.crn" || true)"
    done
)
echo "PASS: provider injection with upstream source remains idempotent"

actual="$(read_exported_access "$WORK_DIR" "relative/aws.wasm" "" "" "")"
expected="file://$RELATIVE_AWS_WASM"$'\n'"file://$RELATIVE_AWS_WASM"
assert_equal "relative provider path" "$expected" "$actual"

operator_credentials="file://$OPERATOR_WASM"
operator_acceptance="github.com/example/provider"
actual="$(read_exported_access "$WORK_DIR" "$AWS_WASM" "" "$operator_credentials" "$operator_acceptance")"
expected="$operator_credentials,file://$AWS_WASM"$'\n'"$operator_acceptance,file://$AWS_WASM"
assert_equal "operator preset" "$expected" "$actual"

missing_output=""
missing_status=0
missing_output="$(read_exported_access "$WORK_DIR" "providers/missing.wasm" "" "" "" 2>&1)" || missing_status=$?
if [ "$missing_status" -eq 0 ]; then
    echo "FAIL: missing provider path unexpectedly succeeded" >&2
    exit 1
fi
if [[ "$missing_output" != *"configured provider WASM does not exist (_TEST_AWS_WASM)"* ]]; then
    echo "FAIL: missing provider error was not clear" >&2
    echo "  output: $missing_output" >&2
    exit 1
fi

for provider_path in "$COLON_AWS_WASM" "$COLON_LINK_AWS_WASM"; do
    actual="$(read_exported_access "$WORK_DIR" "$provider_path" "" "" "")"
    canonical_path="$(cd "$(dirname "$provider_path")" && pwd -P)/$(basename "$provider_path")"
    expected="file://$canonical_path"$'\n'"file://$canonical_path"
    assert_equal "current provider path containing ':'" "$expected" "$actual"
done
assert_rejected_provider_path \
    "provider path containing ','" "$COMMA_AWS_WASM" \
    "ERROR: _TEST_AWS_WASM provider WASM path contains ',' and cannot be used in CARINA_ACCEPT_CREDENTIALS or CARINA_ACCEPT_EGRESS:"
assert_rejected_provider_path \
    "canonical symlink target containing ','" "$COMMA_LINK_AWS_WASM" \
    "ERROR: _TEST_AWS_WASM provider WASM path contains ',' and cannot be used in CARINA_ACCEPT_CREDENTIALS or CARINA_ACCEPT_EGRESS:"

echo "PASS: local provider credential and egress consent"
