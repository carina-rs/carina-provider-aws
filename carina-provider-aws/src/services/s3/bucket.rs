use crate::helpers::AttributeChange;
#[cfg(test)]
use std::collections::HashMap;

use indexmap::IndexMap;

use carina_aws_types::Partition;
use carina_core::provider::{AppliedIdentifier, ProviderDirectives, ReadOutcome};
use carina_core::provider::{BoxFuture, ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, DataSource, NoPlaceholder, Resource, ResourceId,
    SnapshotState, State, Value,
};
use carina_core::schema::CompiledResourceSchema;

use crate::AwsProvider;
use crate::error_helpers::api_error_with_meta;
use crate::helpers::{RetryPolicy, retry_aws_operation};
use crate::provider::AwsCreateAttempt;
use crate::read_model::found_data_source_read;
use crate::read_model::{AwsReadError, classify_own_read_error};
use crate::read_model::{empty_map_value, found_managed_read};
use crate::read_models_generated::{S3BucketDataSourceReadModel, S3BucketReadModel};
use crate::s3_delete::VersionedObjectId;
use crate::send_models_generated::{S3BucketCreateInput, S3BucketUpdateInput};

/// Both listed versions and delete markers must name a version before deletion.
fn s3_cleanup_identifier(
    id: &ResourceId,
    key: Option<&str>,
    version_id: Option<&str>,
) -> ProviderResult<VersionedObjectId> {
    let version_id = version_id.ok_or_else(|| {
        ProviderError::api_error(format!(
            "Cannot empty S3 bucket: ListObjectVersions entry for '{}' is missing a version ID",
            key.unwrap_or("<unknown key>")
        ))
        .for_resource(id.clone())
    })?;
    let key = key.ok_or_else(|| {
        ProviderError::api_error(
            "Cannot empty S3 bucket: ListObjectVersions entry is missing a key",
        )
        .for_resource(id.clone())
    })?;
    Ok(VersionedObjectId::new(key, version_id))
}

/// The complete read-only projection shared by managed and data-source
/// reads of an S3 bucket.
struct S3BucketReadOnlyOutputs {
    arn: String,
    region: String,
    bucket_domain_name: String,
    bucket_regional_domain_name: String,
    hosted_zone_id: Option<String>,
}

impl S3BucketReadOnlyOutputs {
    /// Consume the projection as one unit so neither read path selects a
    /// different subset of outputs.
    #[cfg(test)]
    fn into_attributes(self) -> HashMap<String, Value> {
        let mut attributes = HashMap::from([
            (
                "arn".to_string(),
                Value::Concrete(ConcreteValue::String(self.arn.into())),
            ),
            (
                "region".to_string(),
                Value::Concrete(ConcreteValue::String(self.region.into())),
            ),
            (
                "bucket_domain_name".to_string(),
                Value::Concrete(ConcreteValue::String(self.bucket_domain_name.into())),
            ),
            (
                "bucket_regional_domain_name".to_string(),
                Value::Concrete(ConcreteValue::String(
                    self.bucket_regional_domain_name.into(),
                )),
            ),
        ]);

        // A miss must omit the attribute rather than break resource management. This
        // remains the safety net for regions AWS adds after the table was fetched;
        // China and other partitions with unverified website zone IDs are omitted.
        if let Some(hosted_zone_id) = self.hosted_zone_id {
            attributes.insert(
                "hosted_zone_id".to_string(),
                Value::Concrete(ConcreteValue::String(hosted_zone_id.into())),
            );
        }

        attributes
    }
}

/// Compute every read-only output exposed by both views of `s3.Bucket`.
fn s3_bucket_read_only_outputs(bucket: &str, region: &str) -> S3BucketReadOnlyOutputs {
    let partition = Partition::from_region(region);
    let partition_id = partition.id();
    let dns_suffix = partition.dns_suffix();
    let bucket_regional_domain_name = format!("{bucket}.s3.{region}.{dns_suffix}");
    // Use the global domain only in the commercial partition. GovCloud's separate
    // namespace and China's endpoint guidance require regional names:
    // https://docs.aws.amazon.com/govcloud-us/latest/UserGuide/govcloud-s3.html
    // https://aws.amazon.com/blogs/networking-and-content-delivery/programmatically-deploying-cloudfront-distributions-in-aws-china-regions/
    let bucket_domain_name = match partition {
        Partition::Aws => format!("{bucket}.s3.{dns_suffix}"),
        Partition::AwsCn
        | Partition::AwsUsGov
        | Partition::AwsIso
        | Partition::AwsIsoB
        | Partition::AwsIsoE
        | Partition::AwsIsoF
        | Partition::AwsEusc => bucket_regional_domain_name.clone(),
    };
    S3BucketReadOnlyOutputs {
        arn: format!("arn:{partition_id}:s3:::{bucket}"),
        region: region.to_string(),
        bucket_domain_name,
        bucket_regional_domain_name,
        hosted_zone_id: s3_hosted_zone_id(region).ok().map(str::to_string),
    }
}

fn normalize_bucket_location(region: Option<&str>) -> String {
    // Older HeadBucket responses can omit `x-amz-bucket-region`. Normalize an
    // absent/empty value to us-east-1 and preserve S3's legacy EU alias.
    match region {
        None | Some("") => "us-east-1",
        Some("EU") => "eu-west-1",
        Some(region) => region,
    }
    .to_string()
}

fn create_bucket_location_constraint(provider_region: &str) -> Option<&str> {
    (provider_region != "us-east-1").then_some(provider_region)
}

