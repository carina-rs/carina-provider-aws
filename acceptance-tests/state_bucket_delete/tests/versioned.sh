#!/bin/bash
# Test: bucket-delete --force empties multiple pages of versions and markers.
# shellcheck source=../../shared/_helpers.sh
source "$(dirname "$0")/../../shared/_helpers.sh"
# shellcheck source=_helpers.sh
source "$SCRIPT_DIR/tests/_helpers.sh"

echo "Test: state_bucket_delete versioned (carina#4749)"
echo ""

create_fixture versioned versioned.crn

echo "  step2: upload 600 keys twice, then delete 100 keys"
upload_objects 600 'first upload'
upload_objects 600 'second upload with different, longer contents'
with_account_creds aws s3 rm "s3://$BUCKET/delete/" --recursive \
    --region "$REGION" --only-show-errors
read_version_counts
required_step "assert: 1,200 versions and 100 delete markers" \
    test "$VERSION_COUNT:$MARKER_COUNT" = "1200:100"
required_step "assert: versions + delete markers > 1,000" test "$TOTAL_COUNT" -gt 1000

prepare_probe
required_step "step4: delete non-empty state bucket" \
    with_account_creds "$CARINA_BIN" state bucket-delete --force "$BUCKET" .

finish_bucket_test
