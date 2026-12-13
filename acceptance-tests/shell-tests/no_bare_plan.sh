#!/bin/bash
# Reject direct plan invocations outside the shared verification helper.
# Usage: no_bare_plan.sh [ROOT]

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "${1:-$SCRIPT_DIR/..}" && pwd)"
failed=0

while IFS= read -r -d '' script; do
    if ! awk '
        /^[[:space:]]*#/ { next }
        /CARINA_BIN"?[[:space:]]+plan([[:space:]]|$)/ {
            if ($0 ~ /# plan-verify-check: allow [[:space:]]*[^[:space:]]/) {
                next
            }
            printf "%s:%d: %s\n", FILENAME, FNR, $0
            failed = 1
        }
        END { exit failed }
    ' "$script"; then
        failed=1
    fi
done < <(find "$ROOT" \
    \( -path "$ROOT/shell-tests" -o -path "$ROOT/shared/tests" \) -prune -o \
    -type f -name '*.sh' ! -path "$ROOT/shared/_plan_verify.sh" -print0)

if [ "$failed" -ne 0 ]; then
    echo "no_bare_plan: use carina_plan_verify / run_plan_verify_step for post-apply verification, or add '# plan-verify-check: allow <reason>' when the plan is not a post-apply verification." >&2
    exit 1
fi

echo "no_bare_plan: OK"