impl AwsProvider {
    /// Read an S3 bucket
    pub(crate) async fn read_s3_bucket(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
    ) -> Result<ReadOutcome, AwsReadError> {
        let applied_identifier = identifier;
        let name = identifier.as_str();

        match self.s3_client.head_bucket().bucket(name).send().await {
            Ok(output) => {
                // `HeadBucketOutput::bucket_region()` exposes the response's
                // `x-amz-bucket-region`. AWS's vendored Smithy model deprecates
                // GetBucketLocation for this purpose, so using this response avoids
                // another API round trip and another IAM permission.
                let region = normalize_bucket_location(output.bucket_region());
                let S3BucketReadOnlyOutputs {
                    arn,
                    region,
                    bucket_domain_name,
                    bucket_regional_domain_name,
                    hosted_zone_id,
                } = s3_bucket_read_only_outputs(name, &region);
                let tags = self.read_s3_bucket_tags(id, name).await?;

                let model = S3BucketReadModel {
                    bucket: crate::read_model::applied_identifier_value(identifier),
                    arn: Value::Concrete(ConcreteValue::String(arn.into())),
                    region: Value::Concrete(ConcreteValue::String(region.into())),
                    bucket_domain_name: Value::Concrete(ConcreteValue::String(
                        bucket_domain_name.into(),
                    )),
                    bucket_regional_domain_name: Value::Concrete(ConcreteValue::String(
                        bucket_regional_domain_name.into(),
                    )),
                    hosted_zone_id: hosted_zone_id.map(|hosted_zone_id| {
                        Value::Concrete(ConcreteValue::String(hosted_zone_id.into()))
                    }),
                    tags,
                };
                found_managed_read(id, applied_identifier, model)
            }
            Err(err) => {
                // Handle bucket not found
                use carina_aws_types::sdk::s3::error::SdkError;

                let error_kind = match &err {
                    SdkError::ServiceError(service_err) => {
                        let status = service_err.raw().status().as_u16();
                        classify_head_bucket_status(status, service_err.err().is_not_found())
                    }
                    _ => HeadBucketErrorKind::Other,
                };

                match error_kind {
                    HeadBucketErrorKind::NotFound => Ok(ReadOutcome::not_found(id.clone())),
                    HeadBucketErrorKind::AccessDenied => Err(ProviderError::api_error(format!(
                        "Access denied for bucket '{}'. This may indicate insufficient IAM \
                         permissions or the bucket is owned by a different AWS account.",
                        name
                    ))
                    .for_resource(id.clone())
                    .into()),
                    HeadBucketErrorKind::Other => {
                        Err(s3_read_error(id, "Failed to read bucket", err))
                    }
                }
            }
        }
    }

    /// Create an S3 bucket
    pub(crate) async fn create_s3_bucket<A: AwsCreateAttempt>(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        schema: &CompiledResourceSchema,
        attempt: A,
    ) -> Result<A::Step, A::Verdict> {
        let input = match S3BucketCreateInput::decode(resource, schema) {
            Ok(input) => input,
            Err(error) => return Err(attempt.not_created(error)),
        };
        let sent = input.sent();
        let crate::send_models_generated::S3BucketCreateParts {
            bucket: bucket_name,
            bucket_namespace,
            tags,
        } = input.into_parts();
        let bucket_name = bucket_name.into_inner();
        let bucket_namespace = bucket_namespace.into_inner();
        let tags = tags.into_inner();
        let tags = crate::send_model::optional_tags_value(tags);
        let identifier = match crate::helpers::applied_identifier(
            &resource.id,
            "s3.CreateBucket",
            bucket_name.clone(),
        ) {
            Ok(identifier) => identifier,
            Err(error) => return Err(attempt.not_created(error)),
        };

        // Create bucket
        let mut req = self.s3_client.create_bucket().bucket(&bucket_name);

        if let Some(namespace) = bucket_namespace {
            req = req.bucket_namespace(carina_aws_types::sdk::s3::types::BucketNamespace::from(
                namespace.as_str(),
            ));
        }

        // `region` is a read-only output, not a placement input. Derive the
        // LocationConstraint only from the provider region even if a caller supplies
        // that attribute while carina-core still permits read-only writes (carina#3766).
        if let Some(region) = create_bucket_location_constraint(&self.region) {
            use carina_aws_types::sdk::s3::types::{
                BucketLocationConstraint, CreateBucketConfiguration,
            };
            let constraint = BucketLocationConstraint::from(region);
            let config = CreateBucketConfiguration::builder()
                .location_constraint(constraint)
                .build();
            req = req.create_bucket_configuration(config);
        }

        // ObjectLock / ObjectOwnership / ACL / Grants moved to standalone
        // resources (s3.BucketAcl, s3.BucketOwnershipControls). The bucket
        // here is identity-only.

        // Retry transient errors such as OperationAborted (HTTP 409) which
        // S3 returns when CreateBucket races a recent DeleteBucket for the
        // same name — the control plane clears after ~60–90s. See #156.
        let rid = resource.id.clone();
        let result =
            retry_aws_operation(&self.diagnostics, RetryPolicy::default(), || req.clone()).await;
        if let Err(error) = result {
            return Err(attempt.not_created(
                api_error_with_meta("Failed to create bucket", error).for_resource(rid),
            ));
        }
        let issued = attempt.issued(identifier.clone(), sent);

        // Set tags
        if let Err(error) = self
            .write_s3_bucket_tags(&resource.id, &bucket_name, tags.as_ref())
            .await
        {
            return Err(self.failed_issued(&resource.id, issued, error).await);
        }

        // Return state after creation
        let outcome = self.read_s3_bucket(&resource.id, &identifier).await;
        let completion = self.create_outcome_from_read(
            &resource.id,
            identifier,
            resource.resolved_attributes(),
            outcome,
        );
        self.finish_issued(
            issued,
            completion,
            carina_provider_protocol::PollRequest {
                finality: carina_provider_protocol::PollFinality::Continue,
            },
        )
    }

