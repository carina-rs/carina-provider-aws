#!/bin/bash
# Test deep-cleanup Route53 selection and record removal without real AWS calls.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
RUNNER_SH="$SCRIPT_DIR/../run-tests.sh"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

fail() { echo "FAIL: $*" >&2; exit 1; }
assert_equal() {
    [ "$2" = "$3" ] || fail "$1: expected '$2', got '$3'"
}
assert_contains() {
    [[ "$2" == *"$3"* ]] || fail "$1: missing '$3' in '$2'"
}
assert_not_contains() {
    [[ "$2" != *"$3"* ]] || fail "$1: unexpected '$3' in '$2'"
}

source "$SCRIPT_DIR/../shared/_account_creds.sh"
# Extract only these definitions; the runner itself must never be sourced.
eval "$(sed -n '/^ROUTE53_TEST_ZONE_NAMES=(/,/^)/p' "$RUNNER_SH")"
eval "$(sed -n '/^delete_route53_test_zones() {$/,/^}$/p' "$RUNNER_SH")"

export AWS_LOG="$TEST_TMP/aws.log"
export STUB_CBD_CHANGE_BATCH='{"Changes": [{"Action": "DELETE", "ResourceRecordSet": {"Name": "_validation.carina-acc-test-cbd-acm.carina-rs-test.com.", "Type": "CNAME", "TTL": 60, "ResourceRecords": [{"Value": "_validation.acm-validations.aws."}]}}]}'
export STUB_FAIL_CBD_DELETE=0

cat > "$TEST_TMP/aws" <<'STUB'
#!/bin/bash
set -euo pipefail

# Shell quoting keeps every invocation on one line, even for multiline JSON.
printf '%q ' "$@" >> "$AWS_LOG"
printf '\n' >> "$AWS_LOG"
if [ "${1:-} ${2:-}" = 'configure export-credentials' ]; then
    [ "$*" = 'configure export-credentials --profile carina-test-009 --format env' ] || exit 64
    printf '%s\n' 'export AWS_ACCESS_KEY_ID=ASIAFAKEFAKEFAKEFAKE' \
        'export AWS_SECRET_ACCESS_KEY=FAKESECRETVALUE0123456789' \
        'export AWS_SESSION_TOKEN=FAKESESSIONTOKEN'
    exit 0
fi
[ -z "${AWS_PROFILE+x}${AWS_DEFAULT_PROFILE+x}" ] || exit 64
[ "${AWS_ACCESS_KEY_ID:-}" = ASIAFAKEFAKEFAKEFAKE ] || exit 64
[ "${AWS_SECRET_ACCESS_KEY:-}" = FAKESECRETVALUE0123456789 ] || exit 64
[ "${AWS_SESSION_TOKEN:-}" = FAKESESSIONTOKEN ] || exit 64
[ "${1:-}" = route53 ] || exit 65
operation="$2"
shift 2

dns_name="" zone_id="" query="" output="" change_batch=""
while [ "$#" -gt 0 ]; do
    case "$1" in
        --dns-name) dns_name="$2" ;;
        --hosted-zone-id|--id) zone_id="$2" ;;
        --query) query="$2" ;;
        --output) output="$2" ;;
        --change-batch) change_batch="$2" ;;
        *) echo "Unexpected fake aws argument: $1" >&2; exit 66 ;;
    esac
    shift 2
done

case "$operation" in
    list-hosted-zones-by-name)
        [ "$query" = "HostedZones[?Name=='$dns_name'].Id" ] || exit 67
        [ "$output" = text ] || exit 68
        # Emulate the exact-name query over all three hosted zones.
        case "$dns_name" in
            carina-acc-test-record-set.carina-rs-test.com.) echo /hostedzone/ZREC ;;
            carina-acc-test-cbd-acm.carina-rs-test.com.) echo /hostedzone/ZCBD ;;
            carina-acc-test-other.carina-rs-test.com.) echo /hostedzone/ZOTHER ;;
        esac
        ;;
    list-resource-record-sets)
        [ "$query" = "{Changes: ResourceRecordSets[?Type!='SOA' && Type!='NS'].{Action: 'DELETE', ResourceRecordSet: @}}" ] || exit 69
        [ "$output" = json ] || exit 70
        case "$zone_id" in
            /hostedzone/ZCBD) echo "$STUB_CBD_CHANGE_BATCH" ;;
            /hostedzone/ZREC) echo '{"Changes": []}' ;;
            *) exit 71 ;;
        esac
        ;;
    change-resource-record-sets)
        [ "$zone_id" = /hostedzone/ZCBD ] || exit 72
        [ "$change_batch" = "$STUB_CBD_CHANGE_BATCH" ] || exit 73
        echo '{"ChangeInfo": {"Status": "PENDING"}}'
        ;;
    delete-hosted-zone)
        if [ "$zone_id" = /hostedzone/ZCBD ] && [ "$STUB_FAIL_CBD_DELETE" = 1 ]; then
            exit 74
        fi
        echo '{"ChangeInfo": {"Status": "PENDING"}}'
        ;;
    *) echo "Unexpected fake aws operation: $operation" >&2; exit 75 ;;
