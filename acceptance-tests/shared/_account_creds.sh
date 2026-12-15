#!/bin/bash
# Credential expansion shared by runners and executable shims. Safe to source.

with_account_creds() (
    set +x
    local account="${1:-}"
    if [ -z "$account" ]; then
        echo "ERROR: account profile is empty; cannot export credentials" >&2
        exit 1
    fi
    shift

    unset AWS_PROFILE AWS_DEFAULT_PROFILE AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY
    unset AWS_SESSION_TOKEN AWS_SECURITY_TOKEN AWS_CREDENTIAL_EXPIRATION
    local credentials line
    if ! credentials=$(aws configure export-credentials --profile "$account" --format env); then
        echo "ERROR: cannot export credentials for profile $account; if the SSO session expired run: aws sso login --profile $account" >&2
        exit 1
    fi

    # Export only credential assignments, without interpreting shell syntax.
    while IFS= read -r line || [ -n "$line" ]; do
        if [[ "$line" =~ ^export[[:space:]]+(AWS_ACCESS_KEY_ID|AWS_SECRET_ACCESS_KEY|AWS_SESSION_TOKEN|AWS_CREDENTIAL_EXPIRATION)=(.*)$ ]]; then
            export "${BASH_REMATCH[1]}=${BASH_REMATCH[2]}"
        fi
    done <<< "$credentials"
    if [ -z "${AWS_ACCESS_KEY_ID:-}" ] || [ -z "${AWS_SECRET_ACCESS_KEY:-}" ]; then
        echo "ERROR: exported credentials for profile $account are missing AWS_ACCESS_KEY_ID or AWS_SECRET_ACCESS_KEY" >&2
        exit 1
    fi
    unset credentials line
    "$@"
)

carina_shim_exec() {
    local real_bin="${1:-}"
    shift
    local shim_dir
    shim_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/bin" && pwd -P)"
    if [ -z "$real_bin" ] || [ ! -x "$real_bin" ] || [ -d "$real_bin" ] ||
       [ "$real_bin" -ef "$shim_dir/carina" ] || [ "$real_bin" -ef "$shim_dir/carina-previous" ]; then
        echo 'ERROR: carina must be invoked through $CARINA_BIN (the account-credentials shim); source acceptance-tests/shared/_helpers.sh or run-tests.sh' >&2
        exit 2
    fi
    if [ -n "${AWS_PROFILE:-}" ]; then
        local status=0
        with_account_creds "$AWS_PROFILE" "$real_bin" "$@" || status=$?
        exit "$status"
    fi
    unset AWS_PROFILE AWS_DEFAULT_PROFILE
    exec "$real_bin" "$@"
}

carina_install_account_creds_shim() {
    local shim_dir real_dir
    shim_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/bin" && pwd -P)" || return 1
    if [ "${CARINA_BIN:-}" -ef "$shim_dir/carina" ]; then
        return 0
    fi
    if [[ "$CARINA_BIN" != */* ]] && [ ! -f "$CARINA_BIN" ]; then
        CARINA_BIN="$(type -P "$CARINA_BIN")" || return 1
    fi
    real_dir="$(cd "$(dirname "$CARINA_BIN")" && pwd -P)" || return 1
    CARINA_BIN="$real_dir/$(basename "$CARINA_BIN")"
    export _CARINA_ACCEPTANCE_REAL_BIN="$CARINA_BIN"
    export CARINA_BIN="$shim_dir/carina"
}

carina_install_previous_account_creds_shim() {
    local shim_dir real_dir
    shim_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/bin" && pwd -P)" || return 1
    if [ "${CARINA_PREVIOUS_BIN:-}" -ef "$shim_dir/carina-previous" ]; then
        return 0
    fi
    if [[ "$CARINA_PREVIOUS_BIN" != */* ]] && [ ! -f "$CARINA_PREVIOUS_BIN" ]; then
        CARINA_PREVIOUS_BIN="$(type -P "$CARINA_PREVIOUS_BIN")" || return 1
    fi
    real_dir="$(cd "$(dirname "$CARINA_PREVIOUS_BIN")" && pwd -P)" || return 1
    CARINA_PREVIOUS_BIN="$real_dir/$(basename "$CARINA_PREVIOUS_BIN")"
    export _CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN="$CARINA_PREVIOUS_BIN"
    export CARINA_PREVIOUS_BIN="$shim_dir/carina-previous"
}