    /// Update an S3 bucket
    pub(crate) async fn update_s3_bucket(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        from: &SnapshotState,
        to: &crate::helpers::UpdateResource,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let bucket_name = identifier.as_str();

        let input = S3BucketUpdateInput::decode(to)?;
        let crate::send_models_generated::S3BucketUpdateParts { tags } = input.into_parts();
        let tags = tags.into_inner();

        self.apply_s3_bucket_tags(&id, bucket_name, tags, from)
            .await?;

        Ok(self.read_s3_bucket(&id, identifier).await)
    }

    /// Delete an S3 bucket, honoring lifecycle.force_delete
    pub(crate) async fn delete_s3_bucket(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        directives: &ProviderDirectives,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        // If force_delete is enabled, empty the bucket before deletion
        if directives.force_delete() {
            self.empty_s3_bucket(&id, identifier).await?;
        }

        retry_aws_operation(&self.diagnostics, RetryPolicy::default(), || {
            let client = &self.s3_client;
            client.delete_bucket().bucket(identifier)
        })
        .await
        .map_err(|e| api_error_with_meta("Failed to delete bucket", e).for_resource(id.clone()))?;
        Ok(())
    }

    /// Empty an S3 bucket by deleting all objects and versions
    async fn empty_s3_bucket(&self, id: &ResourceId, bucket_name: &str) -> ProviderResult<()> {
        let mut key_marker: Option<String> = None;
        let mut version_id_marker: Option<String> = None;

        loop {
            let mut req = self
                .s3_client
                .list_object_versions()
                .bucket(bucket_name)
                .max_keys(1000);
            if let Some(ref km) = key_marker {
                req = req.key_marker(km);
            }
            if let Some(ref vim) = version_id_marker {
                req = req.version_id_marker(vim);
            }

            let response = req.send().await.map_err(|e| {
                api_error_with_meta("Failed to list object versions", e).for_resource(id.clone())
            })?;

            let mut objects_to_delete = Vec::new();

            // Collect versions
            for version in response.versions() {
                objects_to_delete.push(s3_cleanup_identifier(
                    id,
                    version.key(),
                    version.version_id(),
                )?);
            }

            // Collect delete markers
            for marker in response.delete_markers() {
                objects_to_delete.push(s3_cleanup_identifier(
                    id,
                    marker.key(),
                    marker.version_id(),
                )?);
            }

            // Batch delete (max 1000 per request)
            if !objects_to_delete.is_empty() {
                self.s3_client
                    .delete_objects(bucket_name, objects_to_delete)
                    .await
                    .map_err(|e| {
                        api_error_with_meta("Failed to delete objects", *e).for_resource(id.clone())
                    })?;
            }

            if response.is_truncated() == Some(true) {
                key_marker = response.next_key_marker().map(|s| s.to_string());
                version_id_marker = response.next_version_id_marker().map(|s| s.to_string());
            } else {
                break;
            }
        }

        Ok(())
    }

    /// Read S3 bucket tags
    async fn read_s3_bucket_tags(
        &self,
        id: &ResourceId,
        identifier: &str,
    ) -> Result<Value, AwsReadError> {
        match self
            .s3_client
            .get_bucket_tagging()
            .bucket(identifier)
            .send()
            .await
        {
            Ok(output) => {
                let mut tag_map: IndexMap<String, Value> = IndexMap::new();
                for tag in output.tag_set() {
                    tag_map.insert(
                        tag.key().to_string(),
                        Value::Concrete(ConcreteValue::String(tag.value().to_string().into())),
                    );
                }
                Ok(Value::Concrete(ConcreteValue::Map(tag_map)))
            }
            Err(err) => {
                if !is_s3_not_configured_error(&err, "NoSuchTagSet") {
                    return Err(s3_read_error(id, "Failed to read bucket tagging", err));
                }
                Ok(empty_map_value())
            }
        }
    }

    /// Apply tag changes: delete bucket tagging on removal when tags existed
    /// in state, otherwise put the desired tag set.
    async fn apply_s3_bucket_tags(
        &self,
        id: &ResourceId,
        bucket_name: &str,
        change: AttributeChange<Option<crate::send_model::Tags>>,
        from: &SnapshotState,
    ) -> ProviderResult<()> {
        match change {
            AttributeChange::Removed
            | AttributeChange::Set(None)
            | AttributeChange::Unchanged(None) => {
                if from.attributes.contains_key("tags") {
                    self.s3_client
                        .delete_bucket_tagging()
                        .bucket(bucket_name)
                        .send()
                        .await
                        .map_err(|error| {
                            api_error_with_meta("Failed to delete bucket tags", error)
                                .for_resource(id.clone())
                        })?;
                }
            }
            AttributeChange::Set(Some(tags)) | AttributeChange::Unchanged(Some(tags)) => {
                let value = crate::send_model::optional_tags_value(Some(tags));
                self.write_s3_bucket_tags(id, bucket_name, value.as_ref())
                    .await?;
            }
        }
        Ok(())
    }

    /// Write S3 bucket tags
    pub(crate) async fn write_s3_bucket_tags(
        &self,
        id: &ResourceId,
        identifier: &str,
        tags: Option<&Value>,
    ) -> ProviderResult<()> {
        if let Some(Value::Concrete(ConcreteValue::Map(tag_map))) = tags {
            use carina_aws_types::sdk::s3::types::{Tag, Tagging};
            let tags: Vec<Tag> = tag_map
                .iter()
                .filter_map(|(k, v)| {
                    if let Value::Concrete(ConcreteValue::String(val)) = v {
                        Some(
                            Tag::builder()
                                .key(k)
                                .value(val.expose_plaintext())
                                .build()
                                .ok()?,
                        )
                    } else {
                        None
                    }
                })
                .collect();

            let tagging = Tagging::builder()
                .set_tag_set(Some(tags))
                .build()
                .map_err(|e| {
                    ProviderError::api_error_caused_by("Failed to build tagging", e)
                        .for_resource(id.clone())
                })?;

            self.s3_client
                .put_bucket_tagging()
                .bucket(identifier)
                .tagging(tagging)
                .send()
                .await
                .map_err(|e| {
                    api_error_with_meta("Failed to put bucket tags", e).for_resource(id.clone())
                })?;
        }

        Ok(())
    }

