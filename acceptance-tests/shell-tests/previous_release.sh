#!/bin/bash
# Offline previous-release tests. Git history exists only in temporary repos;
# worktree/submodule operations and every build are stubbed, never performed.

set -euo pipefail
unset AWS_PROFILE AWS_DEFAULT_PROFILE

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
TEST_TMP=$(mktemp -d)
TEST_TMP=$(cd "$TEST_TMP" && pwd -P)
trap 'rm -rf "$TEST_TMP"' EXIT
source "$SCRIPT_DIR/../shared/_previous_release.sh"

REAL_GIT=$(command -v git)
export REAL_GIT
export GIT_CONFIG_NOSYSTEM=1 GIT_CONFIG_GLOBAL=/dev/null GIT_TERMINAL_PROMPT=0
export CARINA_REPO="$TEST_TMP/carina" PROVIDER_REPO="$TEST_TMP/provider"
export BUILD_LOG="$TEST_TMP/build.log" GIT_LOG="$TEST_TMP/git.log" CANDIDATE_LOG="$TEST_TMP/candidate.log"
export PREVIOUS_AWS_LOG="$TEST_TMP/aws.log"
export CARINA_BIN="$TEST_TMP/candidate-carina"
export CARINA_PREVIOUS_TARGET_ROOT="$TEST_TMP/targets"
export CARINA_PREVIOUS_NO_FETCH=1
PREBUILT_BIN="$TEST_TMP/previous-carina"
PREBUILT_WASM="$TEST_TMP/previous.wasm"
CANDIDATE_WASM="$TEST_TMP/candidate.wasm"
PREBUILT_AWSCC_WASM="$TEST_TMP/previous-awscc.wasm"
CANDIDATE_AWSCC_WASM="$TEST_TMP/candidate-awscc.wasm"
mkdir -p "$CARINA_REPO" "$PROVIDER_REPO" "$TEST_TMP/bin"
touch "$BUILD_LOG" "$GIT_LOG" "$CANDIDATE_LOG" "$PREBUILT_WASM" "$CANDIDATE_WASM" \
    "$PREBUILT_AWSCC_WASM" "$CANDIDATE_AWSCC_WASM"

fail() { echo "FAIL: $*" >&2; exit 1; }
assert_equal() { [ "$2" = "$3" ] || fail "$1: expected '$2', got '$3'"; }
assert_contains() { [[ "$2" == *"$3"* ]] || fail "$1: missing '$3' in '$2'"; }
assert_fails() {
    local fragment="$1" output status=0
    shift
    output=$("$@" 2>&1) || status=$?
    [ "$status" -ne 0 ] || fail "unexpected success (expected $fragment): $output"
    assert_contains "error message" "$output" "$fragment"
    [[ "$output" != *"Previous release:"* ]] || fail "reported a fallback after failure: $output"
}

fixture_commit() {
    "$REAL_GIT" -C "$1" add -A
    "$REAL_GIT" -C "$1" -c user.name=Fixture -c user.email=fixture@example.invalid \
        -c commit.gpgsign=false -c core.hooksPath=/dev/null commit -qm "$2"
}
fixture_protocol() {
    mkdir -p "$CARINA_REPO/carina-provider-protocol/src"
    cat > "$CARINA_REPO/carina-provider-protocol/src/lib.rs" <<RUST
pub const PROTOCOL_VERSION: u32 = $1;
pub const MIN_SUPPORTED_PROTOCOL_VERSION: u32 = ${2:-PROTOCOL_VERSION};
RUST
}
fixture_linked_worktree() {
    local repository="$1" worktree_path="$2"
    local git_dir="$repository/.git/worktrees/$(basename "$worktree_path")"
    # Supply real linked-worktree metadata without performing a checkout.
    mkdir -p "$git_dir" "$worktree_path"
    printf 'gitdir: %s\n' "$git_dir" > "$worktree_path/.git"
    printf '../..\n' > "$git_dir/commondir"
    printf '%s\n' "$worktree_path/.git" > "$git_dir/gitdir"
    "$REAL_GIT" -C "$repository" rev-parse HEAD > "$git_dir/HEAD"
}
"$REAL_GIT" -C "$CARINA_REPO" init -q
fixture_protocol 28
for tag in v0.17.0 v0.18.0 v0.19.0-rc.1 v0.19.0; do
    printf '# %s\n' "$tag" > "$CARINA_REPO/Cargo.toml"
    fixture_commit "$CARINA_REPO" "$tag"
    "$REAL_GIT" -C "$CARINA_REPO" tag "$tag"
done
CARINA_17=$("$REAL_GIT" -C "$CARINA_REPO" rev-parse v0.17.0)
CARINA_18=$("$REAL_GIT" -C "$CARINA_REPO" rev-parse v0.18.0)
CARINA_19=$("$REAL_GIT" -C "$CARINA_REPO" rev-parse v0.19.0)
printf '# v0.20.0-rc.1\n' > "$CARINA_REPO/Cargo.toml"
fixture_commit "$CARINA_REPO" v0.20.0-rc.1
"$REAL_GIT" -C "$CARINA_REPO" tag v0.20.0-rc.1
printf '# main after v0.19.0\n' > "$CARINA_REPO/Cargo.toml"
fixture_commit "$CARINA_REPO" main
CARINA_AFTER_19=$("$REAL_GIT" -C "$CARINA_REPO" rev-parse HEAD)
fixture_protocol 29
fixture_commit "$CARINA_REPO" protocol-29-candidate
CARINA_BUMPED=$("$REAL_GIT" -C "$CARINA_REPO" rev-parse HEAD)
fixture_protocol 27
fixture_commit "$CARINA_REPO" protocol-27-provider
CARINA_PROTOCOL_27=$("$REAL_GIT" -C "$CARINA_REPO" rev-parse HEAD)
fixture_protocol 28 27
fixture_commit "$CARINA_REPO" literal-minimum
"$REAL_GIT" -C "$CARINA_REPO" tag v0.19.1
fixture_protocol 28 'PROTOCOL_VERSION - 1'
fixture_commit "$CARINA_REPO" expression-minimum
"$REAL_GIT" -C "$CARINA_REPO" tag v0.19.2
printf '# future stable release\n' > "$CARINA_REPO/Cargo.toml"
fixture_protocol 29
fixture_commit "$CARINA_REPO" v0.20.0
"$REAL_GIT" -C "$CARINA_REPO" tag v0.20.0
CARINA_20=$("$REAL_GIT" -C "$CARINA_REPO" rev-parse HEAD)
export CARINA_17 CARINA_19 CARINA_AFTER_19 CARINA_BUMPED
"$REAL_GIT" -C "$PROVIDER_REPO" init -q
for version in 0.10.0 0.13.0 0.14.0 0.15.0 0.99.0 0.100.0; do
    case "$version" in
        0.10.0) pin="$CARINA_17" ;;
        0.13.0) pin="${CARINA_18:0:12}" ;;
        0.100.0) pin="$CARINA_PROTOCOL_27" ;;
        *) pin="$CARINA_AFTER_19" ;;
    esac
    cat > "$PROVIDER_REPO/Cargo.toml" <<TOML
[workspace.package]
version = "$version"
[workspace.dependencies]
carina-core = { git = "https://github.com/carina-rs/carina", rev = "$pin" }
carina-plugin-sdk = { git = "https://github.com/carina-rs/carina", rev = "$pin" }
TOML
    if [ "$version" = 0.15.0 ]; then
        # One carina pin must not mask another carina dependency's different pin.
        printf 'carina-plugin-host = { git = "https://github.com/carina-rs/carina", rev = "%s" }\n' \
            "$CARINA_18" >> "$PROVIDER_REPO/Cargo.toml"
    fi
    if [ "$version" = 0.99.0 ]; then
        # A matching rev on an unrelated repository must not select this tag.
        printf 'other = { git = "https://github.com/other/repo", rev = "%s" }\n' \
            "$CARINA_18" >> "$PROVIDER_REPO/Cargo.toml"
    fi
    fixture_commit "$PROVIDER_REPO" "$version"
    "$REAL_GIT" -C "$PROVIDER_REPO" tag "v$version"
done
# These sort ahead of the usable provider tags. None may prevent selection.
"$REAL_GIT" -C "$PROVIDER_REPO" tag v9.0.0-rc.1 v0.13.0
"$REAL_GIT" -C "$PROVIDER_REPO" tag v9.1.0-rc.1 v0.99.0
printf 'invalid TOML [\n' > "$PROVIDER_REPO/Cargo.toml"
fixture_commit "$PROVIDER_REPO" malformed-manifest
"$REAL_GIT" -C "$PROVIDER_REPO" tag v10.0.0
rm "$PROVIDER_REPO/Cargo.toml"
fixture_commit "$PROVIDER_REPO" missing-manifest
"$REAL_GIT" -C "$PROVIDER_REPO" tag v11.0.0
"$REAL_GIT" -C "$PROVIDER_REPO" show v0.99.0:Cargo.toml > "$PROVIDER_REPO/Cargo.toml"

