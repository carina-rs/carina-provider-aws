//! EC2 security group rule shared CRUD operations

use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::provider::{ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, Value,
};

use crate::AwsProvider;
use crate::error_helpers::api_error_with_meta;
use crate::provider::CreateCompletion;
use crate::read_model::{AbsentWhen, AwsReadError, ReadScope, found_managed_read};
use crate::read_models_generated::{
    Ec2SecurityGroupEgressReadModelSupplement, Ec2SecurityGroupIngressReadModelSupplement,
};

pub(crate) struct SecurityGroupRuleSendInput {
    pub(crate) cidr_ip: Option<String>,
    pub(crate) cidr_ipv6: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) from_port: Option<i32>,
    pub(crate) group_id: Option<String>,
    pub(crate) ip_protocol: String,
    pub(crate) prefix_list_id: Option<String>,
    pub(crate) referenced_security_group_id: Option<String>,
    pub(crate) source_security_group_owner_id: Option<String>,
    pub(crate) to_port: Option<i32>,
}

fn build_security_group_rule_permission(
    input: &SecurityGroupRuleSendInput,
) -> carina_aws_types::sdk::ec2::types::IpPermission {
    let from_port = input.from_port.unwrap_or_default();
    let to_port = input.to_port.unwrap_or_default();

    let mut permission_builder = carina_aws_types::sdk::ec2::types::IpPermission::builder()
        .ip_protocol(&input.ip_protocol)
        .from_port(from_port)
        .to_port(to_port);

    if let Some(ref cidr) = input.cidr_ip {
        let mut range_builder = carina_aws_types::sdk::ec2::types::IpRange::builder().cidr_ip(cidr);
        if let Some(ref desc) = input.description {
            range_builder = range_builder.description(desc);
        }
        permission_builder = permission_builder.ip_ranges(range_builder.build());
    }

    if let Some(ref cidr_v6) = input.cidr_ipv6 {
        let mut range_builder =
            carina_aws_types::sdk::ec2::types::Ipv6Range::builder().cidr_ipv6(cidr_v6);
        if let Some(ref desc) = input.description {
            range_builder = range_builder.description(desc);
        }
        permission_builder = permission_builder.ipv6_ranges(range_builder.build());
    }

    if let Some(ref pl_id) = input.prefix_list_id {
        let mut pl_builder =
            carina_aws_types::sdk::ec2::types::PrefixListId::builder().prefix_list_id(pl_id);
        if let Some(ref desc) = input.description {
            pl_builder = pl_builder.description(desc);
        }
        permission_builder = permission_builder.prefix_list_ids(pl_builder.build());
    }

    if let Some(ref ref_sg_id) = input.referenced_security_group_id {
        let mut pair_builder =
            carina_aws_types::sdk::ec2::types::UserIdGroupPair::builder().group_id(ref_sg_id);
        if let Some(owner_id) = &input.source_security_group_owner_id {
            pair_builder = pair_builder.user_id(owner_id);
        }
        if let Some(ref desc) = input.description {
            pair_builder = pair_builder.description(desc);
        }
        permission_builder = permission_builder.user_id_group_pairs(pair_builder.build());
    }

    permission_builder.build()
}