    /// Read `s3.Bucket` as a data source. Looks the bucket up by name (the
    /// required `bucket` input) via `HeadBucket`, then computes the
    /// Terraform-parity attributes (`arn`,
    /// `bucket_domain_name`, `bucket_regional_domain_name`,
    /// `hosted_zone_id`).
    ///
    /// Wired into `DataSourceLookups` via
    /// `data_source_lookups::DataSourceLookups`.
    pub(crate) fn do_read_s3_bucket_data_source(
        &self,
        resource: &DataSource<
            impl Clone + Send + Sync + 'static,
            NoPlaceholder,
            AbsoluteBindingAddress,
            impl Clone + Send + Sync + 'static,
        >,
    ) -> BoxFuture<'_, ProviderResult<State>> {
        let resource = resource.clone();
        Box::pin(async move {
            let bucket = match resource.get_attr("bucket") {
                Some(Value::Concrete(ConcreteValue::String(s))) => s.expose_plaintext().to_string(),
                _ => {
                    return Err(ProviderError::invalid_input("`bucket` is required")
                        .for_resource(resource.id.clone()));
                }
            };

            // 1. HeadBucket — existence check. Reuses the Managed-side
            //    classifier so the access-denied / not-found / other split
            //    is consistent. For a DataSource lookup the user explicitly
            //    asked to read this bucket, so missing bucket is an error
            //    (unlike read_s3_bucket which returns ReadOutcome::NotFound).
            let output = self
                .s3_client
                .head_bucket()
                .bucket(&bucket)
                .send()
                .await
                .map_err(|err| {
                    use carina_aws_types::sdk::s3::error::SdkError;
                    let kind = match &err {
                        SdkError::ServiceError(svc) => classify_head_bucket_status(
                            svc.raw().status().as_u16(),
                            svc.err().is_not_found(),
                        ),
                        _ => HeadBucketErrorKind::Other,
                    };
                    match kind {
                        HeadBucketErrorKind::NotFound => {
                            ProviderError::not_found(format!("Bucket '{bucket}' not found"))
                                .for_resource(resource.id.clone())
                        }
                        HeadBucketErrorKind::AccessDenied => ProviderError::api_error(format!(
                            "Access denied for bucket '{bucket}'. This may indicate \
                             insufficient IAM permissions or the bucket is owned by a \
                             different AWS account."
                        ))
                        .for_resource(resource.id.clone()),
                        HeadBucketErrorKind::Other => {
                            api_error_with_meta("Failed to head bucket", err)
                                .for_resource(resource.id.clone())
                        }
                    }
                })?;

            // 2. Derive the region from HeadBucket's `x-amz-bucket-region` and
            //    use the same complete output projection as the managed read path.
            let region = normalize_bucket_location(output.bucket_region());
            let S3BucketReadOnlyOutputs {
                arn,
                region,
                bucket_domain_name,
                bucket_regional_domain_name,
                hosted_zone_id,
            } = s3_bucket_read_only_outputs(&bucket, &region);
            found_data_source_read(
                &resource.id,
                Some(&bucket),
                S3BucketDataSourceReadModel {
                    bucket: Value::Concrete(ConcreteValue::String(bucket.clone().into())),
                    arn: Some(Value::Concrete(ConcreteValue::String(arn.into()))),
                    region: Some(Value::Concrete(ConcreteValue::String(region.into()))),
                    bucket_domain_name: Some(Value::Concrete(ConcreteValue::String(
                        bucket_domain_name.into(),
                    ))),
                    bucket_regional_domain_name: Some(Value::Concrete(ConcreteValue::String(
                        bucket_regional_domain_name.into(),
                    ))),
                    hosted_zone_id: hosted_zone_id
                        .map(|value| Value::Concrete(ConcreteValue::String(value.into()))),
                },
            )
        })
    }
}

