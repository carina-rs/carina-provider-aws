#!/bin/bash
# Classify validate results using the host's complete older-provider diagnostics.

classify_load_result() {
    local status="$1" output_file="$2"
    if [ "$status" -eq 0 ]; then
        printf 'loaded\n'
    elif grep -Eq \
        -e "^(Error: )?Incompatible provider WIT package carina:provider@[^;[:space:]]+; host requires carina:provider@[^[:space:]]+ \(protocol [0-9]+\); rebuild the provider against the current carina protocol$" \
        -e "^(Error: )?provider '[^']+' was built against protocol version [0-9]+ but this host requires at least version [0-9]+; rebuild the provider against the current carina protocol$" \
        "$output_file"; then
        printf 'expected_mismatch\n'
    else
        printf 'failed\n'
    fi
}