cat > "$CARINA_BIN" <<'STUB'
#!/bin/bash
[ -z "${AWS_PROFILE+x}${AWS_DEFAULT_PROFILE+x}" ] || exit 80
[ "${AWS_CONFIG_FILE:-}" = /dev/null ] || exit 81
[ "${AWS_SHARED_CREDENTIALS_FILE:-}" = /dev/null ] || exit 81
echo "$*" >> "$CANDIDATE_LOG"
[ "$*" = --version ] || exit 70
echo "${STUB_CANDIDATE_OUTPUT:-carina 0.19.0 (${STUB_CANDIDATE_COMMIT:-${CARINA_19:0:12}} 2026-12-13)}"
STUB
cat > "$PREBUILT_BIN" <<'STUB'
#!/bin/bash
[ -z "${AWS_PROFILE+x}${AWS_DEFAULT_PROFILE+x}" ] || exit 80
[ "${AWS_CONFIG_FILE:-}" = /dev/null ] || exit 81
[ "${AWS_SHARED_CREDENTIALS_FILE:-}" = /dev/null ] || exit 81
[ "$*" = --version ] || exit 71
echo "carina ${STUB_PREVIOUS_VERSION:-0.18.0} (fdf01e6 2026-12-13)"
STUB
chmod +x "$CARINA_BIN" "$PREBUILT_BIN"
carina_install_account_creds_shim

cat > "$TEST_TMP/bin/git" <<'STUB'
#!/bin/bash
set -euo pipefail
if [ "${1:-}" = -C ]; then
    case "${3:-}" in
        fetch)
            [ "$*" = "-C $2 fetch --tags --quiet origin" ] || exit 69
            echo "fetch|$2" >> "$GIT_LOG"
            [ "${STUB_FETCH_FAIL_REPO:-}" != "$2" ]
            exit ;;
        worktree)
            [ "$#" -eq 7 ] && [ "$4" = add ] && [ "$5" = --detach ] || exit 72
            printf 'worktree|%s|%s|%s\n' "$2" "$6" "$7" >> "$GIT_LOG"
            mkdir -p "$6"
            "$REAL_GIT" -C "$2" rev-parse "refs/tags/$7^{commit}" > "$6/.stub-head"
            exit 0 ;;
        submodule)
            [ "$*" = "-C $2 submodule update --init --recursive" ] || exit 73
            echo "submodule|$2" >> "$GIT_LOG"
            exit 0 ;;
        rev-parse)
            if [ -f "$2/.stub-head" ]; then
                case "$4" in
                    HEAD) cat "$2/.stub-head" ;;
                    --show-toplevel) echo "$2" ;;
                    *) exit 74 ;;
                esac
                exit 0
            fi ;;
    esac
fi
exec "$REAL_GIT" "$@"
STUB
cat > "$TEST_TMP/bin/heavy-slot" <<'STUB'
#!/bin/bash
echo "heavy-slot|$*" >> "$BUILD_LOG"
[ "${STUB_HEAVY_FAIL:-0}" != 1 ] || exit 1
"$@"
STUB
cat > "$TEST_TMP/bin/cargo" <<'STUB'
#!/bin/bash
set -euo pipefail
echo "cargo|$PWD|$CARGO_TARGET_DIR|$*" >> "$BUILD_LOG"
[ "${STUB_CARGO_FAIL:-0}" != 1 ] || exit 1
case "$*" in
    'build --release -p carina-cli')
        mkdir -p "$CARGO_TARGET_DIR/release"
        printf '#!/bin/bash\nexit 75\n' > "$CARGO_TARGET_DIR/release/carina"
        chmod +x "$CARGO_TARGET_DIR/release/carina" ;;
    'build -p carina-provider-aws --target wasm32-wasip2 --release'|'build -p carina-provider-awscc --target wasm32-wasip2 --release')
        mkdir -p "$CARGO_TARGET_DIR/wasm32-wasip2/release"
        touch "$CARGO_TARGET_DIR/wasm32-wasip2/release/$3.wasm" ;;
    *) echo "Unexpected build: $*" >&2; exit 76 ;;
esac
STUB
chmod +x "$TEST_TMP/bin/git" "$TEST_TMP/bin/heavy-slot" "$TEST_TMP/bin/cargo"
cat > "$TEST_TMP/bin/aws" <<'STUB'
#!/bin/bash
printf '%s\n' "$*" >> "$PREVIOUS_AWS_LOG"
[ "$*" = 'configure export-credentials --profile offline-test --format env' ] || exit 64
printf '%s\n' 'export AWS_ACCESS_KEY_ID=ASIAFAKEFAKEFAKEFAKE' \
    'export AWS_SECRET_ACCESS_KEY=FAKESECRETVALUE0123456789' \
    'export AWS_SESSION_TOKEN=FAKESESSIONTOKEN'
STUB
chmod +x "$TEST_TMP/bin/aws"
export PATH="$TEST_TMP/bin:$PATH"

reset_case() {
    unset CARINA_PREVIOUS_TAG CARINA_PREVIOUS_PROVIDER_TAG CARINA_PREVIOUS_CARINA_TAG
    unset CARINA_PREVIOUS_BIN CARINA_PREVIOUS_PROVIDER_WASM CARINA_PREVIOUS_PROVIDER_VERSION CARINA_PREVIOUS_AWSCC_WASM
    unset STUB_HEAVY_FAIL STUB_CARGO_FAIL STUB_CANDIDATE_COMMIT STUB_CANDIDATE_OUTPUT
    unset STUB_PREVIOUS_VERSION STUB_FETCH_FAIL_REPO
    export CARINA_PREVIOUS_NO_FETCH=1
    : > "$BUILD_LOG"
    : > "$GIT_LOG"
    : > "$CANDIDATE_LOG"
}
prebuilt_case() {
    reset_case
    CARINA_PREVIOUS_BIN="$PREBUILT_BIN"
    CARINA_PREVIOUS_PROVIDER_WASM="$PREBUILT_WASM"
}
assert_no_build() {
    [ ! -s "$BUILD_LOG" ] && [ ! -s "$GIT_LOG" ] || fail "prebuilt case built or created a worktree"
}
prepare() { carina_previous_release_prepare "$PROVIDER_REPO" carina-provider-aws; }

(
    prebuilt_case
    unset CARINA_PREVIOUS_RELEASE
    if carina_previous_release_enabled; then fail "mode enabled by default"; fi
    CARINA_PREVIOUS_RELEASE=0
    if carina_previous_release_enabled; then fail "mode enabled by 0"; fi
    CARINA_PREVIOUS_RELEASE=1
    carina_previous_release_enabled || fail "mode not enabled by 1"
    prepare > "$TEST_TMP/selection"
    assert_equal "candidate exactly at v0.19.0 excludes its own tag and non-ancestor tags" v0.18.0 "$CARINA_PREVIOUS_CARINA_TAG"
    assert_equal "newest compatible stable provider" v0.13.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_equal "provider root version" 0.13.0 "$CARINA_PREVIOUS_PROVIDER_VERSION"
    assert_equal "prebuilt carina" "$PREBUILT_BIN" "$_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN"
    assert_equal "previous carina shim" "$(cd "$SCRIPT_DIR/../shared/bin" && pwd -P)/carina-previous" "$CARINA_PREVIOUS_BIN"
    assert_equal "prebuilt provider" "$PREBUILT_WASM" "$CARINA_PREVIOUS_PROVIDER_WASM"
    assert_equal "selection banner and protocol details" 2 "$(wc -l < "$TEST_TMP/selection" | tr -d ' ')"
    assert_contains "selection line" "$(cat "$TEST_TMP/selection")" 'carina v0.18.0 (prebuilt override), provider v0.13.0 (prebuilt override)'
    assert_contains "protocol details" "$(cat "$TEST_TMP/selection")" \
        "Previous provider v0.13.0 pins carina ${CARINA_18:0:9} (protocol 28; carina v0.18.0 accepts 28..28)"
    assert_equal "exported results" "$PREBUILT_BIN|$CARINA_PREVIOUS_BIN|$PREBUILT_WASM|0.13.0|v0.18.0|v0.13.0" \
        "$(bash -c 'echo "$_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN|$CARINA_PREVIOUS_BIN|$CARINA_PREVIOUS_PROVIDER_WASM|$CARINA_PREVIOUS_PROVIDER_VERSION|$CARINA_PREVIOUS_CARINA_TAG|$CARINA_PREVIOUS_PROVIDER_TAG"')"
    assert_no_build
)
echo "PASS: candidate at v0.19.0 selects v0.18.0 and provider v0.13.0 with protocol details and prebuilt overrides"

