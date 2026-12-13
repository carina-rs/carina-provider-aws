#!/bin/bash

set -euo pipefail

TEST_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SHARED_DIR="$(cd "$TEST_DIR/.." && pwd)"
RUN_TESTS="$SHARED_DIR/../run-tests.sh"
TAG_DELETION_RUNNER="$SHARED_DIR/../tag_deletion/run.sh"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

export CARINA_ACCEPTANCE_REPO="carina-provider-test"
export CARINA_BIN="$TEST_TMP/carina-stub"
export STUB_DESTROY_LOG="$TEST_TMP/destroy.log"
export STUB_CREDS_LOG="$TEST_TMP/creds.log"
export STUB_STATE_LOG="$TEST_TMP/state.log"
export STUB_COMMAND_LOG="$TEST_TMP/commands.log"
export STUB_ENTRY_LOG="$TEST_TMP/entries.log"

cat > "$CARINA_BIN" <<'STUB'
#!/bin/bash
set -euo pipefail

command_name="${1:-}"
printf '%s\n' "$*" >> "$STUB_COMMAND_LOG"
case "$command_name" in
    plan|apply|destroy)
        printf '%s\n' "${AWS_PROFILE:-missing}" >> "$STUB_CREDS_LOG"
        ;;
esac
case "$command_name" in
    init|validate|plan|apply|destroy)
        entry="${@: -1}"
        if [ -d "$entry" ]; then
            (cd "$entry" && pwd -P) >> "$STUB_ENTRY_LOG"
        fi
        ;;
esac

if [ "$command_name" = "state" ] && [ "${2:-}" = "show" ] && [ "${3:-}" = "--json" ]; then
    entry="${4:?missing entry path}"
    printf '%s\n' "$entry" >> "$STUB_STATE_LOG"
    if [ -f "$entry/.stub-state-error" ]; then
        echo "stub state failure" >&2
        exit 17
    fi
    if [ -f "$entry/.stub-state.json" ]; then
        cat "$entry/.stub-state.json"
    else
        printf '%s\n' '{"schema_version":1,"state":"absent"}'
    fi
    exit 0
fi

if [ "$command_name" = "destroy" ]; then
    entry="${@: -1}"
    if [ -f "$entry/.stub-destroy-fail" ]; then
        echo "stub destroy failure" >&2
        exit 23
    fi
    printf '%s\n' "${AWS_PROFILE:-missing}" >> "$STUB_DESTROY_LOG"
    printf '%s\n' '{"schema_version":1,"state":"absent"}' > "$entry/.stub-state.json"
    exit 0
fi

if [ "$command_name" = "apply" ]; then
    entry="${@: -1}"
    printf '%s\n' \
        '{"schema_version":1,"state":"present","resources":[{"identity":"stub"}]}' \
        > "$entry/.stub-state.json"
    exit 0
fi

if [ "$command_name" = "plan" ] && \
   [ "${STUB_FAIL_PLAN_AFTER_APPLY:-0}" = "1" ]; then
    entry="${@: -1}"
    if [ -f "$entry/.stub-state.json" ]; then
        : > "$entry/.stub-destroy-fail"
        echo "stub plan failure after apply" >&2
        exit 29
    fi
fi

if [ "$command_name" = "plan" ] && \
   [ "${STUB_PLAN_CHANGES_AFTER_APPLY:-0}" = "1" ]; then
    entry="${@: -1}"
    if [ -f "$entry/.stub-state.json" ]; then
        echo "stub plan changes after apply"
        exit 2
    fi
fi

if [ "$command_name" = "init" ] || [ "$command_name" = "validate" ] || \
   [ "$command_name" = "plan" ]; then
    exit 0
fi

echo "unexpected stub invocation: $*" >&2
exit 64
STUB
chmod +x "$CARINA_BIN"

STUB_BIN_DIR="$TEST_TMP/bin"
mkdir -p "$STUB_BIN_DIR"

cat > "$STUB_BIN_DIR/ps" <<'STUB'
#!/bin/bash
set -euo pipefail

if [ "${1:-}" = "-o" ] && [ "${2:-}" = "lstart=" ] && \
   [ "${3:-}" = "-p" ] && [ -n "${4:-}" ]; then
    printf '%s\n' ' Fri Oct 30 05:00:00 2026 '
    exit 0
fi

echo "unexpected ps stub invocation: $*" >&2
exit 64
STUB

cat > "$STUB_BIN_DIR/aws" <<'STUB'
#!/bin/bash
set -euo pipefail

if [ "${1:-}" = "sts" ] && [ "${2:-}" = "get-caller-identity" ]; then
    exit 0
fi

echo "unexpected aws stub invocation: $*" >&2
exit 0
STUB

cat > "$STUB_BIN_DIR/cargo" <<'STUB'
#!/bin/bash
exit 0
STUB

ln -s /usr/bin/true "$STUB_BIN_DIR/vela"

chmod +x "$STUB_BIN_DIR/ps" "$STUB_BIN_DIR/aws" "$STUB_BIN_DIR/cargo"
export PATH="$STUB_BIN_DIR:$PATH"

export _TEST_AWS_WASM="$TEST_TMP/carina-provider-aws.wasm"
: > "$_TEST_AWS_WASM"

# The cleanup implementation calls this hook. Keeping it in the test avoids
# invoking the AWS CLI.
with_account_creds() {
    local account="$1"
    shift
    AWS_PROFILE="$account" "$@"
}

source "$SHARED_DIR/_run_registry.sh"

TEST_COUNT=0

fail() {
    echo "not ok $TEST_COUNT - $*" >&2
    exit 1
}

pass() {
    echo "ok $TEST_COUNT - $*"
}

next_test() {
    TEST_COUNT=$((TEST_COUNT + 1))
}

assert_contains() {
    local haystack="$1"
    local needle="$2"
    case "$haystack" in
        *"$needle"*) ;;
        *) fail "expected output to contain '$needle'; got: $haystack" ;;
    esac
}

use_case_home() {
    local name="$1"
    export CARINA_ACCEPTANCE_HOME="$TEST_TMP/$name"
    mkdir -p "$CARINA_ACCEPTANCE_HOME"
}

new_entry() {
    local account="$1"
    local fixture="$2"
    local index="${3:-0}"
    local source_crn="$TEST_TMP/source.crn"
    local run_dir
    local run_id
    local host

    printf '%s\n' 'provider test {}' > "$source_crn"
    run_id="test-${TEST_COUNT}-${index}-99999999"
    run_dir="$(carina_registry_runs_root)/$run_id"
    host=$(hostname)
    mkdir -p "$run_dir"
    jq -n \
        --argjson schema "$CARINA_RUN_REGISTRY_SCHEMA" \
        --arg repo "$CARINA_ACCEPTANCE_REPO" \
        --arg run_id "$run_id" \
        --arg host "$host" \
        --argjson pid 99999999 \
        --arg created_at "2000-01-01T00:00:00Z" \
        '{schema:$schema,repo:$repo,run_id:$run_id,host:$host,pid:$pid,created_at:$created_at}' \
        > "$run_dir/run.json"
    carina_registry_register_entry "$run_dir" "$account" "$index" "$fixture" "$source_crn"
}

