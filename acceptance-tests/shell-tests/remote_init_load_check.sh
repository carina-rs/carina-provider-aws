#!/bin/bash
# Test remote-init load classification without carina, AWS, or network access.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck source=acceptance-tests/remote_init/load_check.sh
source "$SCRIPT_DIR/../remote_init/load_check.sh"
TEST_TMP="$(mktemp -d)"
trap 'rm -rf "$TEST_TMP"' EXIT

check_result() {
    local name="$1" status="$2" expected="$3" actual
    cat >"$TEST_TMP/validate.out"
    actual="$(classify_load_result "$status" "$TEST_TMP/validate.out")"
    if [ "$actual" != "$expected" ]; then
        printf 'FAIL: %s: expected %s, got %s\n' "$name" "$expected" "$actual" >&2
        cat "$TEST_TMP/validate.out" >&2
        exit 1
    fi
    printf 'PASS: %s\n' "$name"
}

check_result successful_validation 0 loaded <<'EOF'
Validating...
✓ 0 resources validated successfully.
EOF

check_result captured_older_wit 1 expected_mismatch <<'EOF'
Validating...
Incompatible provider WIT package carina:provider@0.3.0; host requires carina:provider@0.5.0 (protocol 30); rebuild the provider against the current carina protocol
Provider: aws
Artifact: ./.carina/providers/file/provider/provider.wasm
provider resolved from file:///tmp/p28/provider.wasm; file providers are not controlled by carina-providers.lock
Error: provider aws: failed to canonicalize enum attribute `region`: Validation failed: unresolved enum identifier `aws.Region.ap_northeast_1` survived canonicalization
Error: Incompatible provider WIT package carina:provider@0.3.0; host requires carina:provider@0.5.0 (protocol 30); rebuild the provider against the current carina protocol
Error: Provider: aws
Error: Artifact: ./.carina/providers/file/provider/provider.wasm
Error: provider resolved from file:///tmp/p28/provider.wasm; file providers are not controlled by carina-providers.lock
EOF

check_result older_protocol 1 expected_mismatch <<'EOF'
provider 'aws' was built against protocol version 29 but this host requires at least version 30; rebuild the provider against the current carina protocol
Error: provider 'aws' was built against protocol version 29 but this host requires at least version 30; rebuild the provider against the current carina protocol
EOF

check_result newer_wit 1 failed <<'EOF'
Incompatible provider WIT package carina:provider@0.6.0; host requires carina:provider@0.5.0 (protocol 30); upgrade Carina
EOF

check_result newer_protocol 1 failed <<'EOF'
provider 'aws' was built against protocol version 31 but this host supports up to version 30; upgrade carina to load this provider
EOF

check_result unrelated_load_error 1 failed <<'EOF'
Error: provider aws: failed to read provider binary: No such file or directory
EOF

check_result success_wins_over_older_diagnostic 0 loaded <<'EOF'
Validating...
Incompatible provider WIT package carina:provider@0.3.0; host requires carina:provider@0.5.0 (protocol 30); rebuild the provider against the current carina protocol
✓ 0 resources validated successfully.
EOF

check_result error_prefixed_older_wit 1 expected_mismatch <<'EOF'
Error: Incompatible provider WIT package carina:provider@0.3.0; host requires carina:provider@0.5.0 (protocol 30); rebuild the provider against the current carina protocol
EOF

check_result error_prefixed_older_protocol 1 expected_mismatch <<'EOF'
Error: provider 'aws' was built against protocol version 29 but this host requires at least version 30; rebuild the provider against the current carina protocol
EOF

check_result wit_without_rebuild_instruction 1 failed <<'EOF'
Incompatible provider WIT package carina:provider@0.3.0; host requires carina:provider@0.5.0 (protocol 30)
EOF

check_result protocol_without_rebuild_instruction 1 failed <<'EOF'
provider 'aws' was built against protocol version 29 but this host requires at least version 30
EOF

check_result rebuild_instruction_without_older_diagnostic 1 failed <<'EOF'
Error: rebuild the provider against the current carina protocol
EOF

check_result diagnostic_fragments_on_separate_lines 1 failed <<'EOF'
Incompatible provider WIT package carina:provider@0.3.0; host requires carina:provider@0.5.0 (protocol 30);
rebuild the provider against the current carina protocol
EOF

printf 'remote_init_load_check: OK\n'
