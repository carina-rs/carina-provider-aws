use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::provider::{ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, SnapshotState,
    Value,
};
use carina_core::schema::CompiledResourceSchema;

use crate::AwsProvider;
use crate::aws_operation::ClientToken;
use crate::error_helpers::api_error_with_meta;
use crate::helpers::{RetryPolicy, build_tag_specification_with_create_token, retry_aws_operation};
use crate::provider::{AwsCreateAttempt, TaggedEc2Create};
use crate::read_model::{
    AwsReadError, IncompleteRead, classify_own_read_error, empty_map_value, found_managed_read,
};
use crate::read_models_generated::Ec2VpcReadModelSupplement;
use crate::send_models_generated::{Ec2VpcCreateInput, Ec2VpcUpdateInput};

fn validate_vpc_cidr_source(
    id: &ResourceId,
    cidr_block: Option<&str>,
    ipv4_ipam_pool_id: Option<&str>,
    ipv4_netmask_length: Option<i64>,
) -> ProviderResult<()> {
    match (cidr_block, ipv4_ipam_pool_id, ipv4_netmask_length) {
        (Some(_), None | Some(_), None) | (None, Some(_), Some(_)) => Ok(()),
        (None, None, None) => Err(ProviderError::invalid_input(
            "either cidr_block or ipv4_ipam_pool_id with ipv4_netmask_length is required",
        )
        .for_resource(id.clone())),
        (Some(_), _, Some(_)) => Err(ProviderError::invalid_input(
            "cidr_block and ipv4_netmask_length are mutually exclusive",
        )
        .for_resource(id.clone())),
        (None, Some(_), None) => Err(ProviderError::invalid_input(
            "ipv4_ipam_pool_id requires ipv4_netmask_length",
        )
        .for_resource(id.clone())),
        (None, None, Some(_)) => Err(ProviderError::invalid_input(
            "ipv4_netmask_length requires ipv4_ipam_pool_id",
        )
        .for_resource(id.clone())),
    }
}

/// Classify only missing identifiers of EC2 calls targeting this resource itself.
pub(crate) fn ec2_read_error<E>(
    id: &ResourceId,
    context: &'static str,
    err: crate::error_helpers::AwsSdkError<E>,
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
    // These codes are unmodeled operation errors in the EC2 Smithy model.
    // Measured ap-northeast-1, 2026-12-15: unknown identifiers return:
    // DescribeVpcAttribute: InvalidVpcID.NotFound;
    // DescribeVpcEndpoints: InvalidVpcEndpointId.NotFound;
    // DescribeTransitGateways: InvalidTransitGatewayID.NotFound;
    // DescribeTransitGatewayAttachments (related operation): InvalidTransitGatewayAttachmentID.NotFound;
    // DescribeVpcPeeringConnections: InvalidVpcPeeringConnectionID.NotFound;
    // DescribeSecurityGroupRules: InvalidSecurityGroupRuleId.NotFound;
    // DescribeRouteTables: InvalidRouteTableID.NotFound.
    // The managed attachment read uses DescribeTransitGatewayVpcAttachments,
    // measured ap-northeast-1, 2026-10-24 with the same missing-attachment code.
    // A route cannot outlive the table from its own composite identifier.
    classify_own_read_error(id, context, err, |error| {
        matches!(
            (
                E::NAME,
                aws_smithy_types::error::metadata::ProvideErrorMetadata::code(error)
            ),
            ("ec2.DescribeVpcAttribute", Some("InvalidVpcID.NotFound"))
                | (
                    "ec2.DescribeVpcEndpoints",
                    Some("InvalidVpcEndpointId.NotFound")
                )
                | (
                    "ec2.DescribeTransitGateways",
                    Some("InvalidTransitGatewayID.NotFound")
                )
                | (
                    "ec2.DescribeTransitGatewayVpcAttachments",
                    Some("InvalidTransitGatewayAttachmentID.NotFound")
                )
                | (
                    "ec2.DescribeVpcPeeringConnections",
                    Some("InvalidVpcPeeringConnectionID.NotFound")
                )
                | (
                    "ec2.DescribeSecurityGroupRules",
                    Some("InvalidSecurityGroupRuleId.NotFound")
                )
                | (
                    "ec2.DescribeRouteTables",
                    Some("InvalidRouteTableID.NotFound")
                )
        )
    })
}