new_live_entry() {
    local account="$1"
    local fixture="$2"
    local index="${3:-0}"
    local source_crn="$TEST_TMP/source.crn"
    local run_dir

    printf '%s\n' 'provider test {}' > "$source_crn"
    run_dir=$(carina_registry_create_run)
    carina_registry_register_entry "$run_dir" "$account" "$index" "$fixture" "$source_crn"
}

next_test
registry_main="$TEST_TMP/carina-provider-worktree-test"
registry_worktree="$TEST_TMP/registry-linked-worktree"
git init -q -b main "$registry_main"
git -C "$registry_main" \
    -c user.name="Acceptance Test" \
    -c user.email="acceptance-test@example.invalid" \
    commit --allow-empty -qm "initial commit"
git -C "$registry_main" worktree add -q --detach "$registry_worktree" HEAD
main_repo_name=$(
    unset CARINA_ACCEPTANCE_REPO
    PROJECT_ROOT="$registry_main"
    carina_registry_repo_name
)
worktree_repo_name=$(
    unset CARINA_ACCEPTANCE_REPO
    PROJECT_ROOT="$registry_worktree"
    carina_registry_repo_name
)
[ "$main_repo_name" = "$(basename "$registry_main")" ] || \
    fail "main checkout derived the wrong repository name: $main_repo_name"
[ "$worktree_repo_name" = "$main_repo_name" ] || \
    fail "worktree derived '$worktree_repo_name' instead of '$main_repo_name'"
pass "repository name is identical from the main checkout and a worktree"

next_test
renamed_clone_source="$TEST_TMP/carina-provider-aws"
renamed_clone="$TEST_TMP/renamed-acceptance-checkout"
renamed_home="$TEST_TMP/renamed-clone-registry"
mkdir -p "$renamed_clone_source/acceptance-tests/shared"
cp "$RUN_TESTS" "$renamed_clone_source/acceptance-tests/run-tests.sh"
cp "$SHARED_DIR/_helpers.sh" \
    "$renamed_clone_source/acceptance-tests/shared/_helpers.sh"
cp "$SHARED_DIR/_provider_env.sh" \
    "$renamed_clone_source/acceptance-tests/shared/_provider_env.sh"
cp "$SHARED_DIR/_run_registry.sh" \
    "$renamed_clone_source/acceptance-tests/shared/_run_registry.sh"
cp "$SHARED_DIR/_plan_verify.sh" \
    "$renamed_clone_source/acceptance-tests/shared/_plan_verify.sh"
printf '%s\n' 'version = "0.0.0"' > "$renamed_clone_source/Cargo.toml"
git init -q -b main "$renamed_clone_source"
git -C "$renamed_clone_source" add Cargo.toml acceptance-tests
git -C "$renamed_clone_source" \
    -c user.name="Acceptance Test" \
    -c user.email="acceptance-test@example.invalid" \
    commit -qm "temporary acceptance fixture"
source_repo_name=$(
    unset CARINA_ACCEPTANCE_REPO
    PROJECT_ROOT="$renamed_clone_source"
    carina_registry_repo_name
)
git clone -q "$renamed_clone_source" "$renamed_clone"
[ "$(basename "$renamed_clone")" != "$source_repo_name" ] || \
    fail "temporary clone directory unexpectedly matches the source repository name"
renamed_source="$TEST_TMP/renamed-clone-registration.crn"
printf '%s\n' 'provider test {}' > "$renamed_source"
if ! renamed_entry=$(
    unset CARINA_ACCEPTANCE_REPO
    export AWS_PROFILE="carina-test-009"
    export CARINA_ACCEPTANCE_HOME="$renamed_home"
    export SCRIPT_DIR="$renamed_clone/acceptance-tests/custom-suite"
    /bin/bash -c '
        source "$1"
        registered_entry=""
        register_acceptance_work_dir \
            "s3_bucket/renamed-clone.crn" "$2" registered_entry
        printf "%s\n" "$registered_entry"
    ' _ "$renamed_clone/acceptance-tests/shared/_helpers.sh" "$renamed_source"
    ); then
    fail "custom-suite registration in renamed clone failed: $renamed_entry"