(
    prebuilt_case
    export AWS_PROFILE=offline-test AWS_DEFAULT_PROFILE=stale-default
    prepare >/dev/null
    assert_equal "previous version check still selects the release before shim installation" \
        "$PREBUILT_BIN" "$_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN"
)
echo "PASS: candidate and previous version checks receive no profile variables"

(
    prebuilt_case
    cd "$TEST_TMP"
    CARINA_PREVIOUS_AWSCC_WASM=previous-awscc.wasm
    prepare > "$TEST_TMP/selection-awscc"
    assert_equal "previous awscc normalized and exported" "$PREBUILT_AWSCC_WASM" \
        "$(bash -c 'echo "$CARINA_PREVIOUS_AWSCC_WASM"')"
    assert_equal "awscc adds one selection line" 3 "$(wc -l < "$TEST_TMP/selection-awscc" | tr -d ' ')"
    grep -Fx "Previous awscc: $PREBUILT_AWSCC_WASM (CARINA_PREVIOUS_AWSCC_WASM)" \
        "$TEST_TMP/selection-awscc" >/dev/null || fail "missing previous awscc selection line"
    assert_no_build
)
echo "PASS: explicit previous awscc is normalized, exported and reported without a build"

(
    prebuilt_case
    prepare >/dev/null
    clean_tag="$CARINA_PREVIOUS_CARINA_TAG"
    export STUB_CANDIDATE_COMMIT="${CARINA_19:0:12}-dirty"
    prepare >/dev/null
    assert_equal "dirty candidate selects the same previous tag as its clean commit" "$clean_tag" "$CARINA_PREVIOUS_CARINA_TAG"
    assert_equal "dirty candidate compatible provider" v0.13.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_no_build
)
echo "PASS: dirty candidate selects the same previous tag as its clean commit"

(
    prebuilt_case
    export STUB_CANDIDATE_COMMIT="${CARINA_AFTER_19:0:12}" STUB_PREVIOUS_VERSION=0.19.0
    prepare >/dev/null
    assert_equal "post-release main reporting 0.19.0 includes v0.19.0" v0.19.0 "$CARINA_PREVIOUS_CARINA_TAG"
    assert_equal "provider need not pin the previous carina commit" v0.13.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_no_build
)
echo "PASS: candidate after v0.19.0 selects v0.19.0 and provider v0.13.0 despite no exact provider pin"

(
    prebuilt_case
    export STUB_CANDIDATE_COMMIT="${CARINA_BUMPED:0:12}" STUB_PREVIOUS_VERSION=0.19.0
    prepare > "$TEST_TMP/selection"
    assert_equal "protocol-29 candidate previous carina" v0.19.0 "$CARINA_PREVIOUS_CARINA_TAG"
    assert_equal "protocol-29 candidate previous provider" v0.13.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_contains "previous protocol range ignores candidate bump" "$(cat "$TEST_TMP/selection")" \
        "Previous provider v0.13.0 pins carina ${CARINA_18:0:9} (protocol 28; carina v0.19.0 accepts 28..28)"
    assert_no_build
)
echo "PASS: protocol-29 candidate selects v0.19.0 and provider v0.13.0 at protocol 28"

(
    prebuilt_case
    PROVIDER_REPO="$TEST_TMP/provider-missing-pin"
    mkdir -p "$PROVIDER_REPO"
    "$REAL_GIT" -C "$PROVIDER_REPO" init -q
    missing_pin=deadbeefdeadbeefdeadbeefdeadbeefdeadbeef
    for version in 0.13.0 0.14.0; do
        pin="$CARINA_18"
        [ "$version" != 0.14.0 ] || pin="$missing_pin"
        cat > "$PROVIDER_REPO/Cargo.toml" <<TOML
[workspace.package]
version = "$version"
[workspace.dependencies]
carina-core = { git = "https://github.com/carina-rs/carina", rev = "$pin" }
carina-plugin-sdk = { git = "https://github.com/carina-rs/carina", rev = "$pin" }
TOML
        fixture_commit "$PROVIDER_REPO" "$version"
        "$REAL_GIT" -C "$PROVIDER_REPO" tag "v$version"
    done
    prepare >/dev/null
    assert_equal "missing pin skips newer provider" v0.13.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_no_build
    "$REAL_GIT" -C "$PROVIDER_REPO" tag -d v0.13.0 >/dev/null
    prebuilt_case
    assert_fails "v0.14.0: pin not found: $missing_pin" prepare
    assert_no_build
)
echo "PASS: missing carina pin skips the newer provider and is reported when no compatible tag remains"

(
    prebuilt_case
    CARINA_PREVIOUS_TAG=v0.20.0
    export STUB_PREVIOUS_VERSION=0.20.0
    output=$(prepare 2>&1) && fail "unexpected compatible provider"
    assert_contains "incompatible protocol range" "$output" 'accepted protocol range 29..29'
    assert_contains "incompatible carina tag and commit" "$output" "carina v0.20.0 ($CARINA_20)"
    for tag in v11.0.0 v10.0.0; do
        assert_contains "invalid manifest diagnostic" "$output" "$tag: unparsable root Cargo.toml"
    done
    assert_contains "inconsistent pins diagnostic" "$output" 'v0.15.0: no pin'
    for tag in v0.99.0 v0.14.0 v0.13.0 v0.10.0; do
        assert_contains "incompatible protocol diagnostic" "$output" "$tag: protocol 28 outside range 29..29"
    done
    assert_contains "older protocol diagnostic" "$output" 'v0.100.0: protocol 27 outside range 29..29'
    assert_no_build
)
echo "PASS: carina v0.20.0 fails with protocol range 29..29 and each provider's skip reason"

(
    prebuilt_case
    CARINA_PREVIOUS_TAG=v0.19.0
    export STUB_PREVIOUS_VERSION=0.19.0
    prepare >/dev/null
    assert_equal "previous carina predates newer provider pins" v0.19.0 "$CARINA_PREVIOUS_CARINA_TAG"
    assert_equal "newer provider pins are not ancestors" v0.13.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_no_build
)
echo "PASS: newer providers pinning commits after v0.19.0 are skipped in favor of v0.13.0"

(
    prebuilt_case
    CARINA_PREVIOUS_TAG=v0.19.0
    export STUB_PREVIOUS_VERSION=0.19.0
    later_provider_repo="$TEST_TMP/provider-later-pin"
    mkdir -p "$later_provider_repo"
    "$REAL_GIT" -C "$later_provider_repo" init -q
    "$REAL_GIT" -C "$PROVIDER_REPO" show v0.14.0:Cargo.toml > "$later_provider_repo/Cargo.toml"
    fixture_commit "$later_provider_repo" later-carina-pin
    "$REAL_GIT" -C "$later_provider_repo" tag v0.14.0
    PROVIDER_REPO="$later_provider_repo"
    assert_fails "v0.14.0: pin not ancestor: $CARINA_AFTER_19" prepare
    assert_no_build
)
echo "PASS: a provider pinning a later carina commit fails with pin not ancestor when no tag matches"

(
    prebuilt_case
    CARINA_PREVIOUS_TAG=v0.19.1
    export STUB_PREVIOUS_VERSION=0.19.1
    prepare > "$TEST_TMP/selection"
    assert_equal "carina with literal protocol minimum" v0.19.1 "$CARINA_PREVIOUS_CARINA_TAG"
    assert_equal "provider at literal minimum" v0.100.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_contains "literal protocol range" "$(cat "$TEST_TMP/selection")" \
        "Previous provider v0.100.0 pins carina ${CARINA_PROTOCOL_27:0:9} (protocol 27; carina v0.19.1 accepts 27..28)"
    assert_no_build
)
echo "PASS: carina v0.19.1 with literal range 27..28 selects protocol-27 provider v0.100.0"

(
    prebuilt_case
    CARINA_PREVIOUS_TAG=v0.19.2
    export STUB_PREVIOUS_VERSION=0.19.2
    assert_fails 'cannot read accepted protocol range for carina v0.19.2' prepare
    assert_no_build
)
echo "PASS: a non-literal minimum protocol expression is a hard accepted-range read error"