impl AwsProvider {
    /// Read an EC2 VPC
    pub(crate) async fn read_ec2_vpc(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
    ) -> Result<ReadOutcome, AwsReadError> {
        use carina_aws_types::sdk::ec2::types::Filter;

        let applied_identifier = identifier;
        let identifier = identifier.as_str();

        let filter = Filter::builder().name("vpc-id").values(identifier).build();

        let result = self
            .ec2_client
            .describe_vpcs()
            .filters(filter)
            .send()
            .await
            .map_err(|e| ec2_read_error(id, "Failed to describe VPCs", e))?;

        if let Some(vpc) = result.vpcs().first() {
            let fields = Self::extract_ec2_vpc_attributes(vpc);

            let tags = Self::ec2_tags_to_value(vpc.tags()).unwrap_or_else(empty_map_value);

            // Get VPC attributes for DNS settings (not in Vpc struct)
            let vpc_id_str = vpc.vpc_id().ok_or_else(|| IncompleteRead {
                id: id.clone(),
                attribute: "vpc_id",
            })?;
            let dns_support = self
                .ec2_client
                .describe_vpc_attribute()
                .vpc_id(vpc_id_str)
                .attribute(carina_aws_types::sdk::ec2::types::VpcAttributeName::EnableDnsSupport)
                .send()
                .await
                .map_err(|error| ec2_read_error(id, "Failed to read VPC DNS support", error))?;
            let dns_hostnames = self
                .ec2_client
                .describe_vpc_attribute()
                .vpc_id(vpc_id_str)
                .attribute(carina_aws_types::sdk::ec2::types::VpcAttributeName::EnableDnsHostnames)
                .send()
                .await
                .map_err(|error| ec2_read_error(id, "Failed to read VPC DNS hostnames", error))?;

            let ipv4_netmask_length = vpc.cidr_block().and_then(|cidr| {
                cidr.rsplit_once('/').and_then(|(_, prefix)| {
                    prefix
                        .parse::<i64>()
                        .ok()
                        .map(|prefix| Value::Concrete(ConcreteValue::Int(prefix)))
                })
            });
            let (_, model) = fields.into_model(
                id,
                Ec2VpcReadModelSupplement {
                    enable_dns_hostnames: Value::Concrete(ConcreteValue::Bool(
                        dns_hostnames
                            .enable_dns_hostnames()
                            .and_then(|attribute| attribute.value)
                            .unwrap_or(false),
                    )),
                    enable_dns_support: Value::Concrete(ConcreteValue::Bool(
                        dns_support
                            .enable_dns_support()
                            .and_then(|attribute| attribute.value)
                            .unwrap_or(false),
                    )),
                    ipv4_netmask_length,
                    tags,
                },
            )?;

            found_managed_read(id, applied_identifier, model)
        } else {
            Ok(ReadOutcome::not_found(id.clone()))
        }
    }

    /// Create an EC2 VPC
    pub(crate) async fn create_ec2_vpc<A: AwsCreateAttempt>(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        _schema: &CompiledResourceSchema,
        client_token: &ClientToken,
        attempt: A,
    ) -> Result<A::Step, A::Verdict> {
        let input = match Ec2VpcCreateInput::decode(resource, _schema) {
            Ok(input) => input,
            Err(error) => return Err(attempt.not_created(error)),
        };
        let sent = input.sent();
        let crate::send_models_generated::Ec2VpcCreateParts {
            cidr_block,
            enable_dns_hostnames,
            enable_dns_support,
            instance_tenancy,
            ipv4_ipam_pool_id,
            ipv4_netmask_length,
            tags,
        } = input.into_parts();
        let cidr_block = cidr_block.into_inner();
        let enable_dns_hostnames = enable_dns_hostnames.into_inner();
        let enable_dns_support = enable_dns_support.into_inner();
        let instance_tenancy = instance_tenancy.into_inner();
        let ipv4_ipam_pool_id = ipv4_ipam_pool_id.into_inner();
        let ipv4_netmask_length = ipv4_netmask_length.into_inner();
        let tags = tags.into_inner();
        let tags = crate::send_model::optional_tags_value(tags);

        if let Err(error) = validate_vpc_cidr_source(
            &resource.id,
            cidr_block.as_deref(),
            ipv4_ipam_pool_id.as_deref(),
            ipv4_netmask_length.map(i64::from),
        ) {
            return Err(attempt.not_created(error));
        }

        // Create VPC with optional instance_tenancy
        let mut create_vpc_builder = self.ec2_client.create_vpc().tag_specifications(
            build_tag_specification_with_create_token(
                tags.as_ref(),
                carina_aws_types::sdk::ec2::types::ResourceType::Vpc,
                client_token,
            ),
        );
        if let Some(cidr_block) = cidr_block {
            create_vpc_builder = create_vpc_builder.cidr_block(cidr_block);
        }
        if let Some(ipv4_ipam_pool_id) = ipv4_ipam_pool_id {
            create_vpc_builder = create_vpc_builder.ipv4_ipam_pool_id(ipv4_ipam_pool_id);
        }
        if let Some(ipv4_netmask_length) = ipv4_netmask_length {
            create_vpc_builder = create_vpc_builder.ipv4_netmask_length(ipv4_netmask_length);
        }

        // Handle instance_tenancy if specified
        if let Some(tenancy) = instance_tenancy {
            let tenancy_enum = if tenancy == "dedicated" {
                carina_aws_types::sdk::ec2::types::Tenancy::Dedicated
            } else if tenancy == "host" {
                carina_aws_types::sdk::ec2::types::Tenancy::Host
            } else {
                carina_aws_types::sdk::ec2::types::Tenancy::Default
            };
            create_vpc_builder = create_vpc_builder.instance_tenancy(tenancy_enum);
        }

        let result = retry_aws_operation(&self.diagnostics, RetryPolicy::default(), || {
            create_vpc_builder.clone()
        })
        .await;

        self.finish_tagged_ec2_create(
            resource,
            attempt,
            TaggedEc2Create::Vpc {
                enable_dns_hostnames,
                enable_dns_support,
            }
            .create_context(client_token, sent),
            result,
            |output| output.vpc().and_then(|vpc| vpc.vpc_id()).map(str::to_owned),
        )
        .await
    }