fi
renamed_runs_root="$renamed_home/$(basename "$renamed_clone")/runs"
case "$renamed_entry" in
    "$renamed_runs_root"/*/carina-test-009/test_0) ;;
    *) fail "custom suite used an unexpected registry root: $renamed_entry" ;;
esac
printf '%s\n' \
    '{"schema_version":1,"state":"present","resources":[{"identity":"bucket"}]}' \
    > "$renamed_entry/.stub-state.json"
: > "$STUB_DESTROY_LOG"
: > "$STUB_CREDS_LOG"
if ! renamed_cleanup_output=$(
    unset CARINA_ACCEPTANCE_REPO
    CARINA_ACCEPTANCE_HOME="$renamed_home" \
        /bin/bash "$renamed_clone/acceptance-tests/run-tests.sh" \
        --accounts 9-9 cleanup 2>&1
    ); then
    fail "run-tests.sh cleanup in renamed clone failed: $renamed_cleanup_output"
fi
[ ! -e "$renamed_entry" ] || \
    fail "run-tests.sh cleanup did not find the custom-suite registry entry"
[ "$(cat "$STUB_DESTROY_LOG")" = "carina-test-009" ] || \
    fail "renamed-clone cleanup used the wrong account: $(cat "$STUB_DESTROY_LOG")"
pass "custom suite registration and run-tests.sh cleanup share the derived clone registry root"

next_test
registration_source="$TEST_TMP/custom-registration.crn"
registration_home="$TEST_TMP/custom-registration-registry"
printf '%s\n' 'provider test {}' > "$registration_source"
if ! registration_output=$(
    export AWS_PROFILE="credential-account"
    export CARINA_ACCEPTANCE_HOME="$registration_home"
    export SCRIPT_DIR="$TEST_TMP/custom-suite"
    source "$SHARED_DIR/_helpers.sh"
    first_entry="not-assigned"
    second_entry="not-assigned"
    register_acceptance_work_dir \
        "s3_bucket/first.crn" "$registration_source" first_entry
    register_acceptance_work_dir \
        "sqs_queue/second.crn" "$registration_source" second_entry
    printf 'first=%s\n' "$first_entry"
    printf 'second=%s\n' "$second_entry"
    printf 'run=%s\n' "$CARINA_CUSTOM_RUN_DIR"
    printf 'index=%s\n' "$CARINA_CUSTOM_TEST_INDEX"
    ); then
    fail "custom-suite registration failed: $registration_output"
fi
registration_first=$(printf '%s\n' "$registration_output" | sed -n 's/^first=//p')
registration_second=$(printf '%s\n' "$registration_output" | sed -n 's/^second=//p')
registration_run=$(printf '%s\n' "$registration_output" | sed -n 's/^run=//p')
registration_index=$(printf '%s\n' "$registration_output" | sed -n 's/^index=//p')
[ -d "$registration_first" ] || fail "first caller variable was not assigned an entry"
[ -d "$registration_second" ] || fail "second caller variable was not assigned an entry"
[ "$(dirname "$(dirname "$registration_first")")" = "$registration_run" ] || \
    fail "first registration did not use the suite run"
[ "$(dirname "$(dirname "$registration_second")")" = "$registration_run" ] || \
    fail "second registration created a different suite run"
[ "$(basename "$registration_first")" = "test_0" ] || \
    fail "first registration did not use index 0"
[ "$(basename "$registration_second")" = "test_1" ] || \
    fail "second registration did not increment to index 1"
[ "$registration_index" = "2" ] || \
    fail "custom registration index did not advance twice: $registration_index"
[ "$(jq -r '.account' "$registration_first/meta.json")" = "credential-account" ] || \
    fail "first registration did not record AWS_PROFILE"
[ "$(jq -r '.account' "$registration_second/meta.json")" = "credential-account" ] || \
    fail "second registration did not record AWS_PROFILE"
registration_run_count=$(find \
    "$registration_home/$CARINA_ACCEPTANCE_REPO/runs" \
    -mindepth 1 -maxdepth 1 -type d | wc -l | tr -d ' ')
[ "$registration_run_count" = "1" ] || \
    fail "custom registrations created $registration_run_count runs instead of one"
pass "custom registration assigns caller variables and reuses one indexed suite run"

next_test
use_case_home "multi-step-runner-success"
: > "$STUB_CREDS_LOG"
: > "$STUB_COMMAND_LOG"
: > "$STUB_ENTRY_LOG"
if ! multi_step_output=$(
    AWS_PROFILE="carina-test-multi" STUB_FAIL_PLAN_AFTER_APPLY= \
        /bin/bash "$TAG_DELETION_RUNNER" s3_bucket_all_tags 2>&1
    ); then
    fail "tag_deletion runner failed with stubs: $multi_step_output"
fi
assert_contains "$multi_step_output" "Total: 4 passed, 0 failed"
multi_step_entry_count=$(sort -u "$STUB_ENTRY_LOG" | wc -l | tr -d ' ')
[ "$multi_step_entry_count" = "1" ] || \
    fail "multi-step runner used $multi_step_entry_count registry entries: $(cat "$STUB_ENTRY_LOG")"
multi_step_entry=$(sort -u "$STUB_ENTRY_LOG")
multi_step_runs_root=$(cd "$(carina_registry_runs_root)" && pwd -P)
case "$multi_step_entry" in
    "$multi_step_runs_root"/*/carina-test-multi/test_0) ;;
    *) fail "multi-step runner used an unexpected registry entry: $multi_step_entry" ;;
esac
[ ! -e "$multi_step_entry" ] || \
    fail "multi-step runner did not release its registry entry: $multi_step_entry"
[ "$(grep -c '^init ' "$STUB_COMMAND_LOG")" = "1" ] || \
    fail "multi-step runner did not initialize exactly once"
[ "$(grep -c '^apply ' "$STUB_COMMAND_LOG")" = "2" ] || \
    fail "multi-step runner did not apply both configurations"
[ "$(grep -c '^plan ' "$STUB_COMMAND_LOG")" = "2" ] || \
    fail "multi-step runner did not verify both configurations"
[ "$(grep -c '^destroy ' "$STUB_COMMAND_LOG")" = "2" ] || \
    fail "multi-step runner did not run both destroy attempts"
[ "$(sort -u "$STUB_CREDS_LOG")" = "carina-test-multi" ] || \
    fail "multi-step runner did not consistently use the selected AWS_PROFILE"
pass "real multi-step runner reuses and releases one registry entry"

next_test
use_case_home "multi-step-runner-destroy-failure"
: > "$STUB_CREDS_LOG"
: > "$STUB_COMMAND_LOG"
: > "$STUB_ENTRY_LOG"
if multi_step_failure_output=$(
    AWS_PROFILE="carina-test-multi-fail" STUB_FAIL_PLAN_AFTER_APPLY=1 \
        /bin/bash "$TAG_DELETION_RUNNER" s3_bucket_all_tags 2>&1
    ); then
    fail "tag_deletion runner ignored the injected plan and destroy failures"
else
    multi_step_failure_status=$?
fi
[ "$multi_step_failure_status" = "1" ] || \
    fail "multi-step runner returned $multi_step_failure_status instead of 1"
multi_step_failure_entry_count=$(sort -u "$STUB_ENTRY_LOG" | wc -l | tr -d ' ')
[ "$multi_step_failure_entry_count" = "1" ] || \
    fail "failed multi-step runner used $multi_step_failure_entry_count registry entries: $(cat "$STUB_ENTRY_LOG")"
multi_step_failure_entry=$(find "$(carina_registry_runs_root)" -type d -name 'test_0' | head -1)
[ -n "$multi_step_failure_entry" ] || \
    fail "failed multi-step runner did not leave a registry entry"
[ -d "$multi_step_failure_entry" ] || \
    fail "failed multi-step runner did not retain its registry entry: $multi_step_failure_entry"
multi_step_failure_message=$(printf \
    '  WARNING: All destroy attempts failed. Preserving work dir for debugging:\n    %s' \
    "$multi_step_failure_entry")
assert_contains "$multi_step_failure_output" "$multi_step_failure_message"
[ "$(sort -u "$STUB_CREDS_LOG")" = "carina-test-multi-fail" ] || \
    fail "failed multi-step runner did not consistently use the selected AWS_PROFILE"
pass "early failure retains and prints the real multi-step runner registry entry"

next_test
standalone_root="$TEST_TMP/standalone-runner"
mkdir -p "$standalone_root/acceptance-tests/shared" \
    "$standalone_root/acceptance-tests/sample" "$standalone_root/bin"
cp "$RUN_TESTS" "$standalone_root/acceptance-tests/run-tests.sh"
cp "$SHARED_DIR/_run_registry.sh" "$standalone_root/acceptance-tests/shared/_run_registry.sh"
cp "$SHARED_DIR/_plan_verify.sh" "$standalone_root/acceptance-tests/shared/_plan_verify.sh"
cp "$SHARED_DIR/_provider_env.sh" "$standalone_root/acceptance-tests/shared/_provider_env.sh"
printf '%s\n' 'version = "0.0.0"' > "$standalone_root/Cargo.toml"
printf '%s\n' 'provider aws {' '}' \
    > "$standalone_root/acceptance-tests/sample/basic.crn"
