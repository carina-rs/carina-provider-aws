use carina_core::provider::ProviderResult;
use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::resource::{
    AbsoluteBindingAddress, NoPlaceholder, Resource, ResourceId, SnapshotState,
};

use crate::AwsProvider;
use crate::aws_operation::ClientToken;
use crate::error_helpers::api_error_with_meta;
use crate::helpers::build_tag_specification_with_create_token;
use crate::provider::{AwsCreateAttempt, TaggedEc2Create};
use crate::read_model::{AbsentWhen, AwsReadError, ReadScope, empty_map_value, found_managed_read};
use crate::read_models_generated::Ec2VpcPeeringConnectionReadModelSupplement;
use crate::send_models_generated::{
    Ec2VpcPeeringConnectionCreateInput, Ec2VpcPeeringConnectionUpdateInput,
};

impl AwsProvider {
    /// Read an EC2 VPC Peering Connection
    pub(crate) async fn read_ec2_vpc_peering_connection(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
    ) -> Result<ReadOutcome, AwsReadError> {
        let scope = ReadScope::new(id, identifier);
        let applied_identifier = identifier;

        // This missing-identifier code is unmodeled in the EC2 Smithy model.
        // Measured ap-northeast-1, 2026-12-15: DescribeVpcPeeringConnections for an
        // unknown identifier returns InvalidVpcPeeringConnectionID.NotFound.
        let result = scope
            .send(
                "Failed to describe VPC peering connections",
                AbsentWhen::code("InvalidVpcPeeringConnectionID.NotFound"),
                |identifier| {
                    self.ec2_client
                        .describe_vpc_peering_connections()
                        .vpc_peering_connection_ids(identifier.as_str())
                },
            )
            .await?;

        if let Some(pcx) = result.vpc_peering_connections().first() {
            // Skip deleted/failed peering connections
            let status_code = pcx
                .status()
                .and_then(|s| s.code())
                .map(|c| c.as_str().to_string());
            if matches!(
                status_code.as_deref(),
                Some("deleted") | Some("failed") | Some("rejected") | Some("expired")
            ) {
                return Ok(ReadOutcome::not_found(id.clone()));
            }

            let fields = Self::extract_ec2_vpc_peering_connection_attributes(pcx);

            let (_, model) = fields.into_model(
                id,
                Ec2VpcPeeringConnectionReadModelSupplement {
                    tags: Self::ec2_tags_to_value(pcx.tags()).unwrap_or_else(empty_map_value),
                },
            )?;

            found_managed_read(id, applied_identifier, model)
        } else {
            Ok(ReadOutcome::not_found(id.clone()))
        }
    }

    /// Create an EC2 VPC Peering Connection
    pub(crate) async fn create_ec2_vpc_peering_connection<A: AwsCreateAttempt>(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        client_token: &ClientToken,
        attempt: A,
    ) -> Result<A::Step, A::Verdict> {
        let input = match Ec2VpcPeeringConnectionCreateInput::decode(resource) {
            Ok(input) => input,
            Err(error) => return Err(attempt.not_created(error)),
        };
        let sent = input.sent();
        let crate::send_models_generated::Ec2VpcPeeringConnectionCreateParts {
            peer_owner_id,
            peer_vpc_id,
            tags,
            vpc_id,
        } = input.into_parts();
        let peer_owner_id = peer_owner_id.into_inner();
        let peer_vpc_id = peer_vpc_id.into_inner();
        let tags = tags.into_inner();
        let tags = crate::send_model::optional_tags_value(tags);
        let vpc_id = vpc_id.into_inner();

        let mut req = self
            .ec2_client
            .create_vpc_peering_connection()
            .vpc_id(&vpc_id)
            .peer_vpc_id(&peer_vpc_id);

        if let Some(owner_id) = peer_owner_id {
            req = req.peer_owner_id(owner_id);
        }

        // `peer_region` is excluded from the schema (resource_defs.rs
        // `exclude_fields: ["DryRun", "TagSpecifications", "PeerRegion"]`),
        // so a valid DSL cannot set it and this read would never fire.
        // Cross-region peering would need `peer_region` declared as a
        // schema attribute + a matching read-side projection;
        // carina-provider-aws#447.

        req = req.tag_specifications(build_tag_specification_with_create_token(
            tags.as_ref(),
            carina_aws_types::sdk::ec2::types::ResourceType::VpcPeeringConnection,
            client_token,
        ));

        let result = req.send().await;

        self.finish_tagged_ec2_create(
            resource,
            attempt,
            TaggedEc2Create::VpcPeeringConnection.create_context(client_token, sent),
            result,
            |output| {
                output
                    .vpc_peering_connection()
                    .and_then(|connection| connection.vpc_peering_connection_id())
                    .map(str::to_owned)
            },
        )
        .await
    }

    /// Update an EC2 VPC Peering Connection (tags only)
    pub(crate) async fn update_ec2_vpc_peering_connection(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        from: &SnapshotState,
        to: &crate::helpers::UpdateResource,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let input = Ec2VpcPeeringConnectionUpdateInput::decode(to)?;
        let crate::send_models_generated::Ec2VpcPeeringConnectionUpdateParts { tags } =
            input.into_parts();
        let tags = tags.into_inner();
        self.apply_ec2_tags(&id, identifier.as_str(), tags, Some(&from.attributes))
            .await?;
        Ok(self.read_ec2_vpc_peering_connection(&id, identifier).await)
    }

    /// Delete an EC2 VPC Peering Connection
    pub(crate) async fn delete_ec2_vpc_peering_connection(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        self.ec2_client
            .delete_vpc_peering_connection()
            .vpc_peering_connection_id(identifier)
            .send()
            .await
            .map_err(|e| {
                api_error_with_meta("Failed to delete VPC peering connection", e)
                    .for_resource(id.clone())
            })?;
        Ok(())
    }
}