(
    prebuilt_case
    unset CARINA_PREVIOUS_NO_FETCH
    prepare >/dev/null
    assert_equal "both repositories fetched before selection" "$(printf 'fetch|%s\n' "$CARINA_REPO" "$PROVIDER_REPO")" "$(cat "$GIT_LOG")"
    [ ! -s "$BUILD_LOG" ] || fail "prebuilt case built after fetching"
    prebuilt_case
    CARINA_PREVIOUS_NO_FETCH=0
    prepare >/dev/null
    assert_equal "only explicit 1 skips fetch" 2 "$(wc -l < "$GIT_LOG" | tr -d ' ')"
)
for fetch_repository in "$CARINA_REPO" "$PROVIDER_REPO"; do
    (
        prebuilt_case
        unset CARINA_PREVIOUS_NO_FETCH
        export STUB_FETCH_FAIL_REPO="$fetch_repository"
        assert_fails "previous release tag fetch failed: $fetch_repository" prepare
        [ ! -s "$CANDIDATE_LOG" ] && [ ! -s "$BUILD_LOG" ] || fail "continued selection or build after failed fetch"
    )
done
echo "PASS: tag fetches are required for both repositories and either fetch failure is fatal"

(
    prebuilt_case
    CARINA_PREVIOUS_TAG=v0.17.0
    export STUB_PREVIOUS_VERSION=0.17.0
    export STUB_CANDIDATE_OUTPUT='unparseable candidate override is bypassed'
    prepare >/dev/null
    assert_equal "explicit carina tag" v0.17.0 "$CARINA_PREVIOUS_CARINA_TAG"
    assert_equal "full SHA pin" v0.10.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    CARINA_PREVIOUS_PROVIDER_TAG=v0.14.0
    prepare > "$TEST_TMP/selection"
    assert_equal "explicit experimental provider tag" v0.14.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_equal "explicit provider version" 0.14.0 "$CARINA_PREVIOUS_PROVIDER_VERSION"
    assert_contains "explicit provider protocol details" "$(cat "$TEST_TMP/selection")" \
        "Previous provider v0.14.0 pins carina ${CARINA_AFTER_19:0:9} (protocol 28; carina v0.17.0 accepts 28..28)"
    CARINA_PREVIOUS_PROVIDER_TAG=v0.15.0
    prepare > "$TEST_TMP/selection"
    assert_equal "explicit provider with inconsistent pins" v0.15.0 "$CARINA_PREVIOUS_PROVIDER_TAG"
    assert_equal "unavailable explicit provider details omitted" 1 "$(wc -l < "$TEST_TMP/selection" | tr -d ' ')"
    assert_no_build
)
echo "PASS: explicit tags and full commit pins"

(
    prebuilt_case
    export STUB_CANDIDATE_COMMIT="$CARINA_17"
    assert_fails 'no previous stable carina tag before candidate commit' prepare
    export STUB_CANDIDATE_OUTPUT='carina 0.19.0'
    assert_fails 'cannot parse candidate carina commit hash' prepare
    export STUB_CANDIDATE_OUTPUT='carina 0.19.0 (not-a-hash 2026-12-13)'
    assert_fails 'cannot parse candidate carina commit hash' prepare
    unset STUB_CANDIDATE_OUTPUT
    export STUB_CANDIDATE_COMMIT=deadbeefdeadbeefdeadbeefdeadbeefdeadbeef
    assert_fails 'candidate carina commit not found' prepare
    unset STUB_CANDIDATE_COMMIT
    CARINA_PREVIOUS_TAG=v0.16.0
    assert_fails 'previous carina tag not found: v0.16.0' prepare
    export CARINA_PREVIOUS_TAG=v0.18.0
    unset STUB_PREVIOUS_VERSION
    CARINA_PREVIOUS_PROVIDER_TAG=v9.99.0
    assert_fails v9.99.0 prepare
    assert_no_build
)
echo "PASS: no ancestor, absent/malformed/unknown candidate hash and missing explicit tags fail"

(
    prebuilt_case
    export STUB_PREVIOUS_VERSION=0.19.0
    assert_fails 'CARINA_PREVIOUS_BIN version does not match selected tag v0.18.0' prepare
    export STUB_PREVIOUS_VERSION=0.18.0-rc.1
    assert_fails 'CARINA_PREVIOUS_BIN version does not match selected tag v0.18.0' prepare
    CARINA_PREVIOUS_TAG=v0.17.0
    export STUB_PREVIOUS_VERSION=0.18.0
    assert_fails 'CARINA_PREVIOUS_BIN version does not match selected tag v0.17.0' prepare
    assert_no_build
)
echo "PASS: prebuilt carina must report the selected version, including explicit tags"

(
    prebuilt_case
    CARINA_PREVIOUS_BIN="$TEST_TMP/missing-carina"
    assert_fails 'existing executable file' prepare
    CARINA_PREVIOUS_BIN="$TEST_TMP/not-executable"
    touch "$CARINA_PREVIOUS_BIN"
    assert_fails 'existing executable file' prepare
    CARINA_PREVIOUS_BIN="$PREBUILT_BIN"
    CARINA_PREVIOUS_PROVIDER_WASM="$TEST_TMP/missing.wasm"
    assert_fails 'existing readable file' prepare
    CARINA_PREVIOUS_PROVIDER_WASM="$PREBUILT_WASM"
    for bad_path in "$TEST_TMP/missing-awscc.wasm" "$TEST_TMP"; do
        CARINA_PREVIOUS_AWSCC_WASM="$bad_path"
        assert_fails 'CARINA_PREVIOUS_AWSCC_WASM must name an existing readable file' prepare
    done
    assert_no_build
)
echo "PASS: missing or non-executable prebuilt overrides fail without building"

(
    prebuilt_case
    bare_repository="$TEST_TMP/bare/.git"
    "$REAL_GIT" init --bare -q "$bare_repository"
    "$REAL_GIT" init -q --separate-git-dir="$TEST_TMP/separate.git" "$TEST_TMP/separate"
    assert_fails 'cannot resolve main working tree' \
        carina_previous_release_prepare "$bare_repository" carina-provider-aws
    assert_fails 'cannot resolve main working tree' \
        carina_previous_release_prepare "$TEST_TMP/separate" carina-provider-aws
    CARINA_REPO="$bare_repository"
    assert_fails 'cannot resolve main working tree' prepare
    assert_no_build
)
echo "PASS: bare repositories and separate Git directories fail without building"

(
    reset_case
    provider_linked="$PROVIDER_REPO/.worktrees/candidate-provider"
    provider_previous="$PROVIDER_REPO/.worktrees/prev-release-v0.13.0"
    fixture_linked_worktree "$PROVIDER_REPO" "$provider_linked"
    assert_equal "linked provider common directory" "$PROVIDER_REPO/.git" \
        "$("$REAL_GIT" -C "$provider_linked" rev-parse --path-format=absolute --git-common-dir)"
    CARINA_PREVIOUS_BIN="$PREBUILT_BIN"
    CARINA_PREVIOUS_TARGET_ROOT="$TEST_TMP/linked-targets"
    carina_previous_release_prepare "$provider_linked" carina-provider-aws >/dev/null
    assert_contains "linked provider creates worktree in main repository" "$(cat "$GIT_LOG")" \
        "worktree|$PROVIDER_REPO|$provider_previous|v0.13.0"
    assert_equal "linked provider artifact uses main repository name" \
        "$CARINA_PREVIOUS_TARGET_ROOT/provider/prev-release-v0.13.0/wasm32-wasip2/release/carina-provider-aws.wasm" \
        "$CARINA_PREVIOUS_PROVIDER_WASM"
    assert_contains "linked provider build directory" "$(cat "$BUILD_LOG")" \
        "cargo|$provider_previous|$CARINA_PREVIOUS_TARGET_ROOT/provider/prev-release-v0.13.0|build -p carina-provider-aws --target wasm32-wasip2 --release"
    [ ! -e "$provider_linked/.worktrees" ] || fail "created a worktree inside the linked provider worktree"
    reset_case
    CARINA_PREVIOUS_BIN="$PREBUILT_BIN"
    carina_previous_release_prepare "$provider_linked" carina-provider-aws >/dev/null
    [ ! -s "$BUILD_LOG" ] && [ ! -s "$GIT_LOG" ] || fail "linked provider did not reuse main repository worktree and build"
)
echo "PASS: linked provider worktree uses main repository worktree and target paths, then reuses them"

(
    reset_case
    main_carina="$CARINA_REPO"
    CARINA_REPO="$main_carina/.worktrees/candidate-carina"
    carina_previous="$main_carina/.worktrees/prev-release-v0.17.0"
    fixture_linked_worktree "$main_carina" "$CARINA_REPO"
    CARINA_PREVIOUS_TAG=v0.17.0
    CARINA_PREVIOUS_PROVIDER_WASM="$PREBUILT_WASM"
    CARINA_PREVIOUS_TARGET_ROOT="$TEST_TMP/linked-carina-targets"
    prepare >/dev/null
    assert_contains "linked carina creates worktree in main repository" "$(cat "$GIT_LOG")" \
        "worktree|$main_carina|$carina_previous|v0.17.0"
    assert_contains "linked carina initializes main repository submodules" "$(cat "$GIT_LOG")" \
        "submodule|$carina_previous"
    assert_equal "linked carina artifact uses main repository name" \
        "$CARINA_PREVIOUS_TARGET_ROOT/carina/prev-release-v0.17.0/release/carina" "$_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN"
    assert_contains "linked carina build directory" "$(cat "$BUILD_LOG")" \
        "cargo|$carina_previous|$CARINA_PREVIOUS_TARGET_ROOT/carina/prev-release-v0.17.0|build --release -p carina-cli"
    [ ! -e "$CARINA_REPO/.worktrees" ] || fail "created a worktree inside the linked carina worktree"
)
echo "PASS: linked carina worktree uses main repository worktree and target paths"