standalone_git_log="$standalone_root/git.log"
: > "$standalone_git_log"
printf '%s\n' \
    '#!/bin/bash' \
    'printf "%s\n" "$*" >> "$STUB_GIT_LOG"' \
    'exit 91' \
    > "$standalone_root/bin/git"
chmod +x "$standalone_root/bin/git"
if ! standalone_validate_output=$(
    unset CARINA_ACCEPTANCE_REPO
    PATH="$standalone_root/bin:$PATH" STUB_GIT_LOG="$standalone_git_log" \
        /bin/bash "$standalone_root/acceptance-tests/run-tests.sh" validate sample/basic 2>&1
    ); then
    fail "validate outside a git checkout failed: $standalone_validate_output"
fi
[ ! -s "$standalone_git_log" ] || \
    fail "validate tried to resolve repository identity: $(cat "$standalone_git_log")"
assert_contains "$standalone_validate_output" "Results: 1 passed, 0 failed"
if standalone_registry_output=$(
    unset CARINA_ACCEPTANCE_REPO
    export PATH="$standalone_root/bin:$PATH"
    export STUB_GIT_LOG="$standalone_git_log"
    export PROJECT_ROOT="$standalone_root"
    source "$standalone_root/acceptance-tests/shared/_run_registry.sh"
    carina_registry_runs_root 2>&1
    ); then
    fail "registry lookup outside a git checkout unexpectedly succeeded"
fi
assert_contains "$standalone_registry_output" \
    "ERROR: cannot derive acceptance-test repository name; set CARINA_ACCEPTANCE_REPO"
pass "validate avoids repo resolution and stateful registry lookup reports its own error"

next_test
use_case_home "register-dotdot"
dotdot_source_crn="$TEST_TMP/dotdot-source.crn"
printf '%s\n' 'provider test {}' > "$dotdot_source_crn"
dotdot_run=$(carina_registry_create_run)
dotdot_runs_root=$(carina_registry_runs_root)
mkdir -p "$dotdot_runs_root/path-marker"
dotdot_register_path="$dotdot_runs_root/path-marker/../$(basename "$dotdot_run")"
if dotdot_register_output=$(carina_registry_register_entry \
    "$dotdot_register_path" "account-dotdot" 0 "s3_bucket/basic.crn" \
    "$dotdot_source_crn" 2>&1); then
    fail "registration accepted a run path containing a .. segment: $dotdot_register_output"
fi
assert_contains "$dotdot_register_output" ".."
pass "registration rejects run paths containing .. segments"

next_test
use_case_home "release"
absent_entry=$(new_entry "account-a" "s3_bucket/basic.crn" 0)
carina_registry_release_entry "$absent_entry" || fail "absent state was not released"
[ ! -e "$absent_entry" ] || fail "absent entry still exists"

empty_entry=$(new_entry "account-a" "s3_bucket/basic.crn" 1)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[]}' > "$empty_entry/.stub-state.json"
carina_registry_release_entry "$empty_entry" || fail "empty present state was not released"
[ ! -e "$empty_entry" ] || fail "empty entry still exists"

nonempty_entry=$(new_entry "account-a" "s3_bucket/basic.crn" 2)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"kept"}]}' > "$nonempty_entry/.stub-state.json"
if carina_registry_release_entry "$nonempty_entry" >"$TEST_TMP/nonempty.out" 2>&1; then
    fail "non-empty state was released"
fi
[ -d "$nonempty_entry" ] || fail "non-empty entry was removed"
assert_contains "$(cat "$TEST_TMP/nonempty.out")" "$nonempty_entry"
pass "release accepts only absent or empty state"

next_test
use_case_home "release-dotdot"
: > "$STUB_STATE_LOG"
dotdot_release_entry=$(new_entry "account-dotdot" "s3_bucket/basic.crn")
dotdot_release_account_dir=$(dirname "$dotdot_release_entry")
mkdir -p "$dotdot_release_account_dir/path-marker"
dotdot_release_path="$dotdot_release_account_dir/path-marker/../$(basename "$dotdot_release_entry")"
if dotdot_release_output=$(carina_registry_release_entry \
    "$dotdot_release_path" 2>&1); then
    fail "release accepted an entry path containing a .. segment"
fi
[ ! -s "$STUB_STATE_LOG" ] || \
    fail "release inspected state before rejecting a .. path segment"
[ -d "$dotdot_release_entry" ] || fail "release removed the entry reached through a .. path"
assert_contains "$dotdot_release_output" ".."
pass "release rejects entry paths containing .. segments before state inspection"

next_test
use_case_home "release-reuses-run"
reuse_source_crn="$TEST_TMP/reuse-source.crn"
printf '%s\n' 'provider test {}' > "$reuse_source_crn"
reuse_run="$(carina_registry_runs_root)/same-run-99999999"
mkdir -p "$reuse_run"
jq -n \
    --arg host "$(hostname)" \
    '{host:$host}' > "$reuse_run/run.json"
if ! reuse_entry_a=$(carina_registry_register_entry \
    "$reuse_run" "account-reuse" 0 "sqs_queue/basic.crn" "$reuse_source_crn"); then
    fail "could not register the first entry in a reusable run"
fi
carina_registry_release_entry "$reuse_entry_a" || \
    fail "could not release the first entry in a reusable run"
if ! reuse_entry_b=$(carina_registry_register_entry \
    "$reuse_run" "account-reuse" 1 "logs_log_group/basic.crn" "$reuse_source_crn"); then
    fail "could not register a second entry after releasing the first entry in the same run"
fi
[ -d "$reuse_entry_b" ] || fail "second entry in the reused run does not exist"
pass "release leaves a run available for its next entry"

next_test
use_case_home "release-interleaved-runs"
interleaved_source_crn="$TEST_TMP/interleaved-source.crn"
printf '%s\n' 'provider test {}' > "$interleaved_source_crn"
interleaved_runs_root=$(carina_registry_runs_root)
interleaved_run_a="$interleaved_runs_root/run-a-99999999"
interleaved_run_b="$interleaved_runs_root/run-b-99999999"
mkdir -p "$interleaved_run_a" "$interleaved_run_b/account-b"
jq -n --arg host "$(hostname)" '{host:$host}' > "$interleaved_run_a/run.json"
jq -n --arg host "$(hostname)" '{host:$host}' > "$interleaved_run_b/run.json"
if ! interleaved_entry_a=$(carina_registry_register_entry \
    "$interleaved_run_a" "account-a" 0 "sqs_queue/basic.crn" "$interleaved_source_crn"); then
    fail "could not register an entry in the first interleaved run"
