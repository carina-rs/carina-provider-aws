#!/usr/bin/env bash
# Download AWS Smithy model JSON files for testing.
# Models are cached by revision under tests/fixtures/smithy/ and gitignored.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
FIXTURE_DIR="$("$SCRIPT_DIR/smithy-models-dir.sh")"
REV="${FIXTURE_DIR##*/}"

mkdir -p "$FIXTURE_DIR"

BASE_URL="https://raw.githubusercontent.com/aws/api-models-aws/$REV/models"

download() {
    local name="$1"
    local path="$2"
    local dest="$FIXTURE_DIR/${name}.json"
    if [ -f "$dest" ]; then
        echo "Already downloaded: $dest"
    else
        echo "Downloading $name model..."
        # Publish only complete downloads so a failed request cannot poison the cache.
        local temporary http_status curl_status delay
        temporary="$(mktemp "$dest.XXXXXX")"
        # Not curl --retry: with --retry-max-time and a long Retry-After, the curl on
        # GitHub's ubuntu-26.04 runners exited 0 on a 503 (seen 2026-12-27).
        for delay in 1 2 4 8 16 give-up; do
            curl_status=0
            http_status="$(curl -fsSL -w '%{http_code}' "$BASE_URL/$path" -o "$temporary")" || curl_status=$?
            [ "$curl_status" -ne 0 ] || break
            # Only transient statuses are retried; a 404 for a wrong revision fails at once.
            case "$delay:$http_status" in
                give-up:*) ;;
                *:408|*:429|*:500|*:502|*:503|*:504)
                    echo "  HTTP $http_status, retrying in ${delay}s" >&2
                    sleep "$delay"
                    continue ;;
            esac
            rm -f "$temporary"
            return "$curl_status"
        done
        mv "$temporary" "$dest"
        echo "  -> $dest ($(du -h "$dest" | cut -f1))"
    fi
}

download "ec2"           "ec2/service/2016-11-15/ec2-2016-11-15.json"
download "account"       "account/service/2021-02-01/account-2021-02-01.json"
download "s3"            "s3/service/2006-03-01/s3-2006-03-01.json"
download "sts"           "sts/service/2011-06-15/sts-2011-06-15.json"
download "organizations" "organizations/service/2016-11-28/organizations-2016-11-28.json"
download "route53"       "route-53/service/2013-04-01/route-53-2013-04-01.json"
download "iam"           "iam/service/2010-05-08/iam-2010-05-08.json"
download "cloudwatchlogs" "cloudwatch-logs/service/2014-03-28/cloudwatch-logs-2014-03-28.json"
download "identitystore"  "identitystore/service/2020-06-15/identitystore-2020-06-15.json"
download "acm"            "acm/service/2015-12-08/acm-2015-12-08.json"
download "sqs"            "sqs/service/2012-11-05/sqs-2012-11-05.json"

echo "Done."