impl AwsProvider {
    /// Read an EC2 Security Group Rule (shared between ingress and egress)
    pub(crate) async fn read_ec2_security_group_rule(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
        is_ingress: bool,
    ) -> Result<ReadOutcome, AwsReadError> {
        use carina_aws_types::sdk::ec2::error::ProvideErrorMetadata;

        let scope = ReadScope::new(id, identifier);
        let applied_identifier = identifier;
        let rule_count = identifier.as_str().split(',').count();
        let context = "Failed to describe security group rules";
        // This missing-identifier code is unmodeled in the EC2 Smithy model.
        // Measured ap-northeast-1, 2026-12-15: DescribeSecurityGroupRules
        // for an unknown rule returns InvalidSecurityGroupRuleId.NotFound.
        let result = scope
            .send_confirmed(
                context,
                AbsentWhen::code("InvalidSecurityGroupRuleId.NotFound"),
                |identifier| {
                    let mut request = self.ec2_client.describe_security_group_rules();
                    for rule_id in identifier.as_str().split(',') {
                        request = request.security_group_rule_ids(rule_id);
                    }
                    request
                },
                || async {
                    if rule_count > 1 {
                        // Measured ap-northeast-1, 2026-12-16: with two rule IDs
                        // and only one revoked, the batch returns
                        // InvalidSecurityGroupRuleId.NotFound, while describing
                        // the remaining ID alone succeeds. Require every ID to
                        // be absent before classifying the batch failure.
                        for index in 0..rule_count {
                            let probe = scope
                                .send(context, AbsentWhen::never(), |identifier| {
                                    self.ec2_client
                                        .describe_security_group_rules()
                                        .security_group_rule_ids(
                                            identifier
                                                .as_str()
                                                .split(',')
                                                .nth(index)
                                                .unwrap_or_default(),
                                        )
                                })
                                .await;
                            match probe {
                                Err(failure)
                                    if failure.sdk_error().as_service_error().is_some_and(
                                        |error| {
                                            error.code()
                                                == Some("InvalidSecurityGroupRuleId.NotFound")
                                        },
                                    ) => {}
                                Err(failure) => return Err(failure),
                                Ok(_) => return Ok(false),
                            }
                        }
                    }
                    Ok(true)
                },
            )
            .await?;
        let rules: Vec<_> = result
            .security_group_rules()
            .iter()
            .filter(|rule| rule.is_egress() == Some(!is_ingress))
            .cloned()
            .collect();

        if rules.is_empty() {
            return Ok(ReadOutcome::not_found(id.clone()));
        }

        // Use the first rule for common attributes.
        let first_rule = &rules[0];

        // Override rule IDs with comma-separated values (multi-rule support).
        let rule_ids: Vec<String> = rules
            .iter()
            .filter_map(|r| r.security_group_rule_id().map(String::from))
            .collect();
        let combined_rule_id = (!rule_ids.is_empty())
            .then(|| Value::Concrete(ConcreteValue::String(rule_ids.join(",").into())));

        // IPv4 CIDR (CidrIp in schema maps to CidrIpv4 in SDK).
        let cidr_ip = first_rule
            .cidr_ipv4()
            .map(|cidr| Value::Concrete(ConcreteValue::String(cidr.to_string().into())));

        // Referenced security-group fields live in a nested SDK structure.
        let referenced_group_id = first_rule
            .referenced_group_info()
            .and_then(|group| group.group_id())
            .map(|group_id| Value::Concrete(ConcreteValue::String(group_id.to_string().into())));
        let source_security_group_owner_id = first_rule
            .referenced_group_info()
            .and_then(|group| group.user_id())
            .map(|owner_id| Value::Concrete(ConcreteValue::String(owner_id.to_string().into())));

        if is_ingress {
            let fields = Self::extract_ec2_security_group_ingress_attributes(first_rule)
                .map_security_group_rule_id(|rule_id| combined_rule_id.or(rule_id));
            let (_, model) = fields.into_model(
                id,
                Ec2SecurityGroupIngressReadModelSupplement {
                    cidr_ip,
                    source_security_group_owner_id,
                    source_security_group_id: referenced_group_id,
                },
            )?;
            found_managed_read(id, applied_identifier, model)
        } else {
            let fields = Self::extract_ec2_security_group_egress_attributes(first_rule)
                .map_security_group_rule_id(|rule_id| combined_rule_id.or(rule_id));
            let (_, model) = fields.into_model(
                id,
                Ec2SecurityGroupEgressReadModelSupplement {
                    cidr_ip,
                    source_security_group_owner_id,
                    destination_security_group_id: referenced_group_id,
                },
            )?;
            found_managed_read(id, applied_identifier, model)
        }
    }

    /// Create an EC2 Security Group Rule (shared between ingress and egress)
    pub(crate) async fn create_ec2_security_group_rule(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        input: SecurityGroupRuleSendInput,
        is_ingress: bool,
    ) -> ProviderResult<CreateCompletion> {
        let sg_id = input.group_id.clone().ok_or_else(|| {
            ProviderError::invalid_input("Security Group ID (group_id) is required")
                .for_resource(resource.id.clone())
        })?;
        let permission = build_security_group_rule_permission(&input);
        let (identifier, outcome) = self
            .create_ec2_security_group_rule_with_permission(resource, sg_id, permission, is_ingress)
            .await?;
        Ok(self.create_outcome_from_read(
            &resource.id,
            identifier,
            resource.resolved_attributes(),
            outcome,
        ))
    }