fi
carina_registry_release_entry "$interleaved_entry_a" || \
    fail "could not release the entry in the first interleaved run"
if ! interleaved_entry_b=$(carina_registry_register_entry \
    "$interleaved_run_b" "account-b" 0 "logs_log_group/basic.crn" "$interleaved_source_crn"); then
    fail "release in one run removed another active run"
fi
[ -d "$interleaved_entry_b" ] || fail "entry in the second interleaved run does not exist"
pass "release leaves other active runs available while they are empty"

next_test
use_case_home "cleanup-success"
: > "$STUB_DESTROY_LOG"
cleanup_entry=$(new_entry "account-b" "ec2_vpc/basic.crn")
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"vpc"}]}' > "$cleanup_entry/.stub-state.json"
filtered_entry=$(new_entry "account-b" "s3_bucket/basic.crn" 1)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"bucket"}]}' > "$filtered_entry/.stub-state.json"
cleanup_output=$(carina_registry_cleanup \
    --account "account-b" --filter "ec2_vpc") || fail "cleanup failed: $cleanup_output"
[ ! -e "$cleanup_entry" ] || fail "cleanup did not release the entry"
[ -d "$filtered_entry" ] || fail "cleanup ignored the fixture filter"
[ "$(cat "$STUB_DESTROY_LOG")" = "account-b" ] || fail "cleanup used the wrong account"
assert_contains "$cleanup_output" "$cleanup_entry"
pass "cleanup filters fixtures, uses the registered account, and releases the entry"

next_test
use_case_home "cleanup-failure-stops-same-run-account"
: > "$STUB_DESTROY_LOG"
: > "$STUB_COMMAND_LOG"
ordered_failure_entry=$(new_entry "account-a" "upstream_exports/downstream")
ordered_run_dir=$(dirname "$(dirname "$ordered_failure_entry")")
ordered_later_entry=$(carina_registry_register_entry \
    "$ordered_run_dir" "account-a" 1 "upstream_exports/upstream" "$TEST_TMP/source.crn")
ordered_other_account_entry=$(carina_registry_register_entry \
    "$ordered_run_dir" "account-b" 0 "ec2_vpc/basic.crn" "$TEST_TMP/source.crn")
ordered_other_run_entry=$(new_entry "account-a" "s3_bucket/basic.crn" 1)
for ordered_entry in "$ordered_failure_entry" "$ordered_later_entry" \
    "$ordered_other_account_entry" "$ordered_other_run_entry"; do
    printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"kept"}]}' \
        > "$ordered_entry/.stub-state.json"
done
: > "$ordered_failure_entry/.stub-destroy-fail"
if ordered_failure_output=$(carina_registry_cleanup 2>&1); then
    fail "cleanup ignored a failure before a dependent entry: $ordered_failure_output"
else
    ordered_failure_status=$?
fi
[ "$ordered_failure_status" -eq 1 ] || \
    fail "cleanup returned $ordered_failure_status instead of failure status 1: $ordered_failure_output"
[ -d "$ordered_failure_entry" ] || fail "cleanup removed the entry whose destroy failed"
[ -d "$ordered_later_entry" ] || fail "cleanup destroyed a later entry of the failed run and account"
if grep -Fq "destroy --auto-approve $ordered_later_entry" "$STUB_COMMAND_LOG"; then
    fail "cleanup invoked destroy for a later entry of the failed run and account"
fi
jq -e '.state == "present" and .resources == [{"identity":"kept"}]' \
    "$ordered_later_entry/.stub-state.json" >/dev/null || \
    fail "cleanup changed the skipped entry's state"
[ ! -e "$ordered_other_run_entry" ] || fail "cleanup retained an entry of another run in the same account"
[ ! -e "$ordered_other_account_entry" ] || fail "cleanup retained an entry of another account in the same run"
[ "$(cat "$STUB_DESTROY_LOG")" = $'account-b\naccount-a' ] || \
    fail "cleanup did not destroy only the unaffected entries: $(cat "$STUB_DESTROY_LOG")"
assert_contains "$ordered_failure_output" \
    "$ordered_later_entry: skipped (an earlier entry of the same run failed; later entries may depend on it)"
assert_contains "$ordered_failure_output" \
    "Cleanup summary: 1 selected entry skipped (exit status 1 because cleanup failures take precedence)"
pass "cleanup skips later entries of a failed run and account while continuing other runs and accounts"

next_test
use_case_home "live-run"
: > "$STUB_DESTROY_LOG"
live_entry=$(new_live_entry "carina-test-005" "ec2_vpc/live.crn")
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"vpc"}]}' > "$live_entry/.stub-state.json"
if live_output=$(carina_registry_cleanup --account "carina-test-005" 2>&1); then
    fail "cleanup returned success after skipping a live run: $live_output"
else
    live_status=$?
fi
[ "$live_status" -eq 3 ] || \
    fail "live-run skip returned $live_status instead of 3: $live_output"
[ -d "$live_entry" ] || fail "cleanup destroyed an entry owned by a live process"
[ ! -s "$STUB_DESTROY_LOG" ] || fail "cleanup invoked destroy for an entry owned by a live process"
assert_contains "$live_output" "in progress, skipped"
assert_contains "$live_output" "Cleanup summary: 1 selected entry skipped (exit status 3)"
live_run_dir=$(dirname "$(dirname "$live_entry")")
live_host=$(hostname)
live_process_start=$(ps -o lstart= -p $$ | sed \
    -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//')
[ "$(jq -r '.host' "$live_run_dir/run.json")" = "$live_host" ] || \
    fail "run metadata did not record the creating host"
[ "$(jq -r '.process_start_time // empty' "$live_run_dir/run.json")" = "$live_process_start" ] || \
    fail "run metadata did not record the trimmed creating-process start time"
[ "$(jq -r '.host' "$live_entry/meta.json")" = "$live_host" ] || \
    fail "entry metadata did not record the creating host"
usage_text=$(sed -n '1,70p' "$RUN_TESTS")
assert_contains "$usage_text" "Exit status 3"
assert_contains "$usage_text" "selected registry entries are skipped"
if live_runner_output=$(
    /bin/bash "$RUN_TESTS" --accounts 5-5 cleanup ec2_vpc/live.crn 2>&1
    ); then
    fail "run-tests.sh collapsed a live-run skip to success: $live_runner_output"
else
    live_runner_status=$?
fi
[ "$live_runner_status" -eq 3 ] || \
    fail "run-tests.sh returned $live_runner_status instead of skip status 3: $live_runner_output"
assert_contains "$live_runner_output" \
    "Cleanup summary: 1 selected entry skipped (exit status 3)"
pass "cleanup returns documented status 3 for a live creating process identity"

next_test
use_case_home "reused-live-pid"
: > "$STUB_DESTROY_LOG"
reused_pid_entry=$(new_live_entry "account-reused-pid" "ec2_vpc/reused-pid.crn")
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"vpc"}]}' > "$reused_pid_entry/.stub-state.json"
reused_pid_run_dir=$(dirname "$(dirname "$reused_pid_entry")")
jq '.process_start_time = "Mon Jan  1 00:00:00 1900"' \
    "$reused_pid_run_dir/run.json" > "$reused_pid_run_dir/run.json.tmp"
