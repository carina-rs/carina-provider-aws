#!/bin/bash
# Test: bucket-delete --force empties more than one page of unversioned objects.
# shellcheck source=../../shared/_helpers.sh
source "$(dirname "$0")/../../shared/_helpers.sh"
# shellcheck source=_helpers.sh
source "$SCRIPT_DIR/tests/_helpers.sh"

echo "Test: state_bucket_delete unversioned (carina#4749)"
echo ""

create_fixture unversioned unversioned.crn

echo "  step2: upload 1,100 objects"
upload_objects 1100 'first upload'
with_account_creds aws s3api list-objects-v2 --bucket "$BUCKET" \
    --region "$REGION" --page-size 1000 --output json > "$TEMP_DIR/objects.json"
OBJECT_COUNT=$(jq '(.Contents // []) | length' "$TEMP_DIR/objects.json")
echo "  Objects: $OBJECT_COUNT"
required_step "assert: 1,100 objects uploaded" test "$OBJECT_COUNT" -eq 1100

prepare_probe
required_step "step4: delete non-empty state bucket" \
    with_account_creds "$CARINA_BIN" state bucket-delete --force "$BUCKET" .

finish_bucket_test