    pub(crate) async fn continue_ec2_vpc_create_with(
        &self,
        id: &ResourceId,
        vpc_id: &str,
        enable_dns_hostnames: Option<bool>,
        enable_dns_support: Option<bool>,
    ) -> ProviderResult<()> {
        if let Some(enabled) = enable_dns_support {
            let result = self
                .ec2_client
                .modify_vpc_attribute()
                .vpc_id(vpc_id)
                .enable_dns_support(
                    carina_aws_types::sdk::ec2::types::AttributeBooleanValue::builder()
                        .value(enabled)
                        .build(),
                )
                .send()
                .await;
            if let Err(error) = result {
                let error = api_error_with_meta("Failed to set DNS support", error)
                    .for_resource(id.clone());
                return Err(error);
            }
        }

        // Configure DNS hostnames
        if let Some(enabled) = enable_dns_hostnames {
            let result = self
                .ec2_client
                .modify_vpc_attribute()
                .vpc_id(vpc_id)
                .enable_dns_hostnames(
                    carina_aws_types::sdk::ec2::types::AttributeBooleanValue::builder()
                        .value(enabled)
                        .build(),
                )
                .send()
                .await;
            if let Err(error) = result {
                let error = api_error_with_meta("Failed to set DNS hostnames", error)
                    .for_resource(id.clone());
                return Err(error);
            }
        }
        Ok(())
    }

    /// Update an EC2 VPC
    pub(crate) async fn update_ec2_vpc(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        from: &SnapshotState,
        to: &crate::helpers::UpdateResource,
        _schema: &CompiledResourceSchema,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let input = Ec2VpcUpdateInput::decode(to)?;
        let crate::send_models_generated::Ec2VpcUpdateParts {
            enable_dns_hostnames,
            enable_dns_support,
            tags,
        } = input.into_parts();
        let enable_dns_hostnames = enable_dns_hostnames.into_inner();
        let enable_dns_support = enable_dns_support.into_inner();
        let tags = tags.into_inner();
        let enable_dns_hostnames = enable_dns_hostnames.resolve(|| Ok(Some(false)))?;
        let enable_dns_support = enable_dns_support.resolve(|| Ok(Some(true)))?;
        // identifier is the VPC ID (e.g., vpc-12345678)
        let vpc_id = identifier.to_string();

        // Update DNS support
        if let Some(enabled) = enable_dns_support {
            self.ec2_client
                .modify_vpc_attribute()
                .vpc_id(&vpc_id)
                .enable_dns_support(
                    carina_aws_types::sdk::ec2::types::AttributeBooleanValue::builder()
                        .value(enabled)
                        .build(),
                )
                .send()
                .await
                .map_err(|e| {
                    api_error_with_meta("Failed to update DNS support", e).for_resource(id.clone())
                })?;
        }

        // Update DNS hostnames
        if let Some(enabled) = enable_dns_hostnames {
            self.ec2_client
                .modify_vpc_attribute()
                .vpc_id(&vpc_id)
                .enable_dns_hostnames(
                    carina_aws_types::sdk::ec2::types::AttributeBooleanValue::builder()
                        .value(enabled)
                        .build(),
                )
                .send()
                .await
                .map_err(|e| {
                    api_error_with_meta("Failed to update DNS hostnames", e)
                        .for_resource(id.clone())
                })?;
        }

        // Update tags
        self.apply_ec2_tags(&id, &vpc_id, tags, Some(&from.attributes))
            .await?;

        Ok(self.read_ec2_vpc(&id, identifier).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id() -> ResourceId {
        ResourceId::with_provider_identity("aws", "ec2.Vpc", "test", None)
    }

    #[test]
    fn explicit_cidr_from_ipam_pool_is_allowed_but_netmask_conflicts() {
        validate_vpc_cidr_source(&id(), Some("10.0.0.0/16"), Some("ipam-pool-12345678"), None)
            .expect("AWS accepts an explicit CIDR allocated from an IPAM pool");

        let error = validate_vpc_cidr_source(
            &id(),
            Some("10.0.0.0/16"),
            Some("ipam-pool-12345678"),
            Some(16),
        )
        .expect_err("an explicit CIDR and generated netmask conflict");
        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error);
        assert!(error.to_string().contains("cidr_block"));
        assert!(error.to_string().contains("ipv4_netmask_length"));
    }
}
