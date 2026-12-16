#!/bin/bash
# Credential expansion shared by runners and executable shims. Safe to source.

# Keep profile settings available to the AWS CLI.
with_account_profile() (
    set +x
    local account="${1:-}"
    if [ -z "$account" ]; then
        echo "ERROR: account profile is empty; cannot run AWS CLI" >&2
        exit 1
    fi
    shift

    unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN AWS_SECURITY_TOKEN
    unset AWS_CREDENTIAL_EXPIRATION AWS_DEFAULT_PROFILE
    unset _CARINA_ACCEPTANCE_CREDS_ACCOUNT
    AWS_PROFILE="$account" "$@"
)

_account_creds_export() {
    local account="${1:-}"
    if [ -z "$account" ]; then
        echo "ERROR: account profile is empty; cannot export credentials" >&2
        return 1
    fi

    unset AWS_PROFILE AWS_DEFAULT_PROFILE AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY
    unset AWS_SESSION_TOKEN AWS_SECURITY_TOKEN AWS_CREDENTIAL_EXPIRATION
    unset _CARINA_ACCEPTANCE_CREDS_ACCOUNT
    local credentials line rest
    if ! credentials=$(aws configure export-credentials --profile "$account" --format env); then
        echo "ERROR: cannot export credentials for profile $account; if the SSO session expired run: aws sso login --profile $account" >&2
        unset credentials line rest
        return 1
    fi

    # Export only credential assignments, without interpreting shell syntax.
    rest=$credentials
    while [ -n "$rest" ]; do
        line=${rest%%$'\n'*}
        if [ "$line" = "$rest" ]; then
            rest=
        else
            rest=${rest#*$'\n'}
        fi
        if [[ "$line" =~ ^export[[:space:]]+(AWS_ACCESS_KEY_ID|AWS_SECRET_ACCESS_KEY|AWS_SESSION_TOKEN|AWS_CREDENTIAL_EXPIRATION)=(.*)$ ]]; then
            export "${BASH_REMATCH[1]}=${BASH_REMATCH[2]}"
        fi
    done
    # Clear captures; Bash 3.2 makes BASH_REMATCH read-only.
    [[ '' =~ ^$ ]]
    unset credentials line rest
    if [ -z "${AWS_ACCESS_KEY_ID:-}" ] || [ -z "${AWS_SECRET_ACCESS_KEY:-}" ]; then
        echo "ERROR: exported credentials for profile $account are missing AWS_ACCESS_KEY_ID or AWS_SECRET_ACCESS_KEY" >&2
        return 1
    fi
    export _CARINA_ACCEPTANCE_CREDS_ACCOUNT="$account"
}

with_account_creds() (
    set +x
    _account_creds_export "${1:-}" || exit 1
    shift
    "$@"
)

_carina_shim_exec_isolated() {
    unset AWS_PROFILE AWS_DEFAULT_PROFILE
    export AWS_CONFIG_FILE=/dev/null AWS_SHARED_CREDENTIALS_FILE=/dev/null
    exec "$@"
}

carina_shim_exec() {
    set +x
    local real_bin="${1:-}"
    shift
    local shim_dir
    shim_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/bin" && pwd -P)"
    if [ -z "$real_bin" ] || [ ! -x "$real_bin" ] || [ -d "$real_bin" ] ||
       [ "$real_bin" -ef "$shim_dir/carina" ] || [ "$real_bin" -ef "$shim_dir/carina-previous" ]; then
        echo 'ERROR: carina must be invoked through $CARINA_BIN (the account-credentials shim); source acceptance-tests/shared/_helpers.sh or run-tests.sh' >&2
        exit 2
    fi
    if [ "${1:-}" != --version ] && [ -n "${AWS_PROFILE:-}" ]; then
        _account_creds_export "$AWS_PROFILE" || exit 1
    elif [ -z "${_CARINA_ACCEPTANCE_CREDS_ACCOUNT:-}" ]; then
        unset AWS_ACCESS_KEY_ID AWS_SECRET_ACCESS_KEY AWS_SESSION_TOKEN AWS_SECURITY_TOKEN
        unset AWS_CREDENTIAL_EXPIRATION
    fi
    _carina_shim_exec_isolated "$real_bin" "$@"
}

carina_install_account_creds_shim() {
    local shim_dir real_dir
    shim_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/bin" && pwd -P)" || {
        echo "ERROR: cannot resolve CARINA_BIN shim directory" >&2
        return 1
    }
    if [ "${CARINA_BIN:-}" -ef "$shim_dir/carina" ]; then
        carina() { "$CARINA_BIN" "$@"; }
        export -f carina
        return 0
    fi
    if [[ "${CARINA_BIN:-}" != */* ]] && [ ! -f "${CARINA_BIN:-}" ]; then
        CARINA_BIN="$(type -P "${CARINA_BIN:-}")" || {
            echo "ERROR: cannot resolve CARINA_BIN command" >&2
            return 1
        }
    fi
    real_dir="$(cd "$(dirname "$CARINA_BIN")" && pwd -P)" || {
        echo "ERROR: cannot resolve CARINA_BIN directory" >&2
        return 1
    }
    CARINA_BIN="$real_dir/$(basename "$CARINA_BIN")"
    export _CARINA_ACCEPTANCE_REAL_BIN="$CARINA_BIN"
    export CARINA_BIN="$shim_dir/carina"
    carina() { "$CARINA_BIN" "$@"; }
    export -f carina
}

carina_install_previous_account_creds_shim() {
    local shim_dir real_dir
    shim_dir="$(cd "$(dirname "${BASH_SOURCE[0]}")/bin" && pwd -P)" || {
        echo "ERROR: cannot resolve CARINA_PREVIOUS_BIN shim directory" >&2
        return 1
    }
    if [ "${CARINA_PREVIOUS_BIN:-}" -ef "$shim_dir/carina-previous" ]; then
        return 0
    fi
    if [[ "${CARINA_PREVIOUS_BIN:-}" != */* ]] && [ ! -f "${CARINA_PREVIOUS_BIN:-}" ]; then
        CARINA_PREVIOUS_BIN="$(type -P "${CARINA_PREVIOUS_BIN:-}")" || {
            echo "ERROR: cannot resolve CARINA_PREVIOUS_BIN command" >&2
            return 1
        }
    fi
    real_dir="$(cd "$(dirname "$CARINA_PREVIOUS_BIN")" && pwd -P)" || {
        echo "ERROR: cannot resolve CARINA_PREVIOUS_BIN directory" >&2
        return 1
    }
    CARINA_PREVIOUS_BIN="$real_dir/$(basename "$CARINA_PREVIOUS_BIN")"
    export _CARINA_ACCEPTANCE_PREVIOUS_REAL_BIN="$CARINA_PREVIOUS_BIN"
    export CARINA_PREVIOUS_BIN="$shim_dir/carina-previous"
}