esac
STUB
chmod +x "$TEST_TMP/aws"
export PATH="$TEST_TMP:$PATH"

: > "$AWS_LOG"
found=0
delete_route53_test_zones carina-test-009 > "$TEST_TMP/output"
found=$((found + ROUTE53_TEST_ZONES_FOUND))
aws_calls="$(<"$AWS_LOG")"

assert_contains "record-set zone is deleted" "$aws_calls" \
    'route53 delete-hosted-zone --id /hostedzone/ZREC '
assert_contains "cbd-acm zone is deleted" "$aws_calls" \
    'route53 delete-hosted-zone --id /hostedzone/ZCBD '
assert_equal "only two zones are deleted" 2 \
    "$(grep -c '^route53 delete-hosted-zone ' "$AWS_LOG" || true)"
assert_not_contains "unrelated zone is never touched" "$aws_calls" /hostedzone/ZOTHER
assert_not_contains "unrelated zone is never selected" "$aws_calls" \
    carina-acc-test-other.carina-rs-test.com.
assert_equal "only one record change batch is submitted" 1 \
    "$(grep -c '^route53 change-resource-record-sets ' "$AWS_LOG" || true)"
expected_change_call=$(printf '%q ' route53 change-resource-record-sets \
    --hosted-zone-id /hostedzone/ZCBD --change-batch "$STUB_CBD_CHANGE_BATCH")
assert_contains "only cbd-acm records are removed with the returned JSON batch" \
    "$aws_calls" "$expected_change_call"
assert_equal "matched-zone count" 2 "$ROUTE53_TEST_ZONES_FOUND"
assert_equal "matched zones are added to found" 2 "$found"

expected_output=$(cat <<'OUTPUT'
  Matched Route53 hosted zone /hostedzone/ZREC (carina-acc-test-record-set.carina-rs-test.com.)
  Deleted Route53 hosted zone /hostedzone/ZREC (carina-acc-test-record-set.carina-rs-test.com.)
  Matched Route53 hosted zone /hostedzone/ZCBD (carina-acc-test-cbd-acm.carina-rs-test.com.)
  Deleted Route53 hosted zone /hostedzone/ZCBD (carina-acc-test-cbd-acm.carina-rs-test.com.)
OUTPUT
)
assert_equal "stdout contains only match and deletion progress" \
    "$expected_output" "$(<"$TEST_TMP/output")"
echo "PASS: exact Route53 fixture selection, record removal, and found count"

: > "$AWS_LOG"
export STUB_FAIL_CBD_DELETE=1
found=7
# Invoke directly under errexit so a deletion failure must be handled inside.
delete_route53_test_zones carina-test-009 > "$TEST_TMP/output"
found=$((found + ROUTE53_TEST_ZONES_FOUND))
output="$(<"$TEST_TMP/output")"
assert_contains "failed cbd-acm deletion is reported" "$output" \
    '  FAILED to delete Route53 hosted zone /hostedzone/ZCBD (carina-acc-test-cbd-acm.carina-rs-test.com.)'
assert_not_contains "failed cbd-acm deletion is never reported as successful" "$output" \
    '  Deleted Route53 hosted zone /hostedzone/ZCBD '
assert_contains "record-set deletion still succeeds" "$output" \
    '  Deleted Route53 hosted zone /hostedzone/ZREC (carina-acc-test-record-set.carina-rs-test.com.)'
assert_equal "matched-zone count resets on each call" 2 "$ROUTE53_TEST_ZONES_FOUND"
assert_equal "failed deletions still count matched zones" 9 "$found"
echo "PASS: Route53 deletion failure is reported without aborting cleanup"

echo "PASS: deep-cleanup Route53 zone selection"