(
    reset_case
    # Simulate discovery of a helper that has disappeared or lost execute access.
    command() {
        if [ "$*" = '-v heavy-slot' ]; then
            printf '%s\n' "$TEST_TMP/unusable-heavy-slot"
        else
            builtin command "$@"
        fi
    }
    for helper_state in missing not-executable; do
        if [ "$helper_state" = not-executable ]; then
            touch "$TEST_TMP/unusable-heavy-slot"
        fi
        assert_fails 'previous release builds require an executable heavy-slot' \
            _carina_previous_release_build "$CARINA_REPO" v0.18.0 "$CARINA_REPO" \
            release/carina unused_bin build --release -p carina-cli
        [ ! -s "$BUILD_LOG" ] || fail "unusable heavy-slot allowed a cargo fallback"
    done
)
echo "PASS: missing or non-executable heavy-slot fails before invoking cargo"

(
    reset_case
    worktree_path="$CARINA_REPO/.worktrees/prev-release-v0.20.0"
    mkdir -p "$worktree_path"
    assert_equal "ordinary subdirectory inherits matching repository HEAD" \
        "$("$REAL_GIT" -C "$CARINA_REPO" rev-parse v0.20.0)" \
        "$("$REAL_GIT" -C "$worktree_path" rev-parse HEAD)"
    assert_fails 'previous release path is not its own worktree' \
        _carina_previous_release_worktree "$CARINA_REPO" v0.20.0 selected_worktree
    assert_no_build
)
echo "PASS: an existing directory with a matching inherited HEAD is rejected as a worktree"

(
    reset_case
    export STUB_HEAVY_FAIL=1
    assert_fails 'previous release build failed' prepare
    assert_contains "heavy-slot used" "$(cat "$BUILD_LOG")" 'heavy-slot|cargo build --release -p carina-cli'
    assert_equal "failed heavy-slot stops build" 1 "$(wc -l < "$BUILD_LOG" | tr -d ' ')"
    assert_contains "detached worktree" "$(cat "$GIT_LOG")" "worktree|$CARINA_REPO|$CARINA_REPO/.worktrees/prev-release-v0.18.0|v0.18.0"
    assert_contains "carina submodules initialized" "$(cat "$GIT_LOG")" 'submodule|'
    assert_equal "no candidate fallback" --version "$(cat "$CANDIDATE_LOG")"
)
(
    reset_case
    export STUB_CARGO_FAIL=1
    assert_fails 'previous release build failed' prepare
    assert_contains "cargo failure propagated" "$(cat "$BUILD_LOG")" 'cargo|'
    assert_equal "no candidate fallback" --version "$(cat "$CANDIDATE_LOG")"
)
(
    reset_case
    CARINA_PREVIOUS_BIN="$PREBUILT_BIN"
    export STUB_CARGO_FAIL=1
    assert_fails 'previous release build failed' prepare
    assert_contains "provider build failure propagated" "$(cat "$BUILD_LOG")" 'build -p carina-provider-aws --target wasm32-wasip2 --release'
    assert_equal "no candidate fallback" --version "$(cat "$CANDIDATE_LOG")"
)
echo "PASS: heavy-slot, carina build, and provider build failures never fall back"

(
    reset_case
    prepare >/dev/null
    assert_equal "built carina path" "$CARINA_PREVIOUS_TARGET_ROOT/carina/prev-release-v0.18.0/release/carina" "$_CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN"
    assert_equal "hyphenated provider artifact path" "$CARINA_PREVIOUS_TARGET_ROOT/provider/prev-release-v0.13.0/wasm32-wasip2/release/carina-provider-aws.wasm" "$CARINA_PREVIOUS_PROVIDER_WASM"
    assert_contains "carina build directory" "$(cat "$BUILD_LOG")" "cargo|$CARINA_REPO/.worktrees/prev-release-v0.18.0|$CARINA_PREVIOUS_TARGET_ROOT/carina/prev-release-v0.18.0|build --release -p carina-cli"
    assert_contains "provider build directory" "$(cat "$BUILD_LOG")" "cargo|$PROVIDER_REPO/.worktrees/prev-release-v0.13.0|$CARINA_PREVIOUS_TARGET_ROOT/provider/prev-release-v0.13.0|build -p carina-provider-aws --target wasm32-wasip2 --release"
    assert_equal "both builds use heavy-slot" 2 "$(grep -c '^heavy-slot|' "$BUILD_LOG")"
    reset_case
    prepare >/dev/null
    [ ! -s "$BUILD_LOG" ] || fail "cached outputs rebuilt"
    if grep -q '^worktree|' "$GIT_LOG"; then fail "existing worktree recreated"; fi
    reset_case
    printf '%s\n' "$CARINA_17" > "$CARINA_REPO/.worktrees/prev-release-v0.18.0/.stub-head"
    assert_fails 'previous release worktree has the wrong HEAD' prepare
    printf '%s\n' "$CARINA_18" > "$CARINA_REPO/.worktrees/prev-release-v0.18.0/.stub-head"
    [ ! -s "$BUILD_LOG" ] || fail "wrong worktree HEAD allowed a build"
    reset_case
    CARINA_PREVIOUS_BIN="$PREBUILT_BIN"
    carina_previous_release_prepare "$PROVIDER_REPO" carina-provider-awscc >/dev/null
    assert_equal "parameterized crate name" "$CARINA_PREVIOUS_TARGET_ROOT/provider/prev-release-v0.13.0/wasm32-wasip2/release/carina-provider-awscc.wasm" "$CARINA_PREVIOUS_PROVIDER_WASM"
)
echo "PASS: build paths and arguments, cached builds, worktree HEAD validation, reusable crate name"