    async fn create_ec2_security_group_rule_with_permission(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
        sg_id: String,
        permission: carina_aws_types::sdk::ec2::types::IpPermission,
        is_ingress: bool,
    ) -> ProviderResult<(AppliedIdentifier, Result<ReadOutcome, AwsReadError>)> {
        let rule_ids: Vec<String> = if is_ingress {
            let result = self
                .ec2_client
                .authorize_security_group_ingress()
                .group_id(&sg_id)
                .ip_permissions(permission)
                .send()
                .await
                .map_err(|e| {
                    api_error_with_meta("Failed to create ingress rule", e)
                        .for_resource(resource.id.clone())
                })?;

            result
                .security_group_rules()
                .iter()
                .filter_map(|r| r.security_group_rule_id().map(String::from))
                .collect()
        } else {
            let result = self
                .ec2_client
                .authorize_security_group_egress()
                .group_id(&sg_id)
                .ip_permissions(permission)
                .send()
                .await
                .map_err(|e| {
                    api_error_with_meta("Failed to create egress rule", e)
                        .for_resource(resource.id.clone())
                })?;

            result
                .security_group_rules()
                .iter()
                .filter_map(|r| r.security_group_rule_id().map(String::from))
                .collect()
        };

        // Read back using rule IDs (reliable identifier)
        let identifier = rule_ids.join(",");
        let operation = if is_ingress {
            "ec2.AuthorizeSecurityGroupIngress"
        } else {
            "ec2.AuthorizeSecurityGroupEgress"
        };
        for rule_id in &rule_ids {
            crate::helpers::applied_identifier(&resource.id, operation, rule_id)?;
        }
        let identifier = crate::helpers::applied_identifier(&resource.id, operation, identifier)?;
        let outcome = self
            .read_ec2_security_group_rule(&resource.id, &identifier, is_ingress)
            .await;
        Ok((identifier, outcome))
    }

