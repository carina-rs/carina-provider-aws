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
        local temporary
        temporary="$(mktemp "$dest.XXXXXX")"
        # curl retries 408, 429, 500, 502, 503 and 504, waiting 1, 2, 4, 8 and 16 seconds
        # unless Retry-After says otherwise. A 404 for a wrong revision fails at once.
        curl -fsSL --retry 5 --retry-max-time 120 "$BASE_URL/$path" -o "$temporary" || {
            local curl_status=$?
            rm -f "$temporary"
            return "$curl_status"
        }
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