(
    prebuilt_case
    unset CARINA_PREVIOUS_PROVIDER_WASM
    export PROJECT_ROOT="$PROVIDER_REPO"
    _TEST_AWS_WASM="$CANDIDATE_WASM"
    _TEST_AWSCC_WASM="$CANDIDATE_AWSCC_WASM"
    CARINA_TRUST_LOCAL_PROVIDER='operator=github'
    CARINA_ACCEPT_EGRESS='github.com/operator/provider'
    CARINA_ACCEPT_CREDENTIALS='github.com/operator/credentials'
    source "$SCRIPT_DIR/../shared/_provider_env.sh"
    CARINA_PREVIOUS_PROVIDER_WASM="$PREBUILT_WASM"
    CARINA_PREVIOUS_AWSCC_WASM="$PREBUILT_AWSCC_WASM"
    prepare >/dev/null
    expected_trust="operator=github:$PREBUILT_WASM=aws:$PREBUILT_AWSCC_WASM=aws"
    expected_credentials="github.com/operator/credentials,file://$CANDIDATE_WASM,file://$CANDIDATE_AWSCC_WASM,file://$PREBUILT_WASM,file://$PREBUILT_AWSCC_WASM"
    expected_egress="github.com/operator/provider,file://$CANDIDATE_WASM,file://$CANDIDATE_AWSCC_WASM,file://$PREBUILT_WASM,file://$PREBUILT_AWSCC_WASM"
    assert_equal "previous provider trust" "$expected_trust" "$CARINA_TRUST_LOCAL_PROVIDER"
    assert_equal "current and previous provider credentials" "$expected_credentials" "$CARINA_ACCEPT_CREDENTIALS"
    assert_equal "previous provider egress" "$expected_egress" "$CARINA_ACCEPT_EGRESS"
    assert_equal "previous providers exported trust and egress" "$expected_trust|$expected_egress|$expected_credentials" \
        "$(bash -c 'echo "$CARINA_TRUST_LOCAL_PROVIDER|$CARINA_ACCEPT_EGRESS|$CARINA_ACCEPT_CREDENTIALS"')"
    export_local_provider_trust
    assert_equal "trust refresh is idempotent" "$expected_trust" "$CARINA_TRUST_LOCAL_PROVIDER"
    assert_equal "credential refresh is idempotent" "$expected_credentials" "$CARINA_ACCEPT_CREDENTIALS"
    for bad_name in 'prev:bad.wasm' 'prev,bad.wasm'; do
        CARINA_PREVIOUS_PROVIDER_WASM="$TEST_TMP/$bad_name"
        touch "$CARINA_PREVIOUS_PROVIDER_WASM"
        assert_fails 'CARINA_PREVIOUS_PROVIDER_WASM provider WASM path contains' export_local_provider_trust
    done
    CARINA_PREVIOUS_PROVIDER_WASM="$PREBUILT_WASM"
    for bad_name in 'prev-awscc:bad.wasm' 'prev-awscc,bad.wasm'; do
        CARINA_PREVIOUS_AWSCC_WASM="$TEST_TMP/$bad_name"
        touch "$CARINA_PREVIOUS_AWSCC_WASM"
        assert_fails 'CARINA_PREVIOUS_AWSCC_WASM provider WASM path contains' export_local_provider_trust
    done

    mkdir -p "$TEST_TMP/configs/nested"
    cat > "$TEST_TMP/original.crn" <<'CRN'
provider aws {
  region = aws.Region.ap_northeast_1
}
provider awscc {
  version = "9.9.9"
}
let up = upstream_state {
  source = '../x'
}
let remote = upstream_state {
  source = "file:///state.json"
  version = "keep-me"
}
CRN
    # Use the actual injector, so the rewrite test follows its real line format.
    _TEST_AWSCC_WASM=/other.wasm
    _inject_provider_source_filter < "$TEST_TMP/original.crn" > "$TEST_TMP/configs/main.crn"
    cp "$TEST_TMP/configs/main.crn" "$TEST_TMP/configs/nested/second.crn"
    carina_use_provider_build "$TEST_TMP/configs" "$PREBUILT_WASM" 0.13.0
    cat > "$TEST_TMP/expected.crn" <<CRN
provider aws {
  source = "file://$PREBUILT_WASM"
  version = "0.13.0"
  region = aws.Region.ap_northeast_1
}
provider awscc {
  source = "file:///other.wasm"
  version = "9.9.9"
}
let up = upstream_state {
  source = '../x'
}
let remote = upstream_state {
  source = "file:///state.json"
  version = "keep-me"
}
CRN
    cmp "$TEST_TMP/expected.crn" "$TEST_TMP/configs/main.crn" || fail "rewrite touched non-provider lines"
    cmp "$TEST_TMP/expected.crn" "$TEST_TMP/configs/nested/second.crn" || fail "nested .crn not rewritten"
    carina_use_provider_build "$TEST_TMP/configs" "$PREBUILT_WASM" 0.13.0
    cmp "$TEST_TMP/expected.crn" "$TEST_TMP/configs/main.crn" || fail "rewrite is not idempotent"
    carina_use_provider_build "$TEST_TMP/configs" "$CANDIDATE_WASM" 0.99.0
    grep -Fx "  source = \"file://$CANDIDATE_WASM\"" "$TEST_TMP/configs/main.crn" >/dev/null || fail "candidate source not restored"
    grep -Fx '  version = "0.99.0"' "$TEST_TMP/configs/main.crn" >/dev/null || fail "candidate version not restored"

    mkdir -p "$TEST_TMP/no-provider" "$TEST_TMP/empty-configs"
    cp "$TEST_TMP/original.crn" "$TEST_TMP/no-provider/main.crn"
    assert_fails 'no injected source/version lines found for provider aws' \
        carina_use_provider_build "$TEST_TMP/no-provider" "$PREBUILT_WASM" 0.13.0
    assert_fails 'no injected source/version lines found for provider aws' \
        carina_use_provider_build "$TEST_TMP/empty-configs" "$PREBUILT_WASM" 0.13.0
    assert_fails 'no injected source/version lines found for provider missing' \
        carina_use_provider_build "$TEST_TMP/configs" "$PREBUILT_WASM" 0.13.0 missing
)
echo "PASS: previous provider trust, scoped recursive rewrite, idempotence, restore and zero-match errors"

(
    prebuilt_case
    CARINA_PREVIOUS_PROVIDER_VERSION=0.13.0
    CARINA_PREVIOUS_AWSCC_WASM="$PREBUILT_AWSCC_WASM"
    PROJECT_ROOT="$PROVIDER_REPO"
    _TEST_AWS_WASM="$CANDIDATE_WASM"
    _TEST_AWSCC_WASM="$CANDIDATE_AWSCC_WASM"
    unset CARINA_TRUST_LOCAL_PROVIDER CARINA_ACCEPT_CREDENTIALS CARINA_ACCEPT_EGRESS
    source "$SCRIPT_DIR/../shared/_provider_env.sh"
    mkdir -p "$TEST_TMP/mixed-configs/nested" "$TEST_TMP/aws-only"
    printf 'provider aws {\n}\nprovider awscc {\n}\n' | \
        _inject_provider_source_filter > "$TEST_TMP/mixed-configs/main.crn"
    cp "$TEST_TMP/mixed-configs/main.crn" "$TEST_TMP/candidate-config.crn"
    cp "$TEST_TMP/mixed-configs/main.crn" "$TEST_TMP/mixed-configs/nested/second.crn"
    cat > "$TEST_TMP/previous-config.crn" <<CRN
provider aws {
  source = "file://$PREBUILT_WASM"
  version = "0.13.0"
}
provider awscc {
  source = "file://$PREBUILT_AWSCC_WASM"
}
CRN
    carina_use_previous_release_providers "$TEST_TMP/mixed-configs"
    for crn in main.crn nested/second.crn; do
        cmp "$TEST_TMP/previous-config.crn" "$TEST_TMP/mixed-configs/$crn" || fail "previous providers not both switched in $crn"
    done
    carina_use_candidate_providers "$TEST_TMP/mixed-configs"
    for crn in main.crn nested/second.crn; do
        cmp "$TEST_TMP/candidate-config.crn" "$TEST_TMP/mixed-configs/$crn" || fail "candidate providers not both restored in $crn"
    done

    unset CARINA_PREVIOUS_AWSCC_WASM
    printf 'provider aws {\n}\n' | _inject_provider_source_filter > "$TEST_TMP/aws-only/main.crn"
    # Provider blocks outside .crn files must not require the awscc override.
    printf 'provider awscc {\n}\n' > "$TEST_TMP/aws-only/ignored.txt"
    carina_use_previous_release_providers "$TEST_TMP/aws-only"
    grep -Fx "  source = \"file://$PREBUILT_WASM\"" "$TEST_TMP/aws-only/main.crn" >/dev/null || fail "aws-only previous source not switched"
    grep -Fx '  version = "0.13.0"' "$TEST_TMP/aws-only/main.crn" >/dev/null || fail "aws-only previous version not switched"
    carina_use_candidate_providers "$TEST_TMP/aws-only"
    assert_fails 'ERROR: fixture uses awscc but CARINA_PREVIOUS_AWSCC_WASM is not set; refusing to run the previous carina with the candidate awscc' \
        carina_use_previous_release_providers "$TEST_TMP/mixed-configs"
    for crn in main.crn nested/second.crn; do
        grep -Fx "  source = \"file://$CANDIDATE_AWSCC_WASM\"" "$TEST_TMP/mixed-configs/$crn" >/dev/null || fail "missing override changed candidate awscc in $crn"
    done
)
echo "PASS: previous and candidate provider helpers switch both providers and require explicit previous awscc only for awscc fixtures"

(
    mkdir -p "$TEST_TMP/state/nested"
    echo '{"version": 99}' > "$TEST_TMP/state/unrelated.json"
    echo '{"version": 3, "resources": []}' > "$TEST_TMP/state/carina.state.json"
    echo '{"version": 9, "resources": []}' > "$TEST_TMP/state/another.json"
    echo '{"version": 88, "resources": []}' > "$TEST_TMP/state/nested/carina.state.json"
    assert_equal "raw state format preferred" 3 "$(carina_state_format_version "$TEST_TMP/state")"
    echo '{"version": "3", "resources": []}' > "$TEST_TMP/state/carina.state.json"
    assert_equal "string versions ignored" 9 "$(carina_state_format_version "$TEST_TMP/state")"
    echo 'not JSON' > "$TEST_TMP/state/another.json"
    assert_equal "unknown is nonfatal, nested state ignored" unknown "$(carina_state_format_version "$TEST_TMP/state")"
    echo '{"version": 2, "lineage": "fixture"}' > "$TEST_TMP/state/local.state"
    assert_equal "lineage state file" 2 "$(carina_state_format_version "$TEST_TMP/state")"
    assert_equal "missing directory" unknown "$(carina_state_format_version "$TEST_TMP/missing-state")"
)
echo "PASS: raw state version reporting and nonfatal unknown"