/// AWS region → S3 website-endpoint hosted zone ID.
///
/// Source (fetched 2026-08-15; GovCloud verified 2026-11-03):
/// https://docs.aws.amazon.com/general/latest/gr/s3.html
/// "Amazon S3 website endpoints and HostedZone IDs" table.
/// Covers commercial and GovCloud regions. China is not covered because this
/// source does not publish its website hosted zone IDs; unverified IDs are omitted.
/// Other isolated partitions also remain unverified.
const S3_HOSTED_ZONE_IDS: &[(&str, &str)] = &[
    ("us-east-1", "Z3AQBSTGFYJSTF"),
    ("us-east-2", "Z2O1EMRO9K5GLX"),
    ("us-west-1", "Z2F56UZL2M1ACD"),
    ("us-west-2", "Z3BJ6K6RIION7M"),
    ("us-gov-east-1", "Z2NIFVYYW2VKV1"),
    ("us-gov-west-1", "Z31GFT0UA1I2HV"),
    ("af-south-1", "Z2OSFR5PIJ8TYW"),
    ("ap-east-1", "ZNB98KWMFR0R6"),
    ("ap-east-2", "Z064739330DAH7WJVOO93"),
    ("ap-south-1", "Z11RGJOFQNVJUP"),
    ("ap-south-2", "Z02976202B4EZMXIPMXF7"),
    ("ap-northeast-1", "Z2M4EHUR26P7ZW"),
    ("ap-northeast-2", "Z3W03O7B5YMIYP"),
    ("ap-northeast-3", "Z2YQB5RD63NC85"),
    ("ap-southeast-1", "Z3O0J2DXBE1FTB"),
    ("ap-southeast-2", "Z1WCIGYICN2BYD"),
    ("ap-southeast-3", "Z01846753K324LI26A3VV"),
    ("ap-southeast-4", "Z0312387243XT5FE14WFO"),
    ("ap-southeast-5", "Z08660063OXLMA7F1FJHU"),
    ("ap-southeast-6", "Z05686083R66JX5C163TC"),
    ("ap-southeast-7", "Z0031014GXUMRZG6I14G"),
    ("ca-central-1", "Z1QDHH18159H29"),
    ("ca-west-1", "Z03565811Z33SLEZTHOUL"),
    ("eu-central-1", "Z21DNDUVLTQW6Q"),
    ("eu-central-2", "Z030506016YDQGETNASS"),
    ("eu-west-1", "Z1BKCTXD74EZPE"),
    ("eu-west-2", "Z3GKZC51ZF0DB4"),
    ("eu-west-3", "Z3R1K369G5AVDG"),
    ("eu-north-1", "Z3BAZG2TWCNX0D"),
    ("eu-south-1", "Z2OPA49AB41N7K"),
    ("eu-south-2", "Z0081959F7139GRJC19J"),
    ("il-central-1", "Z09640613K4A3MN55U7GU"),
    ("mx-central-1", "Z057606446ZNVQJJ8WOP"),
    ("me-central-1", "Z06143092I8HRXZRUZROF"),
    ("me-south-1", "Z1MPMWCPA7YB62"),
    ("sa-east-1", "Z7KQH4QJS55SO"),
];

pub(crate) fn s3_hosted_zone_id(region: &str) -> Result<&'static str, String> {
    S3_HOSTED_ZONE_IDS
        .iter()
        .find_map(|(candidate, hosted_zone_id)| (*candidate == region).then_some(*hosted_zone_id))
        .ok_or_else(|| format!("Unknown S3 region: '{region}'"))
}

/// Result of classifying an S3 HeadBucket error.
#[derive(Debug, PartialEq)]
enum HeadBucketErrorKind {
    /// Bucket does not exist (301 redirect to wrong region, or 404 not found).
    NotFound,
    /// Access denied (403) - could be permissions issue or bucket owned by another account.
    AccessDenied,
    /// Other error that should be propagated.
    Other,
}

/// Classify an HTTP status code from a HeadBucket error.
///
/// This is extracted as a pure function to enable unit testing.
fn classify_head_bucket_status(status: u16, is_not_found_error: bool) -> HeadBucketErrorKind {
    if is_not_found_error || status == 301 || status == 404 {
        HeadBucketErrorKind::NotFound
    } else if status == 403 {
        HeadBucketErrorKind::AccessDenied
    } else {
        HeadBucketErrorKind::Other
    }
}

/// Classify a failed S3 read call whose bucket is the resource's own identifier.
/// `NoSuchBucket` means the resource keyed by this bucket is gone; every other error,
/// including a sub-configuration being absent, stays a provider error.
pub(crate) fn s3_read_error<E>(
    id: &ResourceId,
    context: &'static str,
    err: carina_aws_types::sdk::s3::error::SdkError<E>,
) -> AwsReadError
where
    E: std::error::Error
        + crate::aws_operation::DecidedOperationError
        + aws_smithy_types::error::metadata::ProvideErrorMetadata
        + aws_smithy_types::retry::ProvideErrorKind
        + Send
        + Sync
        + 'static,
{
    // Seen on S3 (ap-northeast-1, 2026-12): GetBucketTagging returned 404 NoSuchBucket
    // for a bucket HeadBucket still reported (carina-rs/carina-provider-aws#738).
    // Measured ap-northeast-1, 2026-12-15: GetBucketTagging, GetPublicAccessBlock,
    // and GetBucketPolicy return NoSuchBucket for missing buckets.
    // The other Get* reads routed here (ACL, CORS, encryption, lifecycle, logging,
    // notification, object lock, ownership controls, replication, versioning, and
    // website) already mapped NoSuchBucket to not-found at each call site before
    // #738; they were not re-measured on 2026-12-15.
    classify_own_read_error(id, context, err, |error| {
        aws_smithy_types::error::metadata::ProvideErrorMetadata::code(error) == Some("NoSuchBucket")
    })
}

/// Check if an S3 SDK error is a "not configured" error that should be silently ignored.
pub(crate) fn is_s3_not_configured_error<
    E: carina_aws_types::sdk::s3::error::ProvideErrorMetadata,
