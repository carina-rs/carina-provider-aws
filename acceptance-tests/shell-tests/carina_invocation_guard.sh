#!/bin/bash
# Keep carina invocations behind the shared credential shim.
# Usage: carina_invocation_guard.sh [ROOT]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${1:-$SCRIPT_DIR/..}" && pwd)"
failed=0

while IFS= read -r -d '' script; do
    relative_path="${script#"$ROOT/"}"
    # This file contains the guard's deliberately invalid fixture strings.
    [ "$relative_path" != shell-tests/carina_invocation_guard_test.sh ] || continue
    if ! awk -v path="$relative_path" '
        BEGIN {
            test_script = path ~ /^(shell-tests|shared\/tests)\//
            real_reference = "_CARINA_ACCEPTANCE_" "(PREVIOUS_)?REAL_BIN"
            real_allowed = path == "shared/_account_creds.sh" || path ~ /^shared\/bin\// ||
                path == "shell-tests/account_creds.sh" || path == "shell-tests/previous_release.sh"
            # These existing tests assign fake binaries or resolve the CLI under test.
            fake_assignment = path == "shell-tests/account_creds.sh" ||
                path == "shell-tests/multi_step_runners.sh" || path == "shell-tests/previous_release.sh" ||
                path == "shell-tests/plan_verify_helpers.sh" || path == "shell-tests/state_helpers.sh" ||
                path == "shell-tests/trusted_local_provider.sh" ||
                path == "shell-tests/no_credentials_fails_fast.sh" || path == "shared/tests/run_registry_test.sh"
        }
        function reject(number, reason) {
            printf "%s:%d: %s\n", FILENAME, number, reason
            failed = 1
        }
        function check_line(line, number) {
            if (line ~ /^[[:space:]]*#/) {
                return
            }
            sub(/[[:space:]]+#.*$/, "", line)
            if ((path == "run-tests.sh" || path == "shared/_helpers.sh" || path == "remote_init/run.sh") &&
                line ~ /^if \[ -z "\$\{CARINA_BIN:-\}" \]; then$/) {
                resolution = 1
                resolution_depth = 0
            }
            if (resolution && line ~ /^[[:space:]]*if[[:space:]]/) {
                resolution_depth++
            }
            if (path == "shared/_account_creds.sh" && line ~ /^carina_install_account_creds_shim\(\) \{$/) {
                installer = 1
            }

            if (path != "shared/_account_creds.sh" &&
                (line ~ /(^|[[:space:];])with_account_creds[[:space:]]*\([[:space:]]*\)/ ||
                 line ~ /(^|[[:space:];])function[[:space:]]+with_account_creds([[:space:](]|$)/)) {
                reject(number, "with_account_creds must be defined only in shared/_account_creds.sh")
            }
            if (!real_allowed && line ~ real_reference) {
                reject(number, "real carina binary references must stay behind the credential shim")
            }
            if (!test_script && line !~ /^[[:space:]]*(echo|printf)[[:space:]].*ERROR:/ &&
                line ~ /(^|[[:space:];|&()])AWS_PROFILE[+]?=/) {
                reject(number, "AWS_PROFILE command assignments bypass credential expansion")
            }
            if (line ~ /(^|[[:space:];|&()])CARINA_BIN[+]?=/ && !fake_assignment && !resolution && !installer &&
                line !~ /^[[:space:]]*local CARINA[_]BIN="\$CARINA_PREVIOUS_BIN"[[:space:]]*$/ &&
                !(path == "remote_init/run.sh" &&
                  (line ~ /^CARINA_BIN="\$\(command -v "\$CARINA_BIN"\)"([[:space:]]*\|\|[[:space:]]*fatal "[^"]*")?[[:space:]]*$/ ||
                   line ~ /^[[:space:]]*CARINA_BIN="\$\(pwd\)\/\$CARINA_BIN"$/))) {
                reject(number, "CARINA_BIN assignment outside resolution or shim installation")
            }

            if (resolution && line ~ /^[[:space:]]*fi([[:space:];]|$)/) {
                resolution_depth--
                if (resolution_depth == 0) {
                    resolution = 0
                }
            }
            if (line ~ /^\}[[:space:]]*$/) {
                installer = 0
            }
        }
        {
            if (!continued) {
                line_number = FNR
                line = ""
                if ($0 ~ /^[[:space:]]*#/) {
                    next
                }
            }
            physical_line = $0
            continued = sub(/\\$/, "", physical_line)
            line = line physical_line
            if (!continued) {
                check_line(line, line_number)
            }
        }
        END {
            if (continued) {
                check_line(line, line_number)
            }
            exit failed
        }
    ' "$script"; then
        failed=1
    fi
done < <(find "$ROOT" -type f \( -name '*.sh' -o -path "$ROOT/shared/bin/*" \) -print0)

if [ "$failed" -ne 0 ]; then
    echo 'carina_invocation_guard: use the shared credential helper and $CARINA_BIN shim.' >&2
    exit 1
fi

echo 'carina_invocation_guard: OK'
