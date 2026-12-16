use carina_aws_types::sdk::s3::types::{ObjectOwnership, OwnershipControls, OwnershipControlsRule};
use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::provider::{ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, SnapshotState,
    Value,
};
use carina_core::schema::CompiledResourceSchema;

use crate::AwsProvider;
use crate::error_helpers::api_error_with_meta;
use crate::helpers::{RetryPolicy, retry_aws_operation};
use crate::provider::TypedCreateCompletion;
use crate::read_model::{AbsentWhen, AwsReadError, IncompleteRead, ReadScope, found_managed_read};
use crate::read_models_generated::S3BucketOwnershipControlsReadModel;
use crate::send_models_generated::{
    S3BucketOwnershipControlsCreateInput, S3BucketOwnershipControlsUpdateInput,
};
use crate::services::s3::bucket::is_s3_not_configured_error;

impl AwsProvider {
    pub(crate) async fn read_s3_bucket_ownership_controls(
        &self,
        scope: &ReadScope<'_>,
    ) -> Result<ReadOutcome, AwsReadError> {
        let id = scope.id();
        let identifier = scope.identifier();
        let applied_identifier = identifier;

        let result = scope
            .send(
                "Failed to get bucket ownership controls",
                // This read mapped NoSuchBucket to not-found before #738;
                // it was not re-measured on 2026-12-15.
                AbsentWhen::code("NoSuchBucket"),
                |identifier| {
                    self.s3_client
                        .get_bucket_ownership_controls()
                        .bucket(identifier.as_str())
                },
            )
            .await;

        match result {
            Ok(output) => {
                let rule = output
                    .ownership_controls()
                    .and_then(|controls| controls.rules().first())
                    .ok_or_else(|| IncompleteRead {
                        id: id.clone(),
                        attribute: "object_ownership",
                    })?;
                let model = S3BucketOwnershipControlsReadModel {
                    bucket: crate::read_model::applied_identifier_value(identifier),
                    object_ownership: Value::Concrete(ConcreteValue::String(
                        rule.object_ownership().as_str().to_string().into(),
                    )),
                };
                found_managed_read(id, applied_identifier, model)
            }
            Err(e) => {
                if is_s3_not_configured_error(e.sdk_error(), "OwnershipControlsNotFoundError") {
                    return Ok(ReadOutcome::not_found(id.clone()));
                }
                Err(e.into())
            }
        }
    }

    pub(crate) async fn create_s3_bucket_ownership_controls(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        _schema: &CompiledResourceSchema,
    ) -> ProviderResult<TypedCreateCompletion> {
        let input = S3BucketOwnershipControlsCreateInput::decode(resource, _schema)?;
        let sent = input.sent();
        let crate::send_models_generated::S3BucketOwnershipControlsCreateParts {
            bucket,
            object_ownership,
        } = input.into_parts();
        let bucket = bucket.into_inner();
        let object_ownership = object_ownership.into_inner();
        let identifier = crate::helpers::applied_identifier(
            &resource.id,
            "s3.PutBucketOwnershipControls",
            bucket,
        )?;
        let outcome = self
            .put_s3_bucket_ownership_controls(&resource.id, &identifier, object_ownership)
            .await?;
        Ok((
            sent,
            self.create_outcome_from_read(
                &resource.id,
                identifier,
                resource.resolved_attributes(),
                outcome,
            ),
        ))
    }

    pub(crate) async fn update_s3_bucket_ownership_controls(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        _from: &SnapshotState,
        to: &crate::helpers::UpdateResource,
        _schema: &CompiledResourceSchema,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let crate::send_models_generated::S3BucketOwnershipControlsUpdateParts { object_ownership } =
            S3BucketOwnershipControlsUpdateInput::decode(to, _schema)?.into_parts();
        let object_ownership = object_ownership.into_inner();
        self.put_s3_bucket_ownership_controls(&id, identifier, object_ownership)
            .await
    }

    async fn put_s3_bucket_ownership_controls(
        &self,
        id: &ResourceId,
        bucket: &AppliedIdentifier,
        object_ownership: String,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let applied_identifier = bucket;
        let bucket = bucket.as_str();
        let rule = OwnershipControlsRule::builder()
            .object_ownership(ObjectOwnership::from(object_ownership.as_str()))
            .build()
            .map_err(|e| {
                ProviderError::api_error_caused_by("Failed to build OwnershipControlsRule", e)
                    .for_resource(id.clone())
            })?;
        let controls = OwnershipControls::builder()
            .rules(rule)
            .build()
            .map_err(|e| {
                ProviderError::api_error_caused_by("Failed to build OwnershipControls", e)
                    .for_resource(id.clone())
            })?;

        self.s3_client
            .put_bucket_ownership_controls()
            .bucket(bucket)
            .ownership_controls(controls)
            .send()
            .await
            .map_err(|e| {
                api_error_with_meta("Failed to put bucket ownership controls", e)
                    .for_resource(id.clone())
            })?;

        Ok(self
            .read_s3_bucket_ownership_controls(&ReadScope::new(id, applied_identifier))
            .await)
    }

    pub(crate) async fn delete_s3_bucket_ownership_controls_idempotent(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        let result = retry_aws_operation(&self.diagnostics, RetryPolicy::default(), || {
            let client = &self.s3_client;
            client.delete_bucket_ownership_controls().bucket(identifier)
        })
        .await;

        match result {
            Ok(_) => Ok(()),
            Err(e)
                if is_s3_not_configured_error(&e, "OwnershipControlsNotFoundError")
                    || is_s3_not_configured_error(&e, "NoSuchBucket") =>
            {
                Ok(())
            }
            Err(e) => Err(
                api_error_with_meta("Failed to delete bucket ownership controls", e)
                    .for_resource(id.clone()),
            ),
        }
    }
}
