use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::provider::{ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, Value,
};

use crate::AwsProvider;
use crate::error_helpers::api_error_with_meta;
use crate::provider::TypedCreateCompletion;
use crate::read_model::{AbsentWhen, AwsReadError, ReadScope, found_managed_read};
use crate::read_models_generated::Ec2RouteReadModelSupplement;
use crate::send_models_generated::{Ec2RouteCreateInput, Ec2RouteUpdateInput};

impl AwsProvider {
    /// Read an EC2 Route (routes are identified by route_table_id + destination)
    pub(crate) async fn read_ec2_route(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
    ) -> Result<ReadOutcome, AwsReadError> {
        let scope = ReadScope::new(id, identifier);
        // Parse composite identifier: route_table_id|destination_cidr_block
        let applied_identifier = identifier;
        let identifier = identifier.as_str();

        let Some((route_table_id, destination_cidr_block)) = identifier.split_once('|') else {
            return Ok(ReadOutcome::not_found(id.clone()));
        };

        // Describe the route table to get its routes
        // This missing-identifier code is unmodeled in the EC2 Smithy model.
        // Measured ap-northeast-1, 2026-12-15: DescribeRouteTables for an
        // unknown identifier returns InvalidRouteTableID.NotFound.
        // A route cannot outlive the table from its own composite identifier.
        let result = scope
            .send(
                "Failed to describe route table",
                AbsentWhen::code("InvalidRouteTableID.NotFound"),
                |identifier| {
                    self.ec2_client
                        .describe_route_tables()
                        .route_table_ids(identifier.as_str().split('|').next().unwrap_or_default())
                },
            )
            .await?;

        if let Some(rt) = result.route_tables().first() {
            // Find the route matching destination_cidr_block
            for route in rt.routes() {
                if route.destination_cidr_block() == Some(destination_cidr_block) {
                    let fields = Self::extract_ec2_route_attributes(route);

                    let (_, model) = fields.into_model(
                        id,
                        Ec2RouteReadModelSupplement {
                            // Route does not carry its parent table in the SDK
                            // response, so the request target supplies it.
                            route_table_id: Value::Concrete(ConcreteValue::String(
                                route_table_id.to_string().into(),
                            )),
                        },
                    )?;
                    return found_managed_read(id, applied_identifier, model);
                }
            }
        }

        Ok(ReadOutcome::not_found(id.clone()))
    }

    /// Create an EC2 Route
    pub(crate) async fn create_ec2_route(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    ) -> ProviderResult<TypedCreateCompletion> {
        let input = Ec2RouteCreateInput::decode(resource)?;
        let sent = input.sent();
        let crate::send_models_generated::Ec2RouteCreateParts {
            destination_cidr_block: destination_cidr,
            gateway_id,
            nat_gateway_id,
            route_table_id,
        } = input.into_parts();
        let destination_cidr = destination_cidr.into_inner();
        let gateway_id = gateway_id.into_inner();
        let nat_gateway_id = nat_gateway_id.into_inner();
        let route_table_id = route_table_id.into_inner();
        let destination_cidr = destination_cidr.ok_or_else(|| {
            ProviderError::invalid_input("destination_cidr_block is required")
                .for_resource(resource.id.clone())
        })?;

        let mut req = self
            .ec2_client
            .create_route()
            .route_table_id(&route_table_id)
            .destination_cidr_block(&destination_cidr);

        // Add gateway_id if specified
        if let Some(gateway_id) = gateway_id {
            req = req.gateway_id(gateway_id);
        }

        // Add nat_gateway_id if specified
        if let Some(nat_gateway_id) = nat_gateway_id {
            req = req.nat_gateway_id(nat_gateway_id);
        }

        req.send().await.map_err(|e| {
            api_error_with_meta("Failed to create route", e).for_resource(resource.id.clone())
        })?;

        // Route identifier is route_table_id|destination_cidr_block
        let identifier = format!("{}|{}", route_table_id, destination_cidr);
        let identifier =
            crate::helpers::applied_identifier(&resource.id, "ec2.CreateRoute", identifier)?;
        let outcome = self.read_ec2_route(&resource.id, &identifier).await;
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

    /// Update an EC2 Route (replace the route)
    pub(crate) async fn update_ec2_route(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        to: &crate::helpers::UpdateResource,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let input = Ec2RouteUpdateInput::decode(to)?;
        let crate::send_models_generated::Ec2RouteUpdateParts {
            gateway_id,
            nat_gateway_id,
        } = input.into_parts();
        let gateway_id = gateway_id.into_inner();
        let nat_gateway_id = nat_gateway_id.into_inner();
        let mut removed_target = None;
        let gateway_id = gateway_id.resolve(|| {
            removed_target = Some("gateway_id");
            Ok(None)
        })?;
        let nat_gateway_id = nat_gateway_id.resolve(|| {
            removed_target = Some("nat_gateway_id");
            Ok(None)
        })?;
        if gateway_id.is_none()
            && nat_gateway_id.is_none()
            && let Some(removed_target) = removed_target
        {
            return Err(crate::helpers::removal_error(
                &id,
                removed_target,
                "ReplaceRoute requires a target",
            ));
        }
        let Some((route_table_id, destination_cidr)) = identifier.as_str().split_once('|') else {
            return Err(ProviderError::invalid_input(format!(
                "Invalid route identifier: {}",
                identifier.as_str()
            ))
            .for_resource(id.clone()));
        };

        let mut req = self
            .ec2_client
            .replace_route()
            .route_table_id(route_table_id)
            .destination_cidr_block(destination_cidr);

        // Add gateway_id if specified
        if let Some(gateway_id) = gateway_id {
            req = req.gateway_id(gateway_id);
        }

        // Add nat_gateway_id if specified
        if let Some(nat_gateway_id) = nat_gateway_id {
            req = req.nat_gateway_id(nat_gateway_id);
        }

        req.send().await.map_err(|e| {
            api_error_with_meta("Failed to update route", e).for_resource(id.clone())
        })?;

        // Route identifier is route_table_id|destination_cidr_block
        let identifier = format!("{}|{}", route_table_id, destination_cidr);
        let identifier = crate::helpers::applied_identifier(&id, "ec2.ReplaceRoute", identifier)?;
        Ok(self.read_ec2_route(&id, &identifier).await)
    }

    /// Delete an EC2 Route
    pub(crate) async fn delete_ec2_route(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        // Parse composite identifier: route_table_id|destination_cidr_block
        let Some((route_table_id, destination_cidr_block)) = identifier.split_once('|') else {
            return Err(ProviderError::invalid_input(format!(
                "Invalid route identifier: {}",
                identifier
            ))
            .for_resource(id));
        };

        self.ec2_client
            .delete_route()
            .route_table_id(route_table_id)
            .destination_cidr_block(destination_cidr_block)
            .send()
            .await
            .map_err(|e| api_error_with_meta("Failed to delete route", e).for_resource(id))?;

        Ok(())
    }
}