mv "$reused_pid_run_dir/run.json.tmp" "$reused_pid_run_dir/run.json"
reused_pid_output=$(carina_registry_cleanup --account "account-reused-pid") || \
    fail "cleanup treated a reused PID as live: $reused_pid_output"
[ ! -e "$reused_pid_entry" ] || fail "cleanup retained an entry whose PID start time changed"
[ "$(cat "$STUB_DESTROY_LOG")" = "account-reused-pid" ] || \
    fail "cleanup did not destroy the reused-PID entry"
pass "cleanup requires PID and process start time to identify a live run"

next_test
use_case_home "account-filter-before-live-run"
: > "$STUB_DESTROY_LOG"
live_unmatched_entry=$(new_live_entry "account-live" "ec2_vpc/live-unmatched.crn")
rm -f "$live_unmatched_entry/meta.json"
live_unmatched_output=$(carina_registry_cleanup \
    --account "some-other-account" --filter "some-other-fixture") || \
    fail "cleanup failed when no account matched: $live_unmatched_output"
[ "$live_unmatched_output" = "No registry entries match" ] || \
    fail "account filter ran after the liveness check: $live_unmatched_output"
[ -d "$live_unmatched_entry" ] || fail "cleanup removed a live entry from another account"
[ ! -s "$STUB_DESTROY_LOG" ] || fail "cleanup invoked destroy for another account"
pass "cleanup applies the path-derived account filter before liveness and metadata"

next_test
use_case_home "remote-run"
: > "$STUB_DESTROY_LOG"
remote_entry=$(new_entry "account-remote" "ec2_vpc/remote.crn")
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"vpc"}]}' > "$remote_entry/.stub-state.json"
remote_run_dir=$(dirname "$(dirname "$remote_entry")")
jq '.host = "remote.example.invalid"' "$remote_run_dir/run.json" \
    > "$remote_run_dir/run.json.tmp"
mv "$remote_run_dir/run.json.tmp" "$remote_run_dir/run.json"
jq '.host = "remote.example.invalid"' "$remote_entry/meta.json" \
    > "$remote_entry/meta.json.tmp"
mv "$remote_entry/meta.json.tmp" "$remote_entry/meta.json"
if remote_output=$(carina_registry_cleanup --account "account-remote" 2>&1); then
    fail "cleanup returned success after skipping a run from another host: $remote_output"
else
    remote_status=$?
fi
[ "$remote_status" -eq 3 ] || \
    fail "remote-host skip returned $remote_status instead of 3: $remote_output"
[ -d "$remote_entry" ] || fail "cleanup destroyed an entry created on another host"
[ ! -s "$STUB_DESTROY_LOG" ] || fail "cleanup invoked destroy for an entry created on another host"
assert_contains "$remote_output" "remote.example.invalid"
assert_contains "$remote_output" "different host"
assert_contains "$remote_output" "skipped"
assert_contains "$remote_output" "Cleanup summary: 1 selected entry skipped (exit status 3)"
pass "cleanup retains remote entries and returns skip status 3"

next_test
use_case_home "run-tests-cleanup-no-filter"
: > "$STUB_DESTROY_LOG"
: > "$STUB_CREDS_LOG"
runner_first_entry=$(new_entry "carina-test-009" "ec2_vpc/basic.crn" 0)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"vpc"}]}' > "$runner_first_entry/.stub-state.json"
runner_second_entry=$(new_entry "carina-test-009" "s3_bucket/basic.crn" 1)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"bucket"}]}' > "$runner_second_entry/.stub-state.json"
if ! runner_output=$(/bin/bash "$RUN_TESTS" --accounts 9-9 cleanup 2>&1); then
    fail "run-tests.sh cleanup without filters failed: $runner_output"
fi
[ ! -e "$runner_first_entry" ] || fail "unfiltered runner cleanup retained the first entry"
[ ! -e "$runner_second_entry" ] || fail "unfiltered runner cleanup retained the second entry"
[ "$(cat "$STUB_DESTROY_LOG")" = $'carina-test-009\ncarina-test-009' ] || \
    fail "unfiltered runner cleanup used the wrong account: $(cat "$STUB_DESTROY_LOG")"
[ "$(cat "$STUB_CREDS_LOG")" = $'carina-test-009\ncarina-test-009' ] || \
    fail "unfiltered runner cleanup used the wrong AWS_PROFILE: $(cat "$STUB_CREDS_LOG")"
pass "run-tests.sh cleanup without filters works under /bin/bash"

next_test
use_case_home "run-tests-cleanup-filter"
: > "$STUB_DESTROY_LOG"
: > "$STUB_CREDS_LOG"
runner_matching_entry=$(new_entry "carina-test-009" "ec2_vpc/basic.crn" 0)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"vpc"}]}' > "$runner_matching_entry/.stub-state.json"
runner_filtered_entry=$(new_entry "carina-test-009" "s3_bucket/basic.crn" 1)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"bucket"}]}' > "$runner_filtered_entry/.stub-state.json"
if ! runner_output=$(/bin/bash "$RUN_TESTS" --accounts 9-9 cleanup ec2_vpc 2>&1); then
    fail "run-tests.sh cleanup with a filter failed: $runner_output"
fi
[ ! -e "$runner_matching_entry" ] || fail "filtered runner cleanup retained the matching entry"
[ -d "$runner_filtered_entry" ] || fail "filtered runner cleanup removed the non-matching entry"
[ "$(cat "$STUB_DESTROY_LOG")" = "carina-test-009" ] || \
    fail "filtered runner cleanup used the wrong account: $(cat "$STUB_DESTROY_LOG")"
[ "$(cat "$STUB_CREDS_LOG")" = "carina-test-009" ] || \
    fail "filtered runner cleanup used the wrong AWS_PROFILE: $(cat "$STUB_CREDS_LOG")"
pass "run-tests.sh cleanup forwards a filter under /bin/bash"

