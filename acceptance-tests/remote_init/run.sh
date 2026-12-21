#!/bin/bash
# Checks remote downloads, lock contents, --locked, local/global cache reuse,
# network-denied cache reuse where supported, checksum and signature pins,
# and candidate provider loading via validate.
# Downloads carina-provider-aws v0.15.0 from GitHub releases
# (github.com/carina-rs/carina-provider-aws) and the public registry
# (carina-rs/aws); no AWS profile, credentials, or AWS calls are used.
# The GitHub route requires explicit provider egress and credential consent.
#
# L1g/L1r validate the projects installed by G1/R1, loading the provider schema
# even with zero resources. Successful validation passes; a non-zero exit passes
# with an expected-mismatch NOTE only for the host's older-provider diagnostics.
# All other load failures fail, including providers newer than the host supports.
#
# Update the pin when the release asset disappears, carina refuses to install it,
# or an expected-mismatch NOTE appears and a provider for the candidate protocol
# has been released.
# Usage: CARINA_BIN=/path/to/carina ./run.sh [case-name-substring]
# Filtered cases also run prerequisite init or network-denied control cases,
# except the R1 registry/GitHub sha256 comparison skips with a reason if G1 is
# filtered out.
# Case functions and their helpers are reached through run_step's dynamic call.
# shellcheck disable=SC2329
set -u

PIN_VERSION="0.15.0"
GITHUB_SOURCE="github.com/carina-rs/carina-provider-aws"
REGISTRY_SOURCE="carina-rs/aws"
CARINA_RS_OWNER_ID="260157389" # carina-rs GitHub org id, as pinned by carina's provider trust

FILTER="${1:-}"
TESTS_RUN=0
TEST_PASSED=0
TEST_FAILED=0
TEST_SKIPPED=0
STEP_REASON=""
STEP_OUTPUT=""
STEP_NOTE=""
GITHUB_READY=false
GITHUB_ATTEMPTED=false
REGISTRY_READY=false
SANDBOX_CONTROL_PASSED=false
SHA_G=""
SHA_R=""
ARTIFACT_SHA=""
ZERO_SHA="$(printf '%064d' 0)"

pin_notice() {
    printf 'remote_init pins carina-provider-aws v%s (%s and %s). Update PIN_VERSION in acceptance-tests/remote_init/run.sh if the release asset disappears, carina refuses to install it, or an expected-mismatch NOTE appears and a provider for the candidate protocol has been released.\n' \
        "$PIN_VERSION" "$GITHUB_SOURCE" "$REGISTRY_SOURCE"
}

fatal() {
    printf 'ERROR: %s\n' "$1" >&2
    pin_notice >&2
    exit 1
}

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)" || exit 1
PROJECT_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)" || exit 1
# shellcheck source=acceptance-tests/remote_init/load_check.sh
source "$SCRIPT_DIR/load_check.sh"

# Match shared/_helpers.sh's worktree-aware sibling lookup without sourcing it.
resolve_sibling_base() {
    local git_common_dir
    git_common_dir="$(cd "$PROJECT_ROOT" && git rev-parse --git-common-dir)" || return 1
    git_common_dir="$(cd "$PROJECT_ROOT" && cd "$git_common_dir" && pwd)" || return 1
    dirname "$(dirname "$git_common_dir")"
}

if [ -z "${CARINA_BIN:-}" ]; then
    SIBLING_BASE="$(resolve_sibling_base)" || SIBLING_BASE=""
    if [ -n "$SIBLING_BASE" ] && [ -f "$SIBLING_BASE/carina/target/debug/carina" ]; then
        CARINA_BIN="$SIBLING_BASE/carina/target/debug/carina"
    elif command -v carina >/dev/null 2>&1; then
        CARINA_BIN="$(command -v carina)"
    else
        fatal "carina binary not found. Set CARINA_BIN or install carina."
    fi
fi

# Resolve commands and relative paths before changing to isolated project dirs.
CARINA_BIN="$(command -v "$CARINA_BIN")" || fatal "CARINA_BIN was not found."
if [ ! -x "$CARINA_BIN" ] || [ -d "$CARINA_BIN" ]; then
    fatal "CARINA_BIN is not an executable file: $CARINA_BIN"
