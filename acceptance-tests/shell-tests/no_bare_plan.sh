#!/bin/bash
# Reject direct plans and require plan verification in scripts that apply.
# Usage: no_bare_plan.sh [ROOT]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${1:-$SCRIPT_DIR/..}" && pwd)"
failed=0

while IFS= read -r -d '' script; do
    if ! awk '
        BEGIN {
            invocation = "(^|[[:space:];|&()])(\"?[$](CARINA_BIN|[{]CARINA_BIN[}])\"?|carina)[[:space:]]+"
        }
        function check_line(line, line_number) {
            if (line ~ /^[[:space:]]*#/) {
                return
            }

            if (line ~ invocation "apply([[:space:]]|$)" ||
                line ~ /(^|[[:space:];|&()])run_step[[:space:]].*["\047]apply["\047]([[:space:];|&()]|$)/) {
                applies = 1
            }
            if (line ~ /(^|[[:space:];|&()])(run_plan_verify_step|run_plan_verify|carina_plan_verify|carina_plan_verify_report)([[:space:]]|$)/) {
                verifies = 1
            }

            if (line ~ invocation "plan([[:space:]]|$)" &&
                line !~ /# plan-verify-check: allow [[:space:]]*[^[:space:]]/) {
                printf "%s:%d: %s\n", FILENAME, line_number, line
                failed = 1
            }
        }
        {
            if (!continued) {
                line_number = FNR
                line = ""
                # A comment ending in a backslash does not continue a command.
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
            if (applies && !verifies) {
                printf "%s: applies but never plan-verifies\n", FILENAME
                failed = 1
            }
            exit failed
        }
    ' "$script"; then
        failed=1
    fi
done < <(find "$ROOT" \
    \( -path "$ROOT/shell-tests" -o -path "$ROOT/shared/tests" \) -prune -o \
    -type f -name '*.sh' ! -path "$ROOT/shared/_plan_verify.sh" -print0)

if [ "$failed" -ne 0 ]; then
    echo "no_bare_plan: use carina_plan_verify / run_plan_verify_step for post-apply verification, or add '# plan-verify-check: allow <reason>' when the plan is not a post-apply verification." >&2
    echo "no_bare_plan: every script that applies must also call a plan-verify helper." >&2
    exit 1
fi

echo "no_bare_plan: OK"