next_test
use_case_home "run-tests-destroy-account"
: > "$STUB_DESTROY_LOG"
: > "$STUB_CREDS_LOG"
destroy_selected_entry=$(new_entry "carina-test-006" "ec2_eip/basic.crn" 0)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"eip"}]}' > "$destroy_selected_entry/.stub-state.json"
destroy_other_entry=$(new_entry "carina-test-007" "ec2_eip/basic.crn" 0)
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"eip"}]}' > "$destroy_other_entry/.stub-state.json"
if ! destroy_account_output=$(
    /bin/bash "$RUN_TESTS" --accounts 6-6 destroy ec2_eip/basic.crn 2>&1
    ); then
    fail "run-tests.sh destroy failed: $destroy_account_output"
fi
[ ! -e "$destroy_selected_entry" ] || \
    fail "run-tests.sh destroy retained the selected account entry"
[ -d "$destroy_other_entry" ] || \
    fail "run-tests.sh destroy removed an entry from another account"
[ "$(cat "$STUB_DESTROY_LOG")" = "carina-test-006" ] || \
    fail "run-tests.sh destroy used an unselected account: $(cat "$STUB_DESTROY_LOG")"
[ "$(cat "$STUB_CREDS_LOG")" = "carina-test-006" ] || \
    fail "run-tests.sh destroy used an unselected AWS_PROFILE"
pass "run-tests.sh destroy is limited to its selected account"

next_test
use_case_home "run-tests-apply-registration"
: > "$STUB_DESTROY_LOG"
: > "$STUB_CREDS_LOG"
: > "$STUB_STATE_LOG"
: > "$STUB_COMMAND_LOG"
if ! apply_runner_output=$(
    /bin/bash "$RUN_TESTS" --accounts 7-7 apply ec2_eip/basic.crn 2>&1
    ); then
    fail "run-tests.sh apply failed: $apply_runner_output"
fi
assert_contains "$apply_runner_output" "registered:"
apply_entry=$(find "$(carina_registry_runs_root)" -type d -name 'test_0' | head -1)
[ -n "$apply_entry" ] && [ -d "$apply_entry" ] || \
    fail "run-tests.sh apply did not retain a registered entry"
[ "$(jq -r '.account' "$apply_entry/meta.json")" = "carina-test-007" ] || \
    fail "run-tests.sh apply registered the wrong account"
[ "$(jq -r '.test' "$apply_entry/meta.json")" = "ec2_eip/basic.crn" ] || \
    fail "run-tests.sh apply registered the wrong fixture"
if ! apply_destroy_output=$(
    /bin/bash "$RUN_TESTS" --accounts 7-7 destroy ec2_eip/basic.crn 2>&1
    ); then
    fail "run-tests.sh destroy could not release the apply entry: $apply_destroy_output"
fi
[ ! -e "$apply_entry" ] || \
    fail "stub-destroy success did not release the apply entry"
[ "$(cat "$STUB_DESTROY_LOG")" = "carina-test-007" ] || \
    fail "apply entry was destroyed with the wrong account"
pass "run-tests.sh apply registers state that successful destroy releases"

next_test
use_case_home "run-tests-full-registration"
: > "$STUB_DESTROY_LOG"
: > "$STUB_CREDS_LOG"
: > "$STUB_STATE_LOG"
: > "$STUB_COMMAND_LOG"
if ! full_runner_output=$(
    /bin/bash "$RUN_TESTS" --accounts 8-8 full ec2_eip/basic.crn 2>&1
    ); then
    fail "run-tests.sh full failed: $full_runner_output"
fi
assert_contains "$full_runner_output" "Total: 1 passed, 0 failed (of 1)"
full_entry=$(tail -1 "$STUB_STATE_LOG")
[ -n "$full_entry" ] || fail "run-tests.sh full never state-checked a registry entry"
case "$full_entry" in
    "$(carina_registry_runs_root)"/*/carina-test-008/test_0) ;;
    *) fail "run-tests.sh full used an unexpected registry entry: $full_entry" ;;
esac
[ ! -e "$full_entry" ] || \
    fail "stub-destroy success did not release the full-cycle entry"
full_commands=$(cat "$STUB_COMMAND_LOG")
assert_contains "$full_commands" "apply --auto-approve $full_entry"
assert_contains "$full_commands" "plan --detailed-exitcode $full_entry"
assert_contains "$full_commands" "destroy --auto-approve $full_entry"
[ "$(cat "$STUB_DESTROY_LOG")" = "carina-test-008" ] || \
    fail "full-cycle entry was destroyed with the wrong account"
pass "run-tests.sh full registers and releases its entry after stub destroy"

next_test
use_case_home "run-tests-full-plan-changes"
: > "$STUB_DESTROY_LOG"
: > "$STUB_CREDS_LOG"
: > "$STUB_STATE_LOG"
: > "$STUB_COMMAND_LOG"
if full_plan_changes_output=$(
    STUB_PLAN_CHANGES_AFTER_APPLY=1 \
        /bin/bash "$RUN_TESTS" --accounts 8-8 full ec2_eip/basic.crn 2>&1
    ); then
    fail "run-tests.sh full ignored the injected post-apply plan changes"
else
    full_plan_changes_status=$?
fi
[ "$full_plan_changes_status" = "1" ] || \
    fail "full-cycle plan changes returned $full_plan_changes_status instead of 1"
assert_contains "$full_plan_changes_output" "FAIL (plan-verify) ec2_eip/basic.crn"
assert_contains "$full_plan_changes_output" "Post-apply plan detected changes"
assert_contains "$full_plan_changes_output" "stub plan changes after apply"
assert_contains "$full_plan_changes_output" "Total: 0 passed, 1 failed (of 1)"
full_plan_changes_entry=$(tail -1 "$STUB_STATE_LOG")
[ -n "$full_plan_changes_entry" ] || \
    fail "full-cycle plan changes never state-checked a registry entry"
case "$full_plan_changes_entry" in
    "$(carina_registry_runs_root)"/*/carina-test-008/test_0) ;;
    *) fail "full-cycle plan changes used an unexpected registry entry: $full_plan_changes_entry" ;;
esac
[ ! -e "$full_plan_changes_entry" ] || \
    fail "full-cycle plan changes did not release its registry entry"
full_plan_changes_commands=$(cat "$STUB_COMMAND_LOG")
assert_contains "$full_plan_changes_commands" "apply --auto-approve $full_plan_changes_entry"
assert_contains "$full_plan_changes_commands" "plan --detailed-exitcode $full_plan_changes_entry"
assert_contains "$full_plan_changes_commands" "destroy --auto-approve $full_plan_changes_entry"
[ "$(cat "$STUB_DESTROY_LOG")" = "carina-test-008" ] || \
    fail "full-cycle plan changes did not destroy once with the selected account"
[ "$(sort -u "$STUB_CREDS_LOG")" = "carina-test-008" ] || \
    fail "full-cycle plan changes did not consistently use the selected AWS_PROFILE"