>(
    err: &carina_aws_types::sdk::s3::error::SdkError<E>,
    expected_code: &str,
) -> bool {
    use carina_aws_types::sdk::s3::error::SdkError;
    match err {
        SdkError::ServiceError(service_err) => service_err.err().code() == Some(expected_code),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[cfg(not(target_arch = "wasm32"))]
    mod cleanup {
        use super::*;
        use std::collections::VecDeque;
        use std::sync::{Arc, Mutex};

        use aws_smithy_runtime_api::client::http::{
            HttpConnector, HttpConnectorFuture, SharedHttpConnector, http_client_fn,
        };
        use aws_smithy_runtime_api::client::orchestrator::{HttpRequest, HttpResponse};
        use aws_smithy_types::body::SdkBody;

        #[derive(Clone, Debug)]
        struct CleanupConnector {
            listings: Arc<Mutex<VecDeque<String>>>,
            requests: Arc<Mutex<Vec<(String, String)>>>,
        }

        impl CleanupConnector {
            fn new(listings: impl IntoIterator<Item = String>) -> Self {
                Self {
                    listings: Arc::new(Mutex::new(listings.into_iter().collect())),
                    requests: Arc::default(),
                }
            }

            fn provider(&self) -> AwsProvider {
                let connector = self.clone();
                let http_client =
                    http_client_fn(move |_, _| SharedHttpConnector::new(connector.clone()));
                let bounded = crate::BoundedSdkConfig::for_test_http_client(
                    http_client,
                    "https://example.test",
                );
                AwsProvider::from_sdk_config(
                    "us-east-1".to_string(),
                    Vec::new(),
                    Vec::new(),
                    &bounded,
                )
            }

            fn requests(&self) -> Vec<(String, String)> {
                self.requests.lock().expect("requests lock").clone()
            }
        }

        impl HttpConnector for CleanupConnector {
            fn call(&self, request: HttpRequest) -> HttpConnectorFuture {
                let uri = request.uri().to_string();
                let body = String::from_utf8_lossy(request.body().bytes().unwrap_or_default())
                    .into_owned();
                self.requests
                    .lock()
                    .expect("requests lock")
                    .push((uri.clone(), body));
                let body = if uri.contains("versions") {
                    self.listings
                        .lock()
                        .expect("listings lock")
                        .pop_front()
                        .expect("unexpected ListObjectVersions request")
                } else {
                    assert!(uri.contains("delete"), "unexpected request: {uri}");
                    r#"<DeleteResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"/>"#.to_string()
                };
                HttpConnectorFuture::new(async move {
                    let mut response = HttpResponse::new(
                        200.try_into().expect("valid status"),
                        SdkBody::from(body),
                    );
                    response
                        .headers_mut()
                        .insert("content-type", "application/xml");
                    Ok(response)
                })
            }
        }

        fn listing(entries: &str, pagination: &str) -> String {
            format!(
                r#"<ListVersionsResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/">{entries}{pagination}</ListVersionsResult>"#
            )
        }

        #[tokio::test]
        async fn s3_cleanup_rejects_entries_without_version_id_before_deleting() {
            for entry in ["Version", "DeleteMarker"] {
                let connector = CleanupConnector::new([listing(
                    &format!(
                        "<Version><Key>valid</Key><VersionId>v1</VersionId></Version>\
                         <{entry}><Key>missing-version</Key></{entry}>"
                    ),
                    "<IsTruncated>false</IsTruncated>",
                )]);
                let id = ResourceId::pending_with_provider("aws", "s3.Bucket", None);
                let result = connector.provider().empty_s3_bucket(&id, "cleanup").await;

                let requests = connector.requests();
                assert_eq!(
                    requests.len(),
                    1,
                    "{entry}: only listing may reach the connector"
                );
                assert!(requests[0].0.contains("versions"));
                let error = result.expect_err("missing version ID must fail cleanup");
                let error =
                    carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(
                        error,
                    );
                let message = error.to_string();
                assert!(message.contains("version ID"), "{message}");
                assert!(message.contains("missing-version"), "{message}");
            }
        }

        #[tokio::test]
        async fn s3_cleanup_deletes_versions_and_markers_including_null_across_pages() {
            let connector = CleanupConnector::new([
                listing(
                    "<Version><Key>object</Key><VersionId>v1</VersionId></Version>\
                     <DeleteMarker><Key>deleted</Key><VersionId>m1</VersionId></DeleteMarker>",
                    "<IsTruncated>true</IsTruncated><NextKeyMarker>next</NextKeyMarker>\
                     <NextVersionIdMarker>v2</NextVersionIdMarker>",
                ),
                listing(
                    "<Version><Key>unversioned</Key><VersionId>null</VersionId></Version>",
                    "<IsTruncated>false</IsTruncated>",
                ),
            ]);
            let id = ResourceId::pending_with_provider("aws", "s3.Bucket", None);
            connector
                .provider()
                .empty_s3_bucket(&id, "cleanup")
                .await
                .expect("versioned cleanup succeeds");

            let requests = connector.requests();
            assert_eq!(requests.len(), 4);
            assert!(requests[0].0.contains("versions"));
            assert!(requests[1].0.contains("delete"));
            assert!(
                requests[1]
                    .1
                    .contains("<Key>object</Key><VersionId>v1</VersionId>")
            );
            assert!(
                requests[1]
                    .1
                    .contains("<Key>deleted</Key><VersionId>m1</VersionId>")
            );
            assert!(requests[2].0.contains("key-marker=next"));
            assert!(requests[2].0.contains("version-id-marker=v2"));
            assert!(requests[3].0.contains("delete"));
            assert!(
                requests[3]
                    .1
                    .contains("<Key>unversioned</Key><VersionId>null</VersionId>")
            );
        }

        #[tokio::test]
        async fn s3_cleanup_empty_bucket_only_lists() {
            let connector =
                CleanupConnector::new([listing("", "<IsTruncated>false</IsTruncated>")]);
            let id = ResourceId::pending_with_provider("aws", "s3.Bucket", None);
            connector
                .provider()
                .empty_s3_bucket(&id, "cleanup")
                .await
                .expect("empty bucket cleanup succeeds");

            let requests = connector.requests();
            assert_eq!(requests.len(), 1);
            assert!(requests[0].0.contains("versions"));
        }
    }

    fn concrete_string<'a>(attributes: &'a HashMap<String, Value>, name: &str) -> &'a str {
        match attributes.get(name) {
            Some(Value::Concrete(ConcreteValue::String(value))) => value.expose_plaintext(),
            other => panic!("expected concrete string attribute `{name}`, got {other:?}"),
        }
    }

    #[test]
    fn normalize_bucket_location_handles_s3_spellings() {
        assert_eq!(normalize_bucket_location(None), "us-east-1");
        assert_eq!(normalize_bucket_location(Some("")), "us-east-1");
        assert_eq!(normalize_bucket_location(Some("EU")), "eu-west-1");
        assert_eq!(
            normalize_bucket_location(Some("ap-northeast-1")),
            "ap-northeast-1"
        );
    }

    #[test]
    fn create_bucket_location_constraint_uses_only_the_provider_region() {
        let provider_region = "ap-northeast-1";
        let supplied_read_only_region = "us-west-2";

        let constraint = create_bucket_location_constraint(provider_region);

        assert_eq!(constraint, Some(provider_region));
        assert_ne!(constraint, Some(supplied_read_only_region));
        assert_eq!(create_bucket_location_constraint("us-east-1"), None);
    }

    #[test]
    fn legacy_eu_location_produces_eu_west_1_bucket_outputs() {
        let region = normalize_bucket_location(Some("EU"));
        let attributes = s3_bucket_read_only_outputs("NAME", &region).into_attributes();

        assert_eq!(
            concrete_string(&attributes, "bucket_regional_domain_name"),
            "NAME.s3.eu-west-1.amazonaws.com"
        );
        assert_eq!(
            concrete_string(&attributes, "hosted_zone_id"),
            "Z1BKCTXD74EZPE"
        );
    }

    #[test]
    fn s3_bucket_read_only_outputs_are_computed_from_bucket_and_region() {
        let attributes =
            s3_bucket_read_only_outputs("example-bucket", "ap-northeast-1").into_attributes();

        assert_eq!(
            concrete_string(&attributes, "arn"),
            "arn:aws:s3:::example-bucket"
        );
        assert_eq!(concrete_string(&attributes, "region"), "ap-northeast-1");
        assert_eq!(
            concrete_string(&attributes, "bucket_domain_name"),
            "example-bucket.s3.amazonaws.com"
        );
        assert_eq!(
            concrete_string(&attributes, "bucket_regional_domain_name"),
            "example-bucket.s3.ap-northeast-1.amazonaws.com"
        );
        assert_eq!(
            concrete_string(&attributes, "hosted_zone_id"),
            "Z2M4EHUR26P7ZW"
        );
    }

    #[test]
    fn s3_bucket_domains_are_regional_outside_commercial_partition() {
        for (region, expected) in [
            (
                "cn-north-1",
                "example-bucket.s3.cn-north-1.amazonaws.com.cn",
            ),
            (
                "us-gov-east-1",
                "example-bucket.s3.us-gov-east-1.amazonaws.com",
            ),
            (
                "us-gov-west-1",
                "example-bucket.s3.us-gov-west-1.amazonaws.com",
            ),
            (
                "us-iso-east-1",
                "example-bucket.s3.us-iso-east-1.c2s.ic.gov",
            ),
            (
                "us-isob-east-1",
                "example-bucket.s3.us-isob-east-1.sc2s.sgov.gov",
            ),
            (
                "eu-isoe-west-1",
                "example-bucket.s3.eu-isoe-west-1.cloud.adc-e.uk",
            ),
            (
                "us-isof-south-1",
                "example-bucket.s3.us-isof-south-1.csp.hci.ic.gov",
            ),
            (
                "eusc-de-east-1",
                "example-bucket.s3.eusc-de-east-1.amazonaws.eu",
            ),
        ] {
            let outputs = s3_bucket_read_only_outputs("example-bucket", region);
            assert_eq!(outputs.bucket_domain_name, expected, "{region}");
            assert_eq!(outputs.bucket_regional_domain_name, expected, "{region}");
        }
    }

    #[test]
    fn s3_bucket_read_only_outputs_omit_hosted_zone_id_for_unknown_region() {
        let attributes =
            s3_bucket_read_only_outputs("example-bucket", "xx-fake-1").into_attributes();

        assert_eq!(
            concrete_string(&attributes, "arn"),
            "arn:aws:s3:::example-bucket"
        );
        assert_eq!(concrete_string(&attributes, "region"), "xx-fake-1");
        assert_eq!(
            concrete_string(&attributes, "bucket_domain_name"),
            "example-bucket.s3.amazonaws.com"
        );
        assert_eq!(
            concrete_string(&attributes, "bucket_regional_domain_name"),
            "example-bucket.s3.xx-fake-1.amazonaws.com"
        );
        assert!(!attributes.contains_key("hosted_zone_id"));
    }

    #[test]
    fn generated_schema_read_only_names_match_runtime_projection() {
        const TABLE_REGION: &str = "ap-northeast-1";
        const NON_TABLE_REGION: &str = "xx-fake-1";
        const ALWAYS_PRESENT: [&str; 4] = [
            "arn",
            "region",
            "bucket_domain_name",
            "bucket_regional_domain_name",
        ];

        assert!(
            s3_hosted_zone_id(TABLE_REGION).is_ok(),
            "TABLE_REGION must exercise a hosted-zone table hit"
        );
        assert!(
            s3_hosted_zone_id(NON_TABLE_REGION).is_err(),
            "NON_TABLE_REGION must exercise a hosted-zone table miss"
        );

        let managed_config = crate::schemas::generated::s3::bucket::s3_bucket_config();
        let managed_declared: BTreeSet<_> = managed_config
            .schema
            .attributes()
            .iter()
            .filter(|(_, attribute)| attribute.is_read_only())
            .map(|(name, _)| name.as_str())
            .collect();

        let data_source_config =
            crate::schemas::generated::s3::bucket_data_source::s3_bucket_data_source_config();
        assert!(
            data_source_config.schema.attributes()["bucket"].is_required(),
            "data-source `bucket` must remain its required input"
        );
        // Data-source codegen does not mark outputs read-only, and `bucket` is the
        // required input that is also echoed. Excluding that one input pins every
        // remaining generated output name to the shared runtime projection.
        let data_source_declared: BTreeSet<_> = data_source_config
            .schema
            .attributes()
            .iter()
            .filter(|(name, _)| name.as_str() != "bucket")
            .map(|(name, _)| name.as_str())
            .collect();

        let table_attributes =
            s3_bucket_read_only_outputs("example-bucket", TABLE_REGION).into_attributes();
        let table_populated: BTreeSet<_> = table_attributes.keys().map(String::as_str).collect();
        let non_table_attributes =
            s3_bucket_read_only_outputs("example-bucket", NON_TABLE_REGION).into_attributes();
        let non_table_populated: BTreeSet<_> =
            non_table_attributes.keys().map(String::as_str).collect();

        for name in ALWAYS_PRESENT {
            assert!(
                managed_declared.contains(name),
                "managed schema omitted `{name}`"
            );
            assert!(
                data_source_declared.contains(name),
                "data-source schema omitted `{name}`"
            );
            assert!(
                table_populated.contains(name),
                "table-region projection omitted `{name}`"
            );
            assert!(
                non_table_populated.contains(name),
                "non-table-region projection omitted `{name}`"
            );
        }

        assert!(managed_declared.contains("hosted_zone_id"));
        assert!(data_source_declared.contains("hosted_zone_id"));
        assert!(table_populated.contains("hosted_zone_id"));
        assert!(!non_table_populated.contains("hosted_zone_id"));

        assert_eq!(
            managed_declared, data_source_declared,
            "managed and data-source s3.Bucket output names drifted"
        );
        assert_eq!(
            managed_declared, table_populated,
            "generated s3.Bucket output names drifted from table-region projection keys"
        );

        // `hosted_zone_id` is declared but conditional at runtime so regions added by
        // AWS after the static table was fetched do not break resource management.
        // Remove exactly that key before making the unknown-region comparison so
        // schema/runtime drift remains an exact invariant rather than a subset check.
        let mut expected_non_table = managed_declared;
        assert!(expected_non_table.remove("hosted_zone_id"));
        assert_eq!(
            expected_non_table, non_table_populated,
            "non-table-region projection drifted beyond conditional `hosted_zone_id`"
        );
    }

    #[test]
    fn s3_hosted_zone_id_known_regions() {
        assert_eq!(
            s3_hosted_zone_id("ap-northeast-1").unwrap(),
            "Z2M4EHUR26P7ZW"
        );
        assert_eq!(s3_hosted_zone_id("us-east-1").unwrap(), "Z3AQBSTGFYJSTF");
        assert_eq!(s3_hosted_zone_id("eu-west-1").unwrap(), "Z1BKCTXD74EZPE");
        assert_eq!(s3_hosted_zone_id("af-south-1").unwrap(), "Z2OSFR5PIJ8TYW");
        assert_eq!(
            s3_hosted_zone_id("ap-southeast-6").unwrap(),
            "Z05686083R66JX5C163TC"
        );
        assert_eq!(
            s3_hosted_zone_id("il-central-1").unwrap(),
            "Z09640613K4A3MN55U7GU"
        );
        assert_eq!(
            s3_hosted_zone_id("mx-central-1").unwrap(),
            "Z057606446ZNVQJJ8WOP"
        );
        assert_eq!(s3_hosted_zone_id("eu-south-1").unwrap(), "Z2OPA49AB41N7K");
    }

    #[test]
    fn s3_hosted_zone_id_govcloud_regions() {
        assert_eq!(
            s3_hosted_zone_id("us-gov-east-1").unwrap(),
            "Z2NIFVYYW2VKV1"
        );
        assert_eq!(
            s3_hosted_zone_id("us-gov-west-1").unwrap(),
            "Z31GFT0UA1I2HV"
        );
    }

    #[test]
    fn every_s3_hosted_zone_id_validates_as_route53_hosted_zone_id() {
        let schema = crate::test_rootless_type(carina_aws_types::route53_hosted_zone_id());
        for &(region, hosted_zone_id) in S3_HOSTED_ZONE_IDS {
            assert_eq!(s3_hosted_zone_id(region).as_deref(), Ok(hosted_zone_id));
            let value: Value =
                Value::Concrete(ConcreteValue::String(hosted_zone_id.to_string().into()));
            let result = schema.validate(&value);
            assert!(
                result.is_ok(),
                "{region} hosted-zone ID {hosted_zone_id} must validate: {result:?}"
            );
        }
    }

    #[test]
    fn s3_hosted_zone_id_unknown_region_errors() {
        let err = s3_hosted_zone_id("xx-fake-1").unwrap_err();
        assert!(err.contains("Unknown S3 region"));
    }

    #[test]
    fn test_classify_head_bucket_status_403_is_access_denied() {
        // 403 should be classified as AccessDenied, not NotFound
        assert_eq!(
            classify_head_bucket_status(403, false),
            HeadBucketErrorKind::AccessDenied
        );
    }

    #[test]
    fn test_classify_head_bucket_status_404_is_not_found() {
        assert_eq!(
            classify_head_bucket_status(404, false),
            HeadBucketErrorKind::NotFound
        );
    }

    #[test]
    fn test_classify_head_bucket_status_301_is_not_found() {
        assert_eq!(
            classify_head_bucket_status(301, false),
            HeadBucketErrorKind::NotFound
        );
    }

    #[test]
    fn test_classify_head_bucket_status_sdk_not_found_error() {
        // When the SDK itself reports is_not_found, it should be NotFound
        assert_eq!(
            classify_head_bucket_status(400, true),
            HeadBucketErrorKind::NotFound
        );
    }

    #[test]
    fn test_classify_head_bucket_status_other() {
        assert_eq!(
            classify_head_bucket_status(500, false),
            HeadBucketErrorKind::Other
        );
    }
}