# Exercise the runners' real functions with their normal shared helpers, but a
# tiny registry and stub release preparation. Tag/build resolution is tested
# above. Stop before the top-level fixture list and invoke one generic fixture
# so both runners exercise step 2 without resource-specific AWS assertions.
export ORIGINAL_HELPERS="$SCRIPT_DIR/../shared/_helpers.sh"
export RUNNER_ROOT="$TEST_TMP/runners" RUNNER_PREVIOUS_WASM="$PREBUILT_WASM"
export RUNNER_CANDIDATE_WASM="$CANDIDATE_WASM"
export RUNNER_PREVIOUS_AWSCC_WASM="$PREBUILT_AWSCC_WASM" RUNNER_CANDIDATE_AWSCC_WASM="$CANDIDATE_AWSCC_WASM"
mkdir -p "$RUNNER_ROOT/shared"
cat > "$RUNNER_ROOT/shared/_helpers.sh" <<'STUB'
source "$ORIGINAL_HELPERS"
carina_previous_release_prepare() {
    echo prepare >> "$RUNNER_LOG"
    [ "$RUNNER_SCENARIO" != prepare_failure ] || return 1
    CARINA_PREVIOUS_BIN="$RUNNER_ROOT/previous-sim"
    CARINA_PREVIOUS_PROVIDER_WASM="$RUNNER_PREVIOUS_WASM"
    CARINA_PREVIOUS_PROVIDER_VERSION=0.13.0
    CARINA_PREVIOUS_CARINA_TAG=v0.18.0
    CARINA_PREVIOUS_PROVIDER_TAG=v0.13.0
    export_local_provider_trust
    carina_install_previous_account_creds_shim
}
register_acceptance_work_dir() {
    local registered_dir="$RUNNER_CASE/work"
    mkdir -p "$registered_dir"
    cp "$2" "$registered_dir/main.crn"
    printf -v "$3" '%s' "$registered_dir"
}
release_acceptance_work_dir() {
    echo release >> "$RUNNER_LOG"
    rm -rf "$1"
}
carina_state_identifiers() {
    if [ "$RUNNER_SUITE" = create_before_destroy ]; then
        cat "$1/.applies"
    else
        echo stable-id
    fi
}
STUB
cat > "$RUNNER_ROOT/candidate-sim" <<'STUB'
#!/bin/bash
set -euo pipefail
release=candidate
wasm="$RUNNER_CANDIDATE_WASM"
version="$RUNNER_CANDIDATE_VERSION"
awscc_wasm="$RUNNER_CANDIDATE_AWSCC_WASM"
if [[ "$0" == *previous-sim ]]; then
    release=previous
    wasm="$RUNNER_PREVIOUS_WASM"
    version=0.13.0
    awscc_wasm="$RUNNER_PREVIOUS_AWSCC_WASM"
fi
awscc_source=$(sed -n '/^provider awscc {/,/^}/s|^  source = "file://\([^" ]*\)"$|\1|p' main.crn)
printf '%s:%s:%s\n' "$release" "$1" "$awscc_source" >> "$RUNNER_AWSCC_LOG"
[ "$awscc_source" = "$awscc_wasm" ] || exit 89
if [ "$release" = previous ]; then
    [[ "$CARINA_TRUST_LOCAL_PROVIDER" == *"$awscc_wasm=aws"* ]] || exit 90
else
    [[ "$CARINA_TRUST_LOCAL_PROVIDER" != *"$awscc_wasm=aws"* ]] || exit 90
fi
[[ "$CARINA_ACCEPT_CREDENTIALS" == *"file://$awscc_wasm"* ]] || exit 90
[[ "$CARINA_ACCEPT_EGRESS" == *"file://$awscc_wasm"* ]] || exit 91
[ -z "${AWS_PROFILE+x}${AWS_DEFAULT_PROFILE+x}${AWS_SECURITY_TOKEN+x}" ] || exit 80
[ "${AWS_ACCESS_KEY_ID:-}" = ASIAFAKEFAKEFAKEFAKE ] || exit 81
[ "${AWS_SECRET_ACCESS_KEY:-}" = FAKESECRETVALUE0123456789 ] || exit 81
[ "${AWS_SESSION_TOKEN:-}" = FAKESESSIONTOKEN ] || exit 81
grep -Fx "  source = \"file://$wasm\"" main.crn >/dev/null || exit 82
grep -Fx "  version = \"$version\"" main.crn >/dev/null || exit 83
if [ "$release" = previous ]; then
    [[ "$CARINA_TRUST_LOCAL_PROVIDER" == *"$wasm=aws"* ]] || exit 84
else
    [[ "$CARINA_TRUST_LOCAL_PROVIDER" != *"$wasm=aws"* ]] || exit 84
fi
[[ "$CARINA_ACCEPT_CREDENTIALS" == *"file://$wasm"* ]] || exit 84
[[ "$CARINA_ACCEPT_EGRESS" == *"file://$wasm"* ]] || exit 85
echo "$release:$*" >> "$RUNNER_LOG"
case "$1" in
    init)
        case "$release:$RUNNER_SCENARIO" in
            candidate:init_failure|candidate:exit_handoff_failure|candidate:signal_handoff_failure) exit 1 ;;
        esac
        echo "$release" > .initialized-release ;;
    apply)
        [ "$release:$RUNNER_SCENARIO" != previous:apply_failure ] || exit 1
        applies=0
        [ ! -f .applies ] || applies=$(cat .applies)
        echo "$((applies + 1))" > .applies
        format=3
        [ "$release" != previous ] || format=2
        printf '{"version":%s,"resources":[]}\n' "$format" > carina.state.json ;;
    plan)
        [ "$release" = candidate ] && [ "$2" = --detailed-exitcode ] || exit 86
        [ "$RUNNER_SCENARIO" != plan_diff ] || exit 2
        plans=0
        [ ! -f .plans ] || plans=$(cat .plans)
        plans=$((plans + 1))
        echo "$plans" > .plans
        if [ "$RUNNER_SUITE" = create_before_destroy ] && [ "$plans" -eq 2 ]; then
            echo '1 to replace'
            exit 2
        fi ;;
    destroy)
        expected_release=candidate
        case "$RUNNER_SCENARIO" in
            init_failure|exit_handoff_failure|signal_handoff_failure) expected_release=previous ;;
        esac
        [ "$release" = "$expected_release" ] && [ "$(cat .initialized-release)" = "$release" ] || exit 87 ;;
    *) exit 88 ;;
esac
STUB
cp "$RUNNER_ROOT/candidate-sim" "$RUNNER_ROOT/previous-sim"
chmod +x "$RUNNER_ROOT/candidate-sim" "$RUNNER_ROOT/previous-sim"
for RUNNER_SUITE in in_place_update create_before_destroy; do
    export RUNNER_SUITE
    mkdir -p "$RUNNER_ROOT/$RUNNER_SUITE"
    awk '/^echo ".* multi-step acceptance tests \(AWS\)"$/ { exit } { print }' \
        "$SCRIPT_DIR/../$RUNNER_SUITE/run.sh" > "$RUNNER_ROOT/$RUNNER_SUITE/run.sh"
    cat >> "$RUNNER_ROOT/$RUNNER_SUITE/run.sh" <<'STUB'
if [ "$RUNNER_SCENARIO" = exit_cleanup ] || [ "$RUNNER_SCENARIO" = signal_cleanup ] ||
   [ "$RUNNER_SCENARIO" = exit_handoff_failure ] || [ "$RUNNER_SCENARIO" = signal_handoff_failure ]; then
    ACTIVE_WORK_DIR="$RUNNER_CASE/work"
    ACTIVE_STEP1="$SCRIPT_DIR/step1.crn"
    ACTIVE_STEP2="$SCRIPT_DIR/step2.crn"
    mkdir -p "$ACTIVE_WORK_DIR"
    inject_provider_source "$ACTIVE_STEP1" injected_dir
    cp "$injected_dir/main.crn" "$ACTIVE_WORK_DIR/main.crn"
    rm -rf "$injected_dir"
    carina_use_previous_release_providers "$ACTIVE_WORK_DIR"
    if [[ "$RUNNER_SCENARIO" == *_handoff_failure ]]; then
        ACTIVE_PREVIOUS_RELEASE=1
        (cd "$ACTIVE_WORK_DIR" && "$CARINA_PREVIOUS_BIN" init .)
        (cd "$ACTIVE_WORK_DIR" && "$CARINA_PREVIOUS_BIN" apply --auto-approve .)
        carina_use_candidate_providers "$ACTIVE_WORK_DIR"
        (cd "$ACTIVE_WORK_DIR" && "$CARINA_BIN" init .) || true
    fi
    if [[ "$RUNNER_SCENARIO" == signal_* ]]; then
        kill -TERM "$$"
    fi
    exit 1