pass "run-tests.sh full counts plan changes as a failure and destroys and releases its entry"

next_test
use_case_home "missing-meta"
missing_meta_entry=$(new_entry "account-c" "iam_role/basic.crn")
rm -f "$missing_meta_entry/meta.json"
if missing_meta_output=$(carina_registry_cleanup --account "account-c" 2>&1); then
    fail "cleanup accepted an entry with missing meta.json"
fi
assert_contains "$missing_meta_output" "$missing_meta_entry"
assert_contains "$missing_meta_output" "meta.json"
pass "cleanup rejects and names an entry with missing metadata"

next_test
use_case_home "invalid-meta"
invalid_meta_entry=$(new_entry "account-c" "iam_role/invalid.crn")
printf '%s\n' '{"schema":999}' > "$invalid_meta_entry/meta.json"
if invalid_meta_output=$(carina_registry_cleanup --account "account-c" 2>&1); then
    fail "cleanup accepted an entry with invalid meta.json"
fi
assert_contains "$invalid_meta_output" "$invalid_meta_entry"
assert_contains "$invalid_meta_output" "invalid meta.json"
pass "cleanup rejects and names an entry with invalid metadata"

next_test
use_case_home "unrelated-invalid-meta"
unrelated_invalid_entry=$(new_entry "account-filter" "s3_bucket/unrelated.crn")
printf '%s\n' \
    '{"schema":999,"account":"wrong-account","test":"s3_bucket/unrelated.crn"}' \
    > "$unrelated_invalid_entry/meta.json"
if ! unrelated_invalid_output=$(carina_registry_cleanup \
    --account "account-filter" --filter "ec2_vpc" 2>&1); then
    fail "filtered cleanup validated an unrelated entry: $unrelated_invalid_output"
fi
[ -d "$unrelated_invalid_entry" ] || fail "filtered cleanup removed an unrelated invalid entry"
pass "filtered cleanup ignores invalid metadata for an unrelated fixture"

next_test
use_case_home "filtered-orphaned-meta"
filtered_missing_meta_entry=$(new_entry "account-filter" "s3_bucket/missing.crn" 0)
rm -f "$filtered_missing_meta_entry/meta.json"
filtered_partial_meta_entry=$(new_entry "account-filter" "s3_bucket/partial.crn" 1)
printf '%s' '{"test":' > "$filtered_partial_meta_entry/meta.json"
if filtered_orphaned_output=$(carina_registry_cleanup \
    --account "account-filter" --filter "ec2_vpc" 2>&1); then
    fail "filtered cleanup returned success for metadata that could not be matched: $filtered_orphaned_output"
else
    filtered_orphaned_status=$?
fi
[ "$filtered_orphaned_status" -eq 3 ] || \
    fail "filtered cleanup returned $filtered_orphaned_status instead of skip status 3: $filtered_orphaned_output"
[ -d "$filtered_missing_meta_entry" ] || fail "filtered cleanup removed a meta-less entry"
[ -d "$filtered_partial_meta_entry" ] || fail "filtered cleanup removed a half-written entry"
assert_contains "$filtered_orphaned_output" "WARNING"
assert_contains "$filtered_orphaned_output" "$filtered_missing_meta_entry"
assert_contains "$filtered_orphaned_output" "$filtered_partial_meta_entry"
assert_contains "$filtered_orphaned_output" \
    "cannot be matched against the filter: meta.json is missing or unreadable"
assert_contains "$filtered_orphaned_output" \
    "Cleanup summary: 2 selected entries skipped (exit status 3)"
pass "filtered cleanup skips metadata that cannot be matched"

next_test
use_case_home "missing-main"
missing_main_entry=$(new_entry "account-d" "sqs_queue/basic.crn")
rm -f "$missing_main_entry/main.crn"
if missing_main_output=$(carina_registry_cleanup --account "account-d" 2>&1); then
    fail "cleanup accepted an entry with missing main.crn"
fi
assert_contains "$missing_main_output" "$missing_main_entry"
assert_contains "$missing_main_output" "main.crn"
pass "cleanup rejects and names an entry with missing configuration"

next_test
use_case_home "destroy-failure"
destroy_failure_entry=$(new_entry "account-e" "ec2_subnet/basic.crn")
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"subnet"}]}' > "$destroy_failure_entry/.stub-state.json"
: > "$destroy_failure_entry/.stub-destroy-fail"
if destroy_failure_output=$(carina_registry_cleanup --account "account-e" 2>&1); then
    fail "cleanup ignored a destroy failure"
else
    destroy_failure_status=$?
fi
[ "$destroy_failure_status" -eq 1 ] || \
    fail "destroy failure returned $destroy_failure_status instead of 1"
assert_contains "$destroy_failure_output" "$destroy_failure_entry"
assert_contains "$destroy_failure_output" "destroy"
[ -d "$destroy_failure_entry" ] || fail "destroy failure entry was removed"
pass "cleanup rejects and names an entry when destroy fails"

next_test
use_case_home "state-failure"
state_failure_entry=$(new_entry "account-f" "ec2_route/basic.crn")
printf '%s\n' '{"schema_version":1,"state":"present","resources":[{"identity":"route"}]}' > "$state_failure_entry/.stub-state.json"
: > "$state_failure_entry/.stub-state-error"
if state_failure_output=$(carina_registry_cleanup --account "account-f" 2>&1); then
    fail "cleanup ignored a state inspection failure"
fi
assert_contains "$state_failure_output" "$state_failure_entry"
assert_contains "$state_failure_output" "state check"
[ -d "$state_failure_entry" ] || fail "state failure entry was removed"
pass "cleanup retains and names an entry when state inspection fails"

next_test
use_case_home "no-match"
no_match_entry=$(new_entry "account-match" "s3_bucket/basic.crn")
no_account_match_output=$(carina_registry_cleanup --account "account-other") || \
    fail "cleanup failed when no account matched"
[ "$no_account_match_output" = "No registry entries match" ] || \
    fail "unexpected nonmatching-account output: $no_account_match_output"
no_fixture_match_output=$(carina_registry_cleanup \
    --account "account-match" --filter "ec2_vpc") || \
    fail "cleanup failed when no fixture matched"
[ "$no_fixture_match_output" = "No registry entries match" ] || \
    fail "unexpected nonmatching-fixture output: $no_fixture_match_output"
[ -d "$no_match_entry" ] || fail "nonmatching cleanup removed the registry entry"
pass "cleanup distinguishes nonmatching entries from an empty registry"

next_test
use_case_home "empty"
empty_output=$(carina_registry_cleanup) || fail "empty cleanup failed"
[ "$empty_output" = "No registered entries" ] || fail "unexpected empty-registry output: $empty_output"
pass "empty cleanup reports no registered entries"

echo "1..$TEST_COUNT"