fi
if [[ "$CARINA_BIN" != /* ]]; then
    CARINA_BIN="$(pwd)/$CARINA_BIN"
fi

root="$(mktemp -d "${TMPDIR:-/tmp}/carina-remote-init.XXXXXX")" || fatal "mktemp -d failed."
trap 'rm -rf "$root"' EXIT
mkdir -p "$root/tmp" "$root/logs" "$root/version-home" "$root/version-project" || \
    fatal "cannot create isolated directories."

H_G="$root/github-home"
P_G="$root/github-project"
LOCK_G="$root/github.lock"
H_R="$root/registry-home"
P_R="$root/registry-project"
LOCK_R="$root/registry.lock"

OS_NAME="$(uname -s)"
SANDBOX_AVAILABLE=false
SANDBOX_EXEC=""
if [ "$OS_NAME" = Darwin ] && command -v sandbox-exec >/dev/null 2>&1; then
    SANDBOX_EXEC="$(command -v sandbox-exec)"
    if [[ "$SANDBOX_EXEC" != /* ]]; then
        SANDBOX_EXEC="$(pwd)/$SANDBOX_EXEC"
    fi
    SANDBOX_AVAILABLE=true
fi
SANDBOX_SKIP_REASON="network-denied cache proof needs macOS sandbox-exec (not available on $OS_NAME)"

# Every carina invocation, including --version, uses this isolated environment.
# --offline, --accept-egress=SOURCE, and --accept-credentials=SOURCE are suite options;
# carina receives args after --.
carina_run() {
    local home="$1" workdir="$2" outfile="$3"
    local -a runner=("$CARINA_BIN")
    local -a carina_env=(PATH="/usr/bin:/bin:/usr/sbin:/sbin" HOME="$home" TMPDIR="$root/tmp")
    shift 3
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --offline)
                runner=("$SANDBOX_EXEC" -p '(version 1)(allow default)(deny network-outbound (remote ip))' "$CARINA_BIN")
                ;;
            --accept-egress=*)
                carina_env+=("CARINA_ACCEPT_EGRESS=${1#*=}")
                ;;
            --accept-credentials=*)
                carina_env+=("CARINA_ACCEPT_CREDENTIALS=${1#*=}")
                ;;
            *) break ;;
        esac
        shift
    done
    if [ "${1:-}" != -- ]; then
        printf 'carina_run requires -- before carina arguments\n' >"$outfile"
        return 2
    fi
    shift
    (cd "$workdir" && env -i "${carina_env[@]}" "${runner[@]}" "$@" </dev/null >"$outfile" 2>&1)
}

printf 'remote_init acceptance tests\n%s --version\n' "$CARINA_BIN"
if ! carina_run "$root/version-home" "$root/version-project" "$root/logs/version.out" -- --version; then
    sed 's/^/    /' "$root/logs/version.out"
    fatal "carina --version failed."
fi
cat "$root/logs/version.out"
printf '\n'

fail() {
    STEP_REASON="$1"
    return 1
}

skip() {
    STEP_REASON="$1"
    return 2
}

run_step() {
    local name="$1" body="$2" status=0
    TESTS_RUN=$((TESTS_RUN + 1))
    STEP_REASON=""
    STEP_NOTE=""
    STEP_OUTPUT="$root/logs/$body.out"
    : >"$STEP_OUTPUT"
    "$body" || status=$?
    case "$status" in
        0)
            printf '  %-60s  PASS\n' "$name"
            if [ -n "$STEP_NOTE" ]; then
                printf '    NOTE: %s\n' "$STEP_NOTE"
            fi
            TEST_PASSED=$((TEST_PASSED + 1))
            ;;
        2)
            printf '  %-60s  SKIP (%s)\n' "$name" "$STEP_REASON"
            TEST_SKIPPED=$((TEST_SKIPPED + 1))
            ;;
        *)
            printf '  %-60s  FAIL\n' "$name"
            printf '    Reason: %s\n' "${STEP_REASON:-step exited with status $status}"
            if [ -s "$STEP_OUTPUT" ]; then
                sed 's/^/    /' "$STEP_OUTPUT"
            else
                printf '    (no carina output)\n'
            fi
            TEST_FAILED=$((TEST_FAILED + 1))
            ;;
    esac
    STEP_NOTE=""
}

selected() {
    [[ "$1" == *"$FILTER"* ]]
}

selected_any() {
    local name
    for name in "$@"; do
        if selected "$name"; then
            return 0
        fi
    done
    return 1
}

run_selected() {
    if selected "$1"; then
        run_step "$1" "$2"
    fi
}

run_prerequisite() {
    local name="$1"
    if ! selected "$name"; then
        name="$name (prerequisite)"
    fi
    run_step "$name" "$2"
}

make_fixture() {
    local home="$1" project="$2" source="$3"
    mkdir -p "$home" "$project" || return 1
    cat >"$project/providers.crn" <<EOF
provider aws {
  source  = '$source'
  version = '=$PIN_VERSION'
  region  = aws.Region.ap_northeast_1
}
EOF
}

file_sha256() {
    local result
    if command -v shasum >/dev/null 2>&1; then
        result="$(shasum -a 256 "$1")" || return 1
    else
        result="$(sha256sum "$1")" || return 1
    fi
    printf '%s\n' "${result%% *}"
}

lock_line() {
    grep -Fxq -- "$2" "$1" || { fail "lock is missing exact line: $2"; return 1; }
}

lock_table() {
    awk -v header="$2" '
        in_table && /^\[/ { exit }
        $0 == header { in_table = 1; next }
        in_table { print }
    ' "$1"
}

check_lock() {
    local lock="$1" source="$2" mode="$3" consent="$4" credentials_consent="$5" line count
    local egress_table credentials_table attributes_table
    [ -f "$lock" ] || { fail "carina-providers.lock is missing"; return 1; }
    count="$(grep -Fxc '[[provider]]' "$lock")"
    [ "$count" = 1 ] || { fail "expected exactly one [[provider]] table, found $count"; return 1; }
    # Deliberately do not assert the top-level lock format version.
    for line in 'name = "aws"' "source = \"$source\"" "mode = \"$mode\"" \
        "version = \"$PIN_VERSION\"" "constraint = \"=$PIN_VERSION\""; do
        lock_line "$lock" "$line" || return 1
    done
    grep -Fxq '[provider.egress]' "$lock" || \
        { fail "lock [provider.egress] table is missing"; return 1; }
    egress_table="$(lock_table "$lock" '[provider.egress]')"
    count="$(printf '%s\n' "$egress_table" | grep -Fxc "consent = \"$consent\"")"
    [ "$count" = 1 ] || \
        { fail "lock [provider.egress] must contain exactly one consent = \"$consent\" line"; return 1; }
    grep -Fxq '[provider.credentials]' "$lock" || \
        { fail "lock [provider.credentials] table is missing"; return 1; }
    credentials_table="$(lock_table "$lock" '[provider.credentials]')"
    count="$(printf '%s\n' "$credentials_table" | grep -Fxc "consent = \"$credentials_consent\"")"
    [ "$count" = 1 ] || \
        { fail "lock [provider.credentials] must contain exactly one consent = \"$credentials_consent\" line"; return 1; }
    lock_line "$lock" '[provider.credentials.attributes]' || return 1
    attributes_table="$(lock_table "$lock" '[provider.credentials.attributes]' | awk 'NF')"
    [ "$attributes_table" = 'access_key_id = ["AWS_ACCESS_KEY_ID"]
secret_access_key = ["AWS_SECRET_ACCESS_KEY"]
session_token = ["AWS_SESSION_TOKEN"]' ] || \
        { fail "lock [provider.credentials.attributes] must contain exactly the three AWS credential attribute lines"; return 1; }
    grep -Eq '^sha256 = "[0-9a-f]{64}"$' "$lock" || \
        { fail "lock has no lowercase 64-digit sha256 line"; return 1; }
}

check_artifact_sha() {
    local lock="$1" wasm="$2"
    [ -f "$wasm" ] || { fail "provider WASM is missing: $wasm"; return 1; }
    ARTIFACT_SHA="$(file_sha256 "$wasm")" || { fail "could not hash $wasm"; return 1; }
    lock_line "$lock" "sha256 = \"$ARTIFACT_SHA\""
}

output_contains() {
    grep -Fq -- "$1" "$STEP_OUTPUT" || { fail "output is missing: $1"; return 1; }
}

no_download() {
    if grep -Fq 'Downloading' "$STEP_OUTPUT"; then
        fail "output contains an unexpected Downloading line"
        return 1
    fi
}

same_lock() {
    cmp -s "$1" "$2" || { fail "lock differs from the saved original"; return 1; }
}

need_github() {
    [ "$GITHUB_READY" = true ] || { skip "requires successful G1 init downloads"; return 2; }
}

need_registry() {
    [ "$REGISTRY_READY" = true ] || { skip "requires successful R1 init downloads"; return 2; }
}

check_candidate_load() {
    local load_home="$1" load_project="$2" status=0
    carina_run "$load_home" "$load_project" "$STEP_OUTPUT" -- validate || status=$?
    case "$(classify_load_result "$status" "$STEP_OUTPUT")" in
        loaded) ;;
        expected_mismatch)
            STEP_NOTE="expected mismatch: pinned carina-provider-aws v$PIN_VERSION predates the candidate carina's minimum provider protocol; update PIN_VERSION after a provider built for the candidate protocol is released."
            ;;
        *)
            fail "validate exited with status $status without an expected older-provider mismatch"
            return 1
            ;;
    esac
}

case_l1g() {
    need_github || return 2
    check_candidate_load "$H_G" "$P_G"
}

case_l1r() {
    need_registry || return 2
    check_candidate_load "$H_R" "$P_R"
}

need_sandbox() {
    [ "$SANDBOX_AVAILABLE" = true ] || { skip "$SANDBOX_SKIP_REASON"; return 2; }
}

need_control() {
    need_sandbox || return 2
    [ "$SANDBOX_CONTROL_PASSED" = true ] || { skip "G3b did not prove that the sandbox blocks the network"; return 2; }
}

# Only installs without a lock pass consent; later cases prove lock-recorded consent is reused.
case_g1() {
    GITHUB_ATTEMPTED=true
    make_fixture "$H_G" "$P_G" "$GITHUB_SOURCE" || { fail "cannot prepare GitHub fixture"; return 1; }
    carina_run "$H_G" "$P_G" "$STEP_OUTPUT" --accept-egress="$GITHUB_SOURCE" --accept-credentials="$GITHUB_SOURCE" -- init || { fail "init exited non-zero"; return 1; }
    output_contains "Downloading WASM provider 'aws' from GitHub carina-rs/carina-provider-aws tag 'v$PIN_VERSION'" || return 1
    check_lock "$P_G/carina-providers.lock" "$GITHUB_SOURCE" release explicit explicit || return 1
    lock_line "$P_G/carina-providers.lock" "tag = \"v$PIN_VERSION\"" || return 1
    grep -Eq '^asset_id = [1-9][0-9]*$' "$P_G/carina-providers.lock" || \
        { fail "lock has no positive release asset_id"; return 1; }
    check_artifact_sha "$P_G/carina-providers.lock" \
        "$P_G/.carina/providers/$GITHUB_SOURCE/$PIN_VERSION/carina-provider-aws.wasm" || return 1
    SHA_G="$ARTIFACT_SHA"
    cp "$P_G/carina-providers.lock" "$LOCK_G" || { fail "cannot save GitHub lock"; return 1; }
    GITHUB_READY=true
}

case_g2() {
    need_github || return 2
    carina_run "$H_G" "$P_G" "$STEP_OUTPUT" -- init --locked || { fail "init --locked exited non-zero"; return 1; }
    no_download || return 1
    same_lock "$P_G/carina-providers.lock" "$LOCK_G"
}

case_g3a() {
    need_github || return 2
    carina_run "$H_G" "$P_G" "$STEP_OUTPUT" -- init || { fail "second init exited non-zero"; return 1; }
    no_download || return 1
    same_lock "$P_G/carina-providers.lock" "$LOCK_G" || return 1
    check_artifact_sha "$P_G/carina-providers.lock" \
        "$P_G/.carina/providers/$GITHUB_SOURCE/$PIN_VERSION/carina-provider-aws.wasm" || return 1
    [ "$ARTIFACT_SHA" = "$SHA_G" ] || { fail "cached WASM checksum changed"; return 1; }
}

case_g3b() {
    need_sandbox || return 2
    local home="$root/control-home" project="$root/control-project" status=0
    make_fixture "$home" "$project" "$GITHUB_SOURCE" || { fail "cannot prepare sandbox control"; return 1; }
    carina_run "$home" "$project" "$STEP_OUTPUT" --offline --accept-egress="$GITHUB_SOURCE" --accept-credentials="$GITHUB_SOURCE" -- init || status=$?
    if grep -Fq 'sandbox_apply:' "$STEP_OUTPUT"; then
        fail "sandbox-exec could not apply its profile (already inside a sandbox?); the network-denied cache proof cannot run"
        return 1
    fi
    if [ "$status" -eq 0 ]; then
        fail "sandbox did not block the network; the cache proof is void"
        return 1
    fi
    if ! grep -Fq 'request to api.github.com failed' "$STEP_OUTPUT"; then
        fail "control failed for a reason other than a blocked network; the cache proof is void"
        return 1
    fi
    SANDBOX_CONTROL_PASSED=true
}

case_g3c() {
    need_control || return 2
    need_github || return 2
    carina_run "$H_G" "$P_G" "$STEP_OUTPUT" --offline -- init || { fail "network-denied local-cache init exited non-zero"; return 1; }
    same_lock "$P_G/carina-providers.lock" "$LOCK_G"
}

case_g3d() {
    need_control || return 2
    need_github || return 2
    local project="$root/global-cache-project"
    mkdir -p "$project" || { fail "cannot prepare global-cache project"; return 1; }
    cp "$P_G/providers.crn" "$project/providers.crn" || { fail "cannot copy global-cache config"; return 1; }
    cp "$LOCK_G" "$project/carina-providers.lock" || { fail "cannot copy global-cache lock"; return 1; }
    carina_run "$H_G" "$project" "$STEP_OUTPUT" --offline -- init || { fail "network-denied global-cache init exited non-zero"; return 1; }
    output_contains 'from global cache'
}

case_g4() {
    need_github || return 2
    local home="$root/checksum-home" project="$root/checksum-project" wasm_files
    make_fixture "$home" "$project" "$GITHUB_SOURCE" || { fail "cannot prepare checksum fixture"; return 1; }
    sed "s/^sha256 = \".*\"$/sha256 = \"$ZERO_SHA\"/" "$LOCK_G" >"$project/carina-providers.lock" || \
        { fail "cannot replace checksum lock pin"; return 1; }
    lock_line "$project/carina-providers.lock" "sha256 = \"$ZERO_SHA\"" || return 1
    if carina_run "$home" "$project" "$STEP_OUTPUT" -- init --locked; then
        fail "init --locked accepted an incorrect checksum pin"
        return 1
    fi
    output_contains 'does not match the sha256 pinned in carina-providers.lock' || return 1
    wasm_files="$(find "$project" "$home" -name '*.wasm' -print)" || { fail "cannot inspect rejected download directories"; return 1; }
    [ -z "$wasm_files" ] || { fail "checksum rejection left WASM files: $wasm_files"; return 1; }
    lock_line "$project/carina-providers.lock" "sha256 = \"$ZERO_SHA\""
}

case_r1() {
    make_fixture "$H_R" "$P_R" "$REGISTRY_SOURCE" || { fail "cannot prepare registry fixture"; return 1; }
    carina_run "$H_R" "$P_R" "$STEP_OUTPUT" -- init || { fail "registry init exited non-zero"; return 1; }
    check_lock "$P_R/carina-providers.lock" "$REGISTRY_SOURCE" version carina-rs-signed carina-rs-signed || return 1
    local line
    for line in 'signature_state = "required_current"' \
        'source_oidc_issuer = "https://token.actions.githubusercontent.com"' \
        "source_repository_owner_id = \"$CARINA_RS_OWNER_ID\"" \
        'stable_workflow = "https://github.com/carina-rs/carina-provider-aws/.github/workflows/release.yml"'; do
        lock_line "$P_R/carina-providers.lock" "$line" || return 1
    done
    check_artifact_sha "$P_R/carina-providers.lock" \
        "$P_R/.carina/providers/$REGISTRY_SOURCE/$PIN_VERSION/aws.wasm" || return 1
    SHA_R="$ARTIFACT_SHA"
    cp "$P_R/carina-providers.lock" "$LOCK_R" || { fail "cannot save registry lock"; return 1; }
    REGISTRY_READY=true
}

case_r1_compare() {
    need_registry || return 2
    if [ "$GITHUB_ATTEMPTED" != true ]; then
        skip "G1 was filtered out; no GitHub checksum is available for comparison"
        return 2
    fi
    need_github || return 2
    STEP_OUTPUT="$root/logs/case_r1.out"
    [ "$SHA_R" = "$SHA_G" ] || { fail "registry and GitHub artifact sha256 values differ"; return 1; }
}

case_r2() {
    need_registry || return 2
    carina_run "$H_R" "$P_R" "$STEP_OUTPUT" -- init --locked || { fail "registry init --locked exited non-zero"; return 1; }
    same_lock "$P_R/carina-providers.lock" "$LOCK_R"
}

case_r3() {
    need_registry || return 2
    local project="$root/signature-project"
    cp -R "$P_R" "$project" || { fail "cannot copy registry project including .carina"; return 1; }
    sed 's/^source_repository_owner_id = ".*"$/source_repository_owner_id = "1"/' \
        "$project/carina-providers.lock" >"$root/signature.lock" || { fail "cannot replace signature lock pin"; return 1; }
    mv "$root/signature.lock" "$project/carina-providers.lock" || { fail "cannot install signature lock fixture"; return 1; }
    lock_line "$project/carina-providers.lock" 'source_repository_owner_id = "1"' || return 1
    if carina_run "$H_R" "$project" "$STEP_OUTPUT" -- init --locked; then
        fail "init --locked accepted an incorrect signature owner pin"
        return 1
    fi
    output_contains 'certificate source differs from the lock pin' || return 1
    output_contains 'signature verification has no override'
}

G1='G1 init downloads from GitHub'
L1G='L1g candidate loads GitHub-installed provider'
G2='G2 init --locked'
G3A='G3a second init uses cache'
G3B='G3b network-denied control'
G3C='G3c network-denied local cache'
G3D='G3d network-denied global cache'
G4='G4 checksum pin rejects mismatch'
R1='R1 init downloads from registry'
L1R='L1r candidate loads registry-installed provider'
R1_COMPARE='R1 registry and GitHub sha256 match'
R2='R2 init --locked'
R3='R3 signature pin rejects wrong owner'

if selected_any "$G1" "$L1G" "$G2" "$G3A" "$G4" ||
    { [ "$SANDBOX_AVAILABLE" = true ] && selected_any "$G3C" "$G3D"; }; then
    run_prerequisite "$G1" case_g1
fi
run_selected "$L1G" case_l1g
run_selected "$G2" case_g2
run_selected "$G3A" case_g3a
if selected "$G3B" || { [ "$SANDBOX_AVAILABLE" = true ] && selected_any "$G3C" "$G3D"; }; then
    run_prerequisite "$G3B" case_g3b
fi
run_selected "$G3C" case_g3c
run_selected "$G3D" case_g3d
run_selected "$G4" case_g4

if selected_any "$R1" "$L1R" "$R1_COMPARE" "$R2" "$R3"; then
    run_prerequisite "$R1" case_r1
    run_step "$R1_COMPARE" case_r1_compare
fi
run_selected "$L1R" case_l1r
run_selected "$R2" case_r2
run_selected "$R3" case_r3

printf '\nTests run: %s, %s passed, %s failed, %s skipped\n' \
    "$TESTS_RUN" "$TEST_PASSED" "$TEST_FAILED" "$TEST_SKIPPED"
if [ "$TESTS_RUN" -eq 0 ]; then
    printf "ERROR: no test cases matched filter '%s'\n" "$FILTER" >&2
    exit 1
fi
if [ "$TEST_FAILED" -gt 0 ]; then
    pin_notice
    exit 1
fi
exit 0