    /// Delete an EC2 Security Group Rule (deletes all rules by identifier)
    pub(crate) async fn delete_ec2_security_group_rule(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        is_ingress: bool,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        // identifier is comma-separated rule IDs (e.g., "sgr-123,sgr-456")
        let rule_ids: Vec<&str> = identifier.split(',').collect();

        // Look up the rules to get the security group ID
        let mut req = self.ec2_client.describe_security_group_rules();
        for rule_id in &rule_ids {
            req = req.security_group_rule_ids(*rule_id);
        }
        let result = req.send().await.map_err(|e| {
            api_error_with_meta("Failed to describe security group rules", e)
                .for_resource(id.clone())
        })?;

        let rules = result.security_group_rules();
        if rules.is_empty() {
            return Err(
                ProviderError::not_found("Security Group Rule not found").for_resource(id.clone())
            );
        }

        let sg_id = rules[0].group_id().ok_or_else(|| {
            ProviderError::internal("Rule has no security group ID").for_resource(id.clone())
        })?;

        // Delete all rules at once
        if is_ingress {
            let mut request = self
                .ec2_client
                .revoke_security_group_ingress()
                .group_id(sg_id);
            for rule_id in &rule_ids {
                request = request.security_group_rule_ids(*rule_id);
            }
            request.send().await.map_err(|e| {
                api_error_with_meta("Failed to delete ingress rules", e).for_resource(id.clone())
            })?;
        } else {
            let mut request = self
                .ec2_client
                .revoke_security_group_egress()
                .group_id(sg_id);
            for rule_id in &rule_ids {
                request = request.security_group_rule_ids(*rule_id);
            }
            request.send().await.map_err(|e| {
                api_error_with_meta("Failed to delete egress rules", e).for_resource(id.clone())
            })?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn invalid_ip_protocol_is_an_error_not_an_all_protocols_default() {
        let mut resource = Resource::with_provider("aws", "ec2.SecurityGroupIngress", "test", None);
        resource.set_attr(
            "ip_protocol".to_string(),
            Value::Concrete(ConcreteValue::String("not-a-protocol".into())),
        );

        let error = match crate::send_models_generated::Ec2SecurityGroupIngressCreateInput::decode(
            &resource,
            crate::test_resource_schema("ec2.SecurityGroupIngress"),
        ) {
            Ok(_) => panic!("invalid ip_protocol must not fall back to -1"),
            Err(error) => error,
        };
        let error =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error);
        assert!(
            error
                .to_string()
                .contains("does not exactly match a declared API value")
        );
    }

    // --- Route composite identifier parsing tests ---

    #[test]
    fn test_route_identifier_parsing() {
        let identifier = "rtb-12345678|0.0.0.0/0";
        let (route_table_id, destination) = identifier.split_once('|').unwrap();
        assert_eq!(route_table_id, "rtb-12345678");
        assert_eq!(destination, "0.0.0.0/0");
    }

    #[test]
    fn test_route_identifier_parsing_no_separator() {
        let identifier = "rtb-12345678";
        assert_eq!(identifier.split_once('|'), None);
    }

    #[test]
    fn test_route_identifier_parsing_ipv6_destination() {
        let identifier = "rtb-12345678|::/0";
        let (route_table_id, destination) = identifier.split_once('|').unwrap();
        assert_eq!(route_table_id, "rtb-12345678");
        assert_eq!(destination, "::/0");
    }

    // --- Security group rule referenced group extraction ---

    #[test]
    fn test_security_group_rule_referenced_group() {
        let ref_group = carina_aws_types::sdk::ec2::types::ReferencedSecurityGroup::builder()
            .group_id("sg-ref-12345678")
            .build();
        let rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
            .security_group_rule_id("sgr-12345678")
            .group_id("sg-12345678")
            .ip_protocol("tcp")
            .from_port(443)
            .to_port(443)
            .referenced_group_info(ref_group)
            .build();

        // Replicate logic from read_ec2_security_group_rule for ingress
        let source_security_group_id: Option<Value> = rule
            .referenced_group_info()
            .and_then(|group| group.group_id())
            .map(|group_id| Value::Concrete(ConcreteValue::String(group_id.to_string().into())));

        carina_core::assert_differ_eq!(
            source_security_group_id.as_ref(),
            Some(&Value::Concrete(ConcreteValue::String(
                "sg-ref-12345678".to_string().into()
            )))
        );
    }

    #[test]
    fn test_security_group_rule_cidr_ipv4() {
        let rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
            .security_group_rule_id("sgr-12345678")
            .group_id("sg-12345678")
            .ip_protocol("tcp")
            .from_port(80)
            .to_port(80)
            .cidr_ipv4("10.0.0.0/8")
            .build();

        // Replicate logic from read_ec2_security_group_rule
        let cidr_ip: Option<Value> = rule
            .cidr_ipv4()
            .map(|cidr_ip| Value::Concrete(ConcreteValue::String(cidr_ip.to_string().into())));

        carina_core::assert_differ_eq!(
            cidr_ip.as_ref(),
            Some(&Value::Concrete(ConcreteValue::String(
                "10.0.0.0/8".to_string().into()
            )))
        );
    }

    // --- Security group rule is_egress filtering ---

    #[test]
    fn test_security_group_rule_is_egress_filtering() {
        let ingress_rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
            .security_group_rule_id("sgr-ingress")
            .is_egress(false)
            .build();
        let egress_rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
            .security_group_rule_id("sgr-egress")
            .is_egress(true)
            .build();

        let rules = [ingress_rule, egress_rule];

        // Filter for ingress (is_ingress=true means is_egress should be false)
        let ingress_filtered: Vec<_> = rules
            .iter()
            .filter(|rule| rule.is_egress() == Some(false))
            .collect();
        assert_eq!(ingress_filtered.len(), 1);
        assert_eq!(
            ingress_filtered[0].security_group_rule_id(),
            Some("sgr-ingress")
        );

        // Filter for egress (is_ingress=false means is_egress should be true)
        let egress_filtered: Vec<_> = rules
            .iter()
            .filter(|rule| rule.is_egress() == Some(true))
            .collect();
        assert_eq!(egress_filtered.len(), 1);
        assert_eq!(
            egress_filtered[0].security_group_rule_id(),
            Some("sgr-egress")
        );
    }

    // --- Security group rule comma-separated identifiers ---

    #[test]
    fn test_security_group_rule_comma_separated_ids() {
        // Tests the comma-separated rule ID pattern used in multi-rule support
        let identifier = "sgr-111,sgr-222,sgr-333";
        let rule_ids: Vec<&str> = identifier.split(',').collect();
        assert_eq!(rule_ids.len(), 3);
        assert_eq!(rule_ids[0], "sgr-111");
        assert_eq!(rule_ids[1], "sgr-222");
        assert_eq!(rule_ids[2], "sgr-333");
    }

    #[test]
    fn test_security_group_rule_single_id() {
        let identifier = "sgr-111";
        let rule_ids: Vec<&str> = identifier.split(',').collect();
        assert_eq!(rule_ids.len(), 1);
        assert_eq!(rule_ids[0], "sgr-111");
    }
}
