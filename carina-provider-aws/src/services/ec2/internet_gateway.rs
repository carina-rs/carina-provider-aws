use carina_core::provider::ProviderResult;
use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, Value,
};

use crate::AwsProvider;
use crate::aws_operation::ClientToken;
use crate::error_helpers::api_error_with_meta;
use crate::helpers::build_tag_specification_with_create_token;
use crate::provider::{AwsCreateAttempt, TaggedEc2Create};
use crate::read_model::{AbsentWhen, AwsReadError, ReadScope, empty_map_value, found_managed_read};
use crate::read_models_generated::Ec2InternetGatewayReadModelSupplement;
use crate::send_models_generated::Ec2InternetGatewayCreateInput;

impl AwsProvider {
    /// Read an EC2 Internet Gateway
    pub(crate) async fn read_ec2_internet_gateway(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
    ) -> Result<ReadOutcome, AwsReadError> {
        use carina_aws_types::sdk::ec2::types::Filter;

        let scope = ReadScope::new(id, identifier);
        let applied_identifier = identifier;

        let result = scope
            .send(
                "Failed to describe internet gateways",
                AbsentWhen::never(),
                |identifier| {
                    let filter = Filter::builder()
                        .name("internet-gateway-id")
                        .values(identifier.as_str())
                        .build();
                    self.ec2_client.describe_internet_gateways().filters(filter)
                },
            )
            .await?;

        if let Some(igw) = result.internet_gateways().first() {
            let fields = Self::extract_ec2_internet_gateway_attributes(igw);

            // Store attached VPC ID (from Attachments, not a direct member)
            let vpc_id = igw
                .attachments()
                .first()
                .and_then(|attachment| attachment.vpc_id())
                .map(|vpc_id| Value::Concrete(ConcreteValue::String(vpc_id.to_string().into())));

            let (_, model) = fields.into_model(
                id,
                Ec2InternetGatewayReadModelSupplement {
                    vpc_id,
                    tags: Self::ec2_tags_to_value(igw.tags()).unwrap_or_else(empty_map_value),
                },
            )?;

            found_managed_read(id, applied_identifier, model)
        } else {
            Ok(ReadOutcome::not_found(id.clone()))
        }
    }

    /// Create an EC2 Internet Gateway
    pub(crate) async fn create_ec2_internet_gateway<A: AwsCreateAttempt>(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        client_token: &ClientToken,
        attempt: A,
    ) -> Result<A::Step, A::Verdict> {
        let input = match Ec2InternetGatewayCreateInput::decode(resource) {
            Ok(input) => input,
            Err(error) => return Err(attempt.not_created(error)),
        };
        let sent = input.sent();
        let crate::send_models_generated::Ec2InternetGatewayCreateParts { tags, vpc_id } =
            input.into_parts();
        let tags = tags.into_inner();
        let tags = crate::send_model::optional_tags_value(tags);
        let vpc_id = vpc_id.into_inner();
        let result = self
            .ec2_client
            .create_internet_gateway()
            .tag_specifications(build_tag_specification_with_create_token(
                tags.as_ref(),
                carina_aws_types::sdk::ec2::types::ResourceType::InternetGateway,
                client_token,
            ))
            .send()
            .await;

        self.finish_tagged_ec2_create(
            resource,
            attempt,
            TaggedEc2Create::InternetGateway { vpc_id }.create_context(client_token, sent),
            result,
            |output| {
                output
                    .internet_gateway()
                    .and_then(|gateway| gateway.internet_gateway_id())
                    .map(str::to_owned)
            },
        )
        .await
    }

    pub(crate) async fn continue_ec2_internet_gateway_create_with(
        &self,
        id: &ResourceId,
        igw_id: &str,
        vpc_id: Option<&str>,
    ) -> ProviderResult<()> {
        if let Some(vpc_id) = vpc_id {
            let result = self
                .ec2_client
                .attach_internet_gateway()
                .internet_gateway_id(igw_id)
                .vpc_id(vpc_id)
                .send()
                .await;
            if let Err(error) = result {
                let error = api_error_with_meta("Failed to attach internet gateway", error)
                    .for_resource(id.clone());
                return Err(error);
            }
        }
        Ok(())
    }

    /// Delete an EC2 Internet Gateway
    pub(crate) async fn delete_ec2_internet_gateway(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        // Look up the IGW to check for VPC attachments before deleting
        let result = self
            .ec2_client
            .describe_internet_gateways()
            .internet_gateway_ids(identifier)
            .send()
            .await
            .map_err(|e| {
                api_error_with_meta("Failed to describe internet gateway", e)
                    .for_resource(id.clone())
            })?;

        if let Some(igw) = result.internet_gateways().first() {
            // Detach from VPC first
            if let Some(attachment) = igw.attachments().first()
                && let Some(vpc_id) = attachment.vpc_id()
            {
                self.ec2_client
                    .detach_internet_gateway()
                    .internet_gateway_id(identifier)
                    .vpc_id(vpc_id)
                    .send()
                    .await
                    .map_err(|e| {
                        api_error_with_meta("Failed to detach internet gateway", e)
                            .for_resource(id.clone())
                    })?;
            }
        }

        // Delete Internet Gateway
        self.ec2_client
            .delete_internet_gateway()
            .internet_gateway_id(identifier)
            .send()
            .await
            .map_err(|e| {
                api_error_with_meta("Failed to delete internet gateway", e).for_resource(id.clone())
            })?;

        Ok(())
    }
}
