#!/bin/bash
# Lint for common bypasses only; the runtime shim (shared/_account_creds.sh) is the guarantee.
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
    # Scan bytewise so UTF-8 diagnostic fixtures also work with macOS awk.
    if ! LC_ALL=C awk -v path="$relative_path" '
        BEGIN {
            test_script = path ~ /^(shell-tests|shared\/tests)\//
            credential_script = path == "shared/_account_creds.sh" || path ~ /^shared\/bin\//
            real_reference = "_CARINA_ACCEPTANCE_" "((PREVIOUS_)?REAL_BIN|CREDS_ACCOUNT)"
            real_allowed = path == "shared/_account_creds.sh" || path ~ /^shared\/bin\// ||
                path == "shell-tests/account_creds.sh" || path == "shell-tests/previous_release.sh"
            # These existing tests assign fake binaries or resolve the CLI under test.
            fake_assignment = path == "shell-tests/account_creds.sh" ||
                path == "shell-tests/multi_step_runners.sh" || path == "shell-tests/previous_release.sh" ||
                path == "shell-tests/plan_verify_helpers.sh" || path == "shell-tests/state_helpers.sh" ||
                path == "shell-tests/trusted_local_provider.sh" ||
                path == "shell-tests/no_credentials_fails_fast.sh" || path == "shared/tests/run_registry_test.sh"
            literal_allowed = real_allowed || fake_assignment || path == "shell-tests/no_bare_plan_test.sh"
            previous_assignment = fake_assignment || path == "shared/_account_creds.sh" ||
                path == "shared/_previous_release.sh"
            profile_helper = "with_account_" "profile"
            quote = sprintf("%c", 39)
            binary_literal = "/" "carina" "([[:space:]\"`" quote ";|&)<>}]|$)"
        }
        function reject(number, reason) {
            printf "%s:%d: %s\n", FILENAME, number, reason
            failed = 1
        }
        function assigns(line, name) {
            return line ~ ("(^|[^[:alnum:]_])" name "[+]?=") ||
                line ~ ("(^|[[:space:];|&()])printf[[:space:]]+-v[[:space:]]+[\"" quote "]?" name "([\"" quote "[:space:];]|$)") ||
                line ~ ("(^|[[:space:];|&()])read[[:space:]]+([^;|&()]*[[:space:]])?[\"" quote "]?" name "([\"" quote "[:space:];]|$)")
        }
        function without_trailing_comment(line, quoting, i, char, unquoted_space) {
            for (i = 1; i <= length(line); i++) {
                char = substr(line, i, 1)
                if (char == "\\" && quoting != quote) {
                    i++
                } else if (char == quote && quoting != "\"") {
                    quoting = quoting == quote ? "" : quote
                } else if (char == "\"" && quoting != quote) {
                    quoting = quoting == "\"" ? "" : "\""
                } else if (char == "#" && quoting == "" && unquoted_space) {
                    return substr(line, 1, i - 1)
                }
                unquoted_space = quoting == "" && char ~ /[[:space:]]/
            }
            return line
        }
        # Hide quoted text while retaining command substitutions.
        function command_text(line, result, quoting, i, char, depth, outer) {
            for (i = 1; i <= length(line); i++) {
                char = substr(line, i, 1)
                if (char == "\\" && quoting != quote) {
                    result = result "x"
                    i++
                } else if (char == quote && quoting != "\"") {
                    quoting = quoting == quote ? "" : quote
                    result = result "x"
                } else if (char == "\"" && quoting != quote) {
                    quoting = quoting == "\"" ? "" : "\""
                    result = result "x"
                } else if (quoting == quote) {
                    result = result "x"
                } else if (char == "$" && substr(line, i + 1, 1) == "(") {
                    outer[++depth] = quoting
                    quoting = ""
                    result = result " ( "
                    i++
                } else if (quoting == "\"") {
                    result = result "x"
                } else {
                    if (char == "(" && depth) {
                        outer[++depth] = ""
                    } else if (char == ")" && depth) {
                        quoting = outer[depth]
                        delete outer[depth--]
                    }
                    result = result char
                }
            }
            return result
        }
        function bare_carina(line, text, words, count, i, word, start, wrapper, skip) {
            text = command_text(line)
            gsub(/[;|&(){}]/, " & ", text)
            count = split(text, words, /[[:space:]]+/)
            start = 1
            for (i = 1; i <= count; i++) {
                word = words[i]
                if (word == "") {
                    continue
                }
                if (word ~ /^[;|&(){}]$/) {
                    start = 1
                    wrapper = ""
                    skip = 0
                    continue
                }
                if (!start) {
                    continue
                }
                if (skip) {
                    skip = 0
                    continue
                }
                if (word == "carina") {
                    return 1
                }
                if (word ~ /^(then|do|else|if|elif|while|until|!|exec|env|command|time|timeout|nohup|nice|xargs|sudo)$/) {
                    wrapper = word
                    continue
                }
                if (word ~ /^[[:alpha:]_][[:alnum:]_]*[+]?=/) {
                    continue
                }
                if (wrapper == "env" && word ~ /^(-u|--unset|-C|--chdir)$/ ||
                    wrapper == "exec" && word == "-a" ||
                    wrapper == "timeout" && word ~ /^(-s|--signal|-k|--kill-after)$/ ||
                    wrapper == "nice" && word ~ /^(-n|--adjustment)$/ ||
                    wrapper == "xargs" && word ~ /^(-E|-I|-J|-L|-n|-P|-s)$/ ||
                    wrapper == "sudo" && word ~ /^(-u|--user|-g|--group|-h|--host|-p|--prompt|-C|-T|-R|-D|-r|-t)$/) {
                    skip = 1
                    continue
                }
                if (wrapper == "command" && word ~ /^-[vV]$/) {
                    start = 0
                    continue
                }
                if (wrapper ~ /^(exec|env|command|time|timeout|nohup|nice|xargs|sudo)$/ && word ~ /^-/) {
                    continue
                }
                if (wrapper == "timeout") {
                    wrapper = ""
                    continue
                }
                start = 0
            }
            return 0
        }
        function check_line(line, number, profile_line) {
            if (line ~ /^[[:space:]]*#/) {
                return
            }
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
                reject(number, "real carina binary or credential marker references must stay behind the credential shim")
            }
            if (!test_script && path != "shared/_account_creds.sh" &&
                line !~ /^[[:space:]]*(echo|printf)[[:space:]]+"[^"]*"[[:space:]]*(>&2)?[[:space:]]*$/ &&
                (assigns(line, "AWS_PROFILE") || assigns(line, "AWS_DEFAULT_PROFILE") ||
                 line ~ /(^|[[:space:];|&()])(export[[:space:]]+|(declare|typeset)[[:space:]]+-x[[:space:]]+)([^;|&()]*[[:space:]])?["\047]?AWS_(DEFAULT_)?PROFILE(["\047[:space:];|&()]|$)/)) {
                reject(number, "AWS_PROFILE command assignments bypass credential expansion")
            }
            if (assigns(line, "CARINA_BIN") && !fake_assignment && !resolution && !installer &&
                line !~ /^[[:space:]]*local CARINA[_]BIN="\$CARINA_PREVIOUS_BIN"[[:space:]]*$/ &&
                !(path == "remote_init/run.sh" &&
                  (line ~ /^CARINA[_]BIN="\$\(command -v "\$CARINA_BIN"\)"([[:space:]]*\|\|[[:space:]]*fatal "[^"]*")?[[:space:]]*$/ ||
                   line ~ /^[[:space:]]*CARINA[_]BIN="\$\(pwd\)\/\$CARINA_BIN"$/))) {
                reject(number, "CARINA_BIN assignment outside resolution or shim installation")
            }
            if (assigns(line, "CARINA_PREVIOUS_BIN") && !previous_assignment) {
                reject(number, "CARINA_PREVIOUS_BIN assignment outside previous release or shim installation")
            }
            if (!literal_allowed && !resolution && line ~ binary_literal) {
                reject(number, "literal carina paths must stay inside binary resolution")
            }
            if (!literal_allowed && (bare_carina(line) || line ~ /`[[:space:]]*carina([[:space:]`]|$)/)) {
                reject(number, "bare carina commands bypass the credential shim")
            }
            profile_line = without_trailing_comment(line)
            if (profile_line ~ profile_helper && profile_line ~ /CARINA/) {
                reject(number, "with_account_" "profile must not invoke CARINA")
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
            if (credential_script && index($0, "<<")) {
                reject(FNR, "credential helpers must not contain <<")
            }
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
    echo "carina_invocation_guard: use the shared credential helper and \$CARINA_BIN shim." >&2
    exit 1
fi

echo 'carina_invocation_guard: OK'