fi
run_test fixture "$SCRIPT_DIR/step1.crn" "$SCRIPT_DIR/step2.crn" "Stub release handoff" || true
[ "$TOTAL_FAILED" -eq 0 ]
STUB
    printf 'provider aws {\n}\nprovider awscc {\n}\n' > "$RUNNER_ROOT/$RUNNER_SUITE/step1.crn"
    cp "$RUNNER_ROOT/$RUNNER_SUITE/step1.crn" "$RUNNER_ROOT/$RUNNER_SUITE/step2.crn"
    for RUNNER_SCENARIO in success apply_failure init_failure plan_diff prepare_failure filtered exit_cleanup signal_cleanup exit_handoff_failure signal_handoff_failure missing_awscc; do
        export RUNNER_SCENARIO RUNNER_CASE="$RUNNER_ROOT/$RUNNER_SUITE/$RUNNER_SCENARIO"
        export RUNNER_LOG="$RUNNER_CASE/commands" RUNNER_AWSCC_LOG="$RUNNER_CASE/awscc-sources"
        mkdir -p "$RUNNER_CASE"
        : > "$RUNNER_LOG"
        : > "$RUNNER_AWSCC_LOG"
        runner_filter=fixture
        [ "$RUNNER_SCENARIO" != filtered ] || runner_filter=unmatched
        status=0
        (
            reset_case
            export CARINA_PREVIOUS_RELEASE=1 CARINA_BIN="$RUNNER_ROOT/candidate-sim"
            export _TEST_AWS_WASM="$RUNNER_CANDIDATE_WASM" _TEST_AWSCC_WASM="$RUNNER_CANDIDATE_AWSCC_WASM"
            if [ "$RUNNER_SCENARIO" != missing_awscc ]; then
                export CARINA_PREVIOUS_AWSCC_WASM="$RUNNER_PREVIOUS_AWSCC_WASM"
            fi
            export AWS_PROFILE=offline-test AWS_ACCESS_KEY_ID=stale AWS_SECRET_ACCESS_KEY=stale
            export AWS_SESSION_TOKEN=stale AWS_SECURITY_TOKEN=stale
            unset CARINA_TRUST_LOCAL_PROVIDER CARINA_ACCEPT_CREDENTIALS CARINA_ACCEPT_EGRESS
            # Match the candidate root version read by the actual provider helper.
            export RUNNER_CANDIDATE_VERSION
            RUNNER_CANDIDATE_VERSION=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$SCRIPT_DIR/../../Cargo.toml" | head -1)
            bash "$RUNNER_ROOT/$RUNNER_SUITE/run.sh" "$runner_filter"
        ) > "$RUNNER_CASE/output" 2>&1 || status=$?
        case "$RUNNER_SCENARIO" in
            success|filtered) expected_status=0 ;;
            *) expected_status=1 ;;
        esac
        if [ "$status" -ne "$expected_status" ]; then
            cat "$RUNNER_CASE/output" >&2
            fail "$RUNNER_SUITE $RUNNER_SCENARIO: expected exit $expected_status, got $status"
        fi
        commands=$(cat "$RUNNER_LOG")
        if [ "$RUNNER_SCENARIO" = missing_awscc ]; then
            assert_equal "$RUNNER_SUITE missing awscc releases work dir before invoking carina" $'prepare\nrelease' "$commands"
            [ ! -s "$RUNNER_AWSCC_LOG" ] || fail "$RUNNER_SUITE invoked carina without previous awscc"
            output=$(cat "$RUNNER_CASE/output")
            assert_contains "$RUNNER_SUITE missing previous awscc error" "$output" \
                'ERROR: fixture uses awscc but CARINA_PREVIOUS_AWSCC_WASM is not set; refusing to run the previous carina with the candidate awscc'
            assert_contains "$RUNNER_SUITE missing previous awscc init failure" "$output" 'step0: init                                             FAIL'
            echo "PASS: $RUNNER_SUITE missing previous awscc fails init without invoking carina"
            continue
        fi
        if [ "$RUNNER_SCENARIO" = prepare_failure ] || [ "$RUNNER_SCENARIO" = filtered ]; then
            assert_equal "$RUNNER_SUITE $RUNNER_SCENARIO exits before any test" prepare "$commands"
            echo "PASS: $RUNNER_SUITE previous-release $RUNNER_SCENARIO exits before any test"
            continue
        fi
        if [ "$RUNNER_SCENARIO" = exit_cleanup ] || [ "$RUNNER_SCENARIO" = signal_cleanup ]; then
            assert_equal "$RUNNER_SUITE $RUNNER_SCENARIO restores candidate first" $'prepare\ncandidate:init .' \
                "$(head -2 "$RUNNER_LOG")"
            expected_destroys=2
            if [ "$RUNNER_SUITE:$RUNNER_SCENARIO" = in_place_update:signal_cleanup ]; then
                expected_destroys=4
            fi
            assert_equal "$RUNNER_SUITE $RUNNER_SCENARIO uses candidate provider and credentials" \
                "$expected_destroys" "$(grep -c '^candidate:destroy --auto-approve .$' "$RUNNER_LOG")"
            if grep -q '^previous:' "$RUNNER_LOG"; then fail "cleanup used previous release"; fi
            echo "PASS: $RUNNER_SUITE previous-release $RUNNER_SCENARIO restores candidate for cleanup"
            continue
        fi
        expected_start=$'prepare\nprevious:init .\nprevious:apply --auto-approve .\ncandidate:init .'
        assert_equal "$RUNNER_SUITE previous apply and candidate re-init order" "$expected_start" \
            "$(head -4 "$RUNNER_LOG")"
        if [ "$RUNNER_SCENARIO" = init_failure ] || [[ "$RUNNER_SCENARIO" == *_handoff_failure ]]; then
            assert_equal "$RUNNER_SUITE re-initializes previous provider before cleanup" 'previous:init .' \
                "$(sed -n '5p' "$RUNNER_LOG")"
            expected_destroys=2
            if [ "$RUNNER_SUITE" = in_place_update ] && [ "$RUNNER_SCENARIO" != exit_handoff_failure ]; then
                expected_destroys=4
            fi
            assert_equal "$RUNNER_SUITE previous release destroys after failed candidate init" "$expected_destroys" \
                "$(grep -c '^previous:destroy --auto-approve .$' "$RUNNER_LOG")"
            if grep -q '^candidate:destroy' "$RUNNER_LOG"; then fail "failed handoff used candidate cleanup"; fi
            if [ "$RUNNER_SCENARIO" = init_failure ]; then
                assert_equal "$RUNNER_SUITE registry released" release "$(tail -1 "$RUNNER_LOG")"
            elif grep -q '^release$' "$RUNNER_LOG"; then
                fail "interrupted cleanup released registry entry"
            fi
            echo "PASS: $RUNNER_SUITE previous-release $RUNNER_SCENARIO restores previous binary and provider for cleanup"
            continue
        fi
        assert_contains "$RUNNER_SUITE candidate cleanup" "$commands" 'candidate:destroy --auto-approve .'
        if grep -Eq '^previous:(plan|destroy)' "$RUNNER_LOG"; then fail "previous release used beyond step 1"; fi
        assert_equal "$RUNNER_SUITE registry released" release "$(tail -1 "$RUNNER_LOG")"
        case "$RUNNER_SCENARIO" in
            success)
                for invocation in previous:init previous:apply candidate:init candidate:plan candidate:apply; do
                    expected_awscc="$RUNNER_CANDIDATE_AWSCC_WASM"
                    [[ "$invocation" != previous:* ]] || expected_awscc="$RUNNER_PREVIOUS_AWSCC_WASM"
                    grep -Fx "$invocation:$expected_awscc" "$RUNNER_AWSCC_LOG" >/dev/null || \
                        fail "$RUNNER_SUITE $invocation did not see the expected awscc source"
                done
                assert_contains "candidate plan uses detailed exitcode" "$commands" "candidate:plan --detailed-exitcode $RUNNER_CASE/work"
                assert_contains "candidate applies step 2" "$commands" 'candidate:apply --auto-approve .'
                output=$(cat "$RUNNER_CASE/output")
                assert_contains "previous apply label" "$output" 'step1: apply initial (previous release v0.18.0)'
                assert_contains "previous state format report" "$output" 'state format version after previous apply: 2'
                assert_contains "candidate plan state format report" "$output" 'state format version after candidate plan: 2'
                assert_contains "candidate apply state format report" "$output" 'state format version after candidate apply: 3'
                ;;
            plan_diff)
                assert_contains "candidate diff is a failure" "$(cat "$RUNNER_CASE/output")" 'Post-apply plan detected changes'
                if grep -q '^candidate:apply' "$RUNNER_LOG"; then fail "continued after candidate plan diff"; fi
                ;;
        esac
        echo "PASS: $RUNNER_SUITE previous-release $RUNNER_SCENARIO handoff and candidate cleanup"
    done
done
