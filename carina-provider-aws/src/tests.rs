//! Tests for generated provider methods and integration patterns

use std::collections::HashMap;

use indexmap::IndexMap;

use carina_core::provider::ProviderNormalizer;
use carina_core::resource::{ConcreteValue, Value};
use carina_core::schema::Shape;

use crate::{AwsNormalizer, AwsProvider};

#[test]
fn flow_log_resource_ids_are_order_insensitive() {
    let config = crate::schemas::generated::ec2::flow_log::ec2_flow_log_config();
    let resource_ids = config
        .schema
        .attributes()
        .get("resource_ids")
        .expect("resource_ids attribute");

    assert!(matches!(
        config.schema.shape_of(resource_ids.attr_type()),
        Shape::List { ordered: false, .. }
    ));
}

// --- extract_ec2_vpc_attributes tests ---

#[test]
fn test_extract_ec2_vpc_attributes() {
    let vpc = carina_aws_types::sdk::ec2::types::Vpc::builder()
        .vpc_id("vpc-12345678")
        .cidr_block("10.0.0.0/16")
        .instance_tenancy(carina_aws_types::sdk::ec2::types::Tenancy::Default)
        .build();
    let fields = AwsProvider::extract_ec2_vpc_attributes(&vpc);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("vpc-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.cidr_block(),
        Some(&Value::Concrete(ConcreteValue::String(
            "10.0.0.0/16".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.instance_tenancy(),
        Some(&Value::Concrete(ConcreteValue::String(
            "default".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_vpc_attributes_minimal() {
    let vpc = carina_aws_types::sdk::ec2::types::Vpc::builder().build();
    let fields = AwsProvider::extract_ec2_vpc_attributes(&vpc);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
    assert!(fields.applied_identifier().is_none());
}

// --- extract_ec2_subnet_attributes tests ---

#[test]
fn test_extract_ec2_subnet_attributes() {
    let subnet = carina_aws_types::sdk::ec2::types::Subnet::builder()
        .subnet_id("subnet-12345678")
        .vpc_id("vpc-12345678")
        .cidr_block("10.0.1.0/24")
        .availability_zone("ap-northeast-1a")
        .map_public_ip_on_launch(false)
        .build();
    let fields = AwsProvider::extract_ec2_subnet_attributes(&subnet);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("subnet-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.subnet_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "subnet-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.cidr_block(),
        Some(&Value::Concrete(ConcreteValue::String(
            "10.0.1.0/24".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.availability_zone(),
        Some(&Value::Concrete(ConcreteValue::String(
            "ap-northeast-1a".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.map_public_ip_on_launch(),
        Some(&Value::Concrete(ConcreteValue::Bool(false)))
    );
}

#[test]
fn test_extract_ec2_subnet_attributes_minimal() {
    let subnet = carina_aws_types::sdk::ec2::types::Subnet::builder().build();
    let fields = AwsProvider::extract_ec2_subnet_attributes(&subnet);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

#[test]
fn test_extract_ec2_subnet_attributes_with_private_dns_name_options() {
    use carina_aws_types::sdk::ec2::types::{HostnameType, PrivateDnsNameOptionsOnLaunch};

    let dns_options = PrivateDnsNameOptionsOnLaunch::builder()
        .hostname_type(HostnameType::IpName)
        .enable_resource_name_dns_a_record(true)
        .enable_resource_name_dns_aaaa_record(false)
        .build();

    let subnet = carina_aws_types::sdk::ec2::types::Subnet::builder()
        .subnet_id("subnet-12345678")
        .vpc_id("vpc-12345678")
        .cidr_block("10.0.1.0/24")
        .private_dns_name_options_on_launch(dns_options)
        .build();

    let fields = AwsProvider::extract_ec2_subnet_attributes(&subnet);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("subnet-12345678".to_string()));

    // Verify the struct is extracted as a Value::Map
    let dns_value = fields
        .private_dns_name_options_on_launch()
        .expect("private_dns_name_options_on_launch should be present");

    if let Value::Concrete(ConcreteValue::Map(fields)) = dns_value {
        carina_core::assert_differ_eq!(
            fields.get("hostname_type"),
            Some(&Value::Concrete(ConcreteValue::String(
                "ip-name".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            fields.get("enable_resource_name_dns_a_record"),
            Some(&Value::Concrete(ConcreteValue::Bool(true)))
        );
        carina_core::assert_differ_eq!(
            fields.get("enable_resource_name_dns_aaaa_record"),
            Some(&Value::Concrete(ConcreteValue::Bool(false)))
        );
    } else {
        panic!(
            "Expected Value::Map for private_dns_name_options_on_launch, got {:?}",
            dns_value
        );
    }
}

// --- extract_ec2_internet_gateway_attributes tests ---

#[test]
fn test_extract_ec2_internet_gateway_attributes() {
    let igw = carina_aws_types::sdk::ec2::types::InternetGateway::builder()
        .internet_gateway_id("igw-12345678")
        .build();
    let fields = AwsProvider::extract_ec2_internet_gateway_attributes(&igw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("igw-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.internet_gateway_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "igw-12345678".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_internet_gateway_attributes_minimal() {
    let igw = carina_aws_types::sdk::ec2::types::InternetGateway::builder().build();
    let fields = AwsProvider::extract_ec2_internet_gateway_attributes(&igw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
    assert!(fields.applied_identifier().is_none());
}

// --- extract_ec2_route_table_attributes tests ---

#[test]
fn test_extract_ec2_route_table_attributes() {
    let rt = carina_aws_types::sdk::ec2::types::RouteTable::builder()
        .route_table_id("rtb-12345678")
        .vpc_id("vpc-12345678")
        .build();
    let fields = AwsProvider::extract_ec2_route_table_attributes(&rt);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("rtb-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.route_table_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "rtb-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-12345678".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_route_table_attributes_minimal() {
    let rt = carina_aws_types::sdk::ec2::types::RouteTable::builder().build();
    let fields = AwsProvider::extract_ec2_route_table_attributes(&rt);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

// --- extract_ec2_route_attributes tests ---

#[test]
fn test_extract_ec2_route_attributes() {
    let route = carina_aws_types::sdk::ec2::types::Route::builder()
        .destination_cidr_block("0.0.0.0/0")
        .gateway_id("igw-12345678")
        .build();
    let fields = AwsProvider::extract_ec2_route_attributes(&route);
    let identifier = fields.applied_identifier().clone();
    // Route extraction returns None (no single identifier)
    assert_eq!(identifier, None);
    carina_core::assert_differ_eq!(
        fields.destination_cidr_block(),
        Some(&Value::Concrete(ConcreteValue::String(
            "0.0.0.0/0".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.gateway_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "igw-12345678".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_route_attributes_with_nat_gateway() {
    let route = carina_aws_types::sdk::ec2::types::Route::builder()
        .destination_cidr_block("10.0.0.0/8")
        .nat_gateway_id("nat-12345678")
        .build();
    let fields = AwsProvider::extract_ec2_route_attributes(&route);
    carina_core::assert_differ_eq!(
        fields.destination_cidr_block(),
        Some(&Value::Concrete(ConcreteValue::String(
            "10.0.0.0/8".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.nat_gateway_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "nat-12345678".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_route_attributes_ignores_unsupported() {
    // transit_gateway_id is not in the schema, so it should not be extracted
    let route = carina_aws_types::sdk::ec2::types::Route::builder()
        .destination_cidr_block("172.16.0.0/12")
        .transit_gateway_id("tgw-12345678")
        .build();
    let fields = AwsProvider::extract_ec2_route_attributes(&route);
    carina_core::assert_differ_eq!(
        fields.destination_cidr_block(),
        Some(&Value::Concrete(ConcreteValue::String(
            "172.16.0.0/12".to_string().into()
        )))
    );
}

// --- extract_ec2_security_group_attributes tests ---

#[test]
fn test_extract_ec2_security_group_attributes() {
    let sg = carina_aws_types::sdk::ec2::types::SecurityGroup::builder()
        .group_id("sg-12345678")
        .group_name("test-sg")
        .description("Test security group")
        .vpc_id("vpc-12345678")
        .build();
    let fields = AwsProvider::extract_ec2_security_group_attributes(&sg);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("sg-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.group_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "sg-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.group_name(),
        Some(&Value::Concrete(ConcreteValue::String(
            "test-sg".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.description(),
        Some(&Value::Concrete(ConcreteValue::String(
            "Test security group".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-12345678".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_security_group_attributes_minimal() {
    let sg = carina_aws_types::sdk::ec2::types::SecurityGroup::builder().build();
    let fields = AwsProvider::extract_ec2_security_group_attributes(&sg);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

// --- extract_ec2_security_group_ingress_attributes tests ---

#[test]
fn test_extract_ec2_security_group_ingress_attributes() {
    let rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
        .security_group_rule_id("sgr-12345678")
        .group_id("sg-12345678")
        .ip_protocol("tcp")
        .from_port(443)
        .to_port(443)
        .description("HTTPS")
        .build();
    let fields = AwsProvider::extract_ec2_security_group_ingress_attributes(&rule);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("sgr-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.security_group_rule_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "sgr-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.group_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "sg-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.ip_protocol(),
        Some(&Value::Concrete(ConcreteValue::String(
            "tcp".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.from_port(),
        Some(&Value::Concrete(ConcreteValue::Int(443)))
    );
    carina_core::assert_differ_eq!(
        fields.to_port(),
        Some(&Value::Concrete(ConcreteValue::Int(443)))
    );
    carina_core::assert_differ_eq!(
        fields.description(),
        Some(&Value::Concrete(ConcreteValue::String(
            "HTTPS".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_security_group_ingress_attributes_with_prefix_list() {
    let rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
        .security_group_rule_id("sgr-99999999")
        .group_id("sg-12345678")
        .ip_protocol("tcp")
        .from_port(80)
        .to_port(80)
        .prefix_list_id("pl-12345678")
        .build();
    let fields = AwsProvider::extract_ec2_security_group_ingress_attributes(&rule);
    carina_core::assert_differ_eq!(
        fields.source_prefix_list_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "pl-12345678".to_string().into()
        )))
    );
}

// --- extract_ec2_security_group_egress_attributes tests ---

#[test]
fn test_extract_ec2_security_group_egress_attributes() {
    let rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
        .security_group_rule_id("sgr-87654321")
        .group_id("sg-12345678")
        .ip_protocol("-1")
        .from_port(0)
        .to_port(0)
        .build();
    let fields = AwsProvider::extract_ec2_security_group_egress_attributes(&rule);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("sgr-87654321".to_string()));
    carina_core::assert_differ_eq!(
        fields.group_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "sg-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.ip_protocol(),
        Some(&Value::Concrete(ConcreteValue::String(
            "-1".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.from_port(),
        Some(&Value::Concrete(ConcreteValue::Int(0)))
    );
    carina_core::assert_differ_eq!(
        fields.to_port(),
        Some(&Value::Concrete(ConcreteValue::Int(0)))
    );
}

#[test]
fn test_extract_ec2_security_group_egress_attributes_with_prefix_list() {
    let rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
        .security_group_rule_id("sgr-11111111")
        .group_id("sg-12345678")
        .ip_protocol("tcp")
        .from_port(443)
        .to_port(443)
        .prefix_list_id("pl-87654321")
        .build();
    let fields = AwsProvider::extract_ec2_security_group_egress_attributes(&rule);
    carina_core::assert_differ_eq!(
        fields.destination_prefix_list_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "pl-87654321".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_security_group_egress_attributes_with_ipv6() {
    let rule = carina_aws_types::sdk::ec2::types::SecurityGroupRule::builder()
        .security_group_rule_id("sgr-22222222")
        .group_id("sg-12345678")
        .ip_protocol("-1")
        .from_port(0)
        .to_port(0)
        .cidr_ipv6("::/0")
        .build();
    let fields = AwsProvider::extract_ec2_security_group_egress_attributes(&rule);
    carina_core::assert_differ_eq!(
        fields.cidr_ipv6(),
        Some(&Value::Concrete(ConcreteValue::String(
            "::/0".to_string().into()
        )))
    );
}

// --- EC2 route table route extraction from describe response ---

#[test]
fn test_route_table_routes_extraction() {
    // Simulates the route extraction logic in read_ec2_route_table
    let route1 = carina_aws_types::sdk::ec2::types::Route::builder()
        .destination_cidr_block("10.0.0.0/16")
        .gateway_id("local")
        .build();
    let route2 = carina_aws_types::sdk::ec2::types::Route::builder()
        .destination_cidr_block("0.0.0.0/0")
        .gateway_id("igw-12345678")
        .build();

    let rt = carina_aws_types::sdk::ec2::types::RouteTable::builder()
        .route_table_id("rtb-12345678")
        .vpc_id("vpc-12345678")
        .routes(route1)
        .routes(route2)
        .build();

    // Replicate route extraction logic from read_ec2_route_table
    let mut routes_list: Vec<Value> = Vec::new();
    for route in rt.routes() {
        let mut route_map = IndexMap::new();
        if let Some(dest) = route.destination_cidr_block() {
            route_map.insert(
                "destination".to_string(),
                Value::Concrete(ConcreteValue::String(dest.to_string().into())),
            );
        }
        if let Some(gw) = route.gateway_id() {
            route_map.insert(
                "gateway_id".to_string(),
                Value::Concrete(ConcreteValue::String(gw.to_string().into())),
            );
        }
        if !route_map.is_empty() {
            routes_list.push(Value::Concrete(ConcreteValue::Map(route_map)));
        }
    }

    assert_eq!(routes_list.len(), 2);
    if let Value::Concrete(ConcreteValue::Map(ref map)) = routes_list[0] {
        carina_core::assert_differ_eq!(
            map.get("destination"),
            Some(&Value::Concrete(ConcreteValue::String(
                "10.0.0.0/16".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            map.get("gateway_id"),
            Some(&Value::Concrete(ConcreteValue::String(
                "local".to_string().into()
            )))
        );
    }
    if let Value::Concrete(ConcreteValue::Map(ref map)) = routes_list[1] {
        carina_core::assert_differ_eq!(
            map.get("destination"),
            Some(&Value::Concrete(ConcreteValue::String(
                "0.0.0.0/0".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            map.get("gateway_id"),
            Some(&Value::Concrete(ConcreteValue::String(
                "igw-12345678".to_string().into()
            )))
        );
    }
}

#[test]
fn test_route_table_routes_extraction_empty() {
    let rt = carina_aws_types::sdk::ec2::types::RouteTable::builder()
        .route_table_id("rtb-12345678")
        .build();
    assert!(rt.routes().is_empty());
}

// --- Internet Gateway attachment extraction ---

#[test]
fn test_internet_gateway_attachment_extraction() {
    // Simulates the vpc_id extraction from IGW attachments
    let attachment = carina_aws_types::sdk::ec2::types::InternetGatewayAttachment::builder()
        .vpc_id("vpc-12345678")
        .state(carina_aws_types::sdk::ec2::types::AttachmentStatus::from(
            "available",
        ))
        .build();
    let igw = carina_aws_types::sdk::ec2::types::InternetGateway::builder()
        .internet_gateway_id("igw-12345678")
        .attachments(attachment)
        .build();

    // Replicate logic from read_ec2_internet_gateway
    let mut manual_attributes: HashMap<String, Value> = HashMap::new();
    if let Some(att) = igw.attachments().first()
        && let Some(vpc_id) = att.vpc_id()
    {
        manual_attributes.insert(
            "vpc_id".to_string(),
            Value::Concrete(ConcreteValue::String(vpc_id.to_string().into())),
        );
    }

    carina_core::assert_differ_eq!(
        manual_attributes.get("vpc_id"),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-12345678".to_string().into()
        )))
    );
}

#[test]
fn test_internet_gateway_no_attachment() {
    let igw = carina_aws_types::sdk::ec2::types::InternetGateway::builder()
        .internet_gateway_id("igw-12345678")
        .build();

    let mut manual_attributes: HashMap<String, Value> = HashMap::new();
    if let Some(att) = igw.attachments().first()
        && let Some(vpc_id) = att.vpc_id()
    {
        manual_attributes.insert(
            "vpc_id".to_string(),
            Value::Concrete(ConcreteValue::String(vpc_id.to_string().into())),
        );
    }

    assert!(!manual_attributes.contains_key("vpc_id"));
}

// --- extract_ec2_subnet_attributes with map_public_ip_on_launch true ---

#[test]
fn test_extract_ec2_subnet_attributes_map_public_ip_true() {
    let subnet = carina_aws_types::sdk::ec2::types::Subnet::builder()
        .subnet_id("subnet-12345678")
        .vpc_id("vpc-12345678")
        .cidr_block("10.0.1.0/24")
        .availability_zone("ap-northeast-1a")
        .map_public_ip_on_launch(true)
        .build();
    let fields = AwsProvider::extract_ec2_subnet_attributes(&subnet);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("subnet-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.map_public_ip_on_launch(),
        Some(&Value::Concrete(ConcreteValue::Bool(true)))
    );
}

#[tokio::test]
async fn test_subnet_availability_zone_survives_normalize_desired() {
    let mut resource =
        carina_core::resource::Resource::with_provider("aws", "ec2.Subnet", "test-subnet", None);
    resource.set_attr(
        "availability_zone".to_string(),
        Value::Concrete(ConcreteValue::String("ap-northeast-1a".to_string().into())),
    );
    let mut resources = vec![resource.into()];

    AwsNormalizer
        .normalize_desired(&mut resources)
        .await
        .expect("desired normalization should succeed");

    carina_core::assert_differ_eq!(
        resources[0].get_attr("availability_zone"),
        Some(&Value::Concrete(ConcreteValue::String(
            "ap-northeast-1a".to_string().into()
        )))
    );
}

// --- Subnet DNS hostname_type enum conversion ---

#[test]
fn test_subnet_hostname_type_canonical_value_to_aws_sdk() {
    use carina_aws_types::sdk::ec2::types::HostnameType;

    // Core sends the provider the canonical API spelling.
    let aws_value = "ip-name";
    let hostname_type = HostnameType::from(aws_value);
    assert_eq!(hostname_type, HostnameType::IpName);

    let aws_value2 = "resource-name";
    let hostname_type2 = HostnameType::from(aws_value2);
    assert_eq!(hostname_type2, HostnameType::ResourceName);
}

// --- Subnet modify_subnet_attributes: DNS options must be separate API calls ---
// The AWS ModifySubnetAttribute API only allows modifying one attribute at a time.
// See: https://docs.aws.amazon.Com/AWSEC2/latest/APIReference/API_ModifySubnetAttribute.html
// "You can only modify one attribute at a time."
// This test verifies that private_dns_name_options_on_launch fields are parsed
// correctly for separate API calls.

#[test]
fn test_subnet_dns_options_fields_parsed_separately() {
    // Simulate the attributes map that would be passed to modify_subnet_attributes
    let mut fields: HashMap<String, Value> = HashMap::new();
    fields.insert(
        "hostname_type".to_string(),
        Value::Concrete(ConcreteValue::String("ip-name".to_string().into())),
    );
    fields.insert(
        "enable_resource_name_dns_a_record".to_string(),
        Value::Concrete(ConcreteValue::Bool(true)),
    );
    fields.insert(
        "enable_resource_name_dns_aaaa_record".to_string(),
        Value::Concrete(ConcreteValue::Bool(false)),
    );

    // Each field should be independently extractable for separate API calls
    if let Some(Value::Concrete(ConcreteValue::String(ht))) = fields.get("hostname_type") {
        assert_eq!(
            carina_aws_types::sdk::ec2::types::HostnameType::from(ht.expose_plaintext()),
            carina_aws_types::sdk::ec2::types::HostnameType::IpName
        );
    } else {
        panic!("hostname_type should be present and a String");
    }

    if let Some(Value::Concrete(ConcreteValue::Bool(v))) =
        fields.get("enable_resource_name_dns_a_record")
    {
        assert!(*v);
    } else {
        panic!("enable_resource_name_dns_a_record should be present and a Bool");
    }

    if let Some(Value::Concrete(ConcreteValue::Bool(v))) =
        fields.get("enable_resource_name_dns_aaaa_record")
    {
        assert!(!(*v));
    } else {
        panic!("enable_resource_name_dns_aaaa_record should be present and a Bool");
    }
}

// --- extract_ec2_eip_attributes tests ---

#[test]
fn test_extract_ec2_eip_attributes() {
    let addr = carina_aws_types::sdk::ec2::types::Address::builder()
        .allocation_id("eipalloc-12345678")
        .domain(carina_aws_types::sdk::ec2::types::DomainType::Vpc)
        .public_ip("203.0.113.1")
        .build();
    let fields = AwsProvider::extract_ec2_eip_attributes(&addr);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("eipalloc-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.allocation_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "eipalloc-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.domain(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.public_ip(),
        Some(&Value::Concrete(ConcreteValue::String(
            "203.0.113.1".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_eip_attributes_minimal() {
    let addr = carina_aws_types::sdk::ec2::types::Address::builder().build();
    let fields = AwsProvider::extract_ec2_eip_attributes(&addr);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
    assert!(fields.applied_identifier().is_none());
}

// --- extract_ec2_nat_gateway_attributes tests ---

#[test]
fn test_extract_ec2_nat_gateway_attributes() {
    let nat_addr = carina_aws_types::sdk::ec2::types::NatGatewayAddress::builder()
        .allocation_id("eipalloc-12345678")
        .build();
    let ngw = carina_aws_types::sdk::ec2::types::NatGateway::builder()
        .nat_gateway_id("nat-12345678")
        .subnet_id("subnet-12345678")
        .connectivity_type(carina_aws_types::sdk::ec2::types::ConnectivityType::Public)
        .nat_gateway_addresses(nat_addr)
        .build();
    let fields = AwsProvider::extract_ec2_nat_gateway_attributes(&ngw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("nat-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.nat_gateway_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "nat-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.subnet_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "subnet-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.connectivity_type(),
        Some(&Value::Concrete(ConcreteValue::String(
            "public".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.allocation_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "eipalloc-12345678".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_nat_gateway_attributes_minimal() {
    let ngw = carina_aws_types::sdk::ec2::types::NatGateway::builder().build();
    let fields = AwsProvider::extract_ec2_nat_gateway_attributes(&ngw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

#[test]
fn test_extract_ec2_nat_gateway_attributes_private() {
    let ngw = carina_aws_types::sdk::ec2::types::NatGateway::builder()
        .nat_gateway_id("nat-87654321")
        .subnet_id("subnet-87654321")
        .connectivity_type(carina_aws_types::sdk::ec2::types::ConnectivityType::Private)
        .build();
    let fields = AwsProvider::extract_ec2_nat_gateway_attributes(&ngw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("nat-87654321".to_string()));
    carina_core::assert_differ_eq!(
        fields.connectivity_type(),
        Some(&Value::Concrete(ConcreteValue::String(
            "private".to_string().into()
        )))
    );
    // Private NAT gateways don't have allocation_id
    carina_core::assert_differ_eq!(fields.allocation_id(), None);
}

// --- extract_ec2_vpc_endpoint_attributes tests ---

#[test]
fn test_extract_ec2_vpc_endpoint_attributes() {
    let group = carina_aws_types::sdk::ec2::types::SecurityGroupIdentifier::builder()
        .group_id("sg-12345678")
        .build();
    let endpoint = carina_aws_types::sdk::ec2::types::VpcEndpoint::builder()
        .vpc_endpoint_id("vpce-12345678")
        .vpc_endpoint_type(carina_aws_types::sdk::ec2::types::VpcEndpointType::Gateway)
        .vpc_id("vpc-12345678")
        .service_name("com.amazonaws.ap-northeast-1.s3")
        .private_dns_enabled(false)
        .route_table_ids("rtb-12345678")
        .groups(group)
        .build();
    let fields = AwsProvider::extract_ec2_vpc_endpoint_attributes(&endpoint);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("vpce-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.vpc_endpoint_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpce-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.vpc_endpoint_type(),
        Some(&Value::Concrete(ConcreteValue::String(
            "Gateway".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.service_name(),
        Some(&Value::Concrete(ConcreteValue::String(
            "com.amazonaws.ap-northeast-1.s3".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.private_dns_enabled(),
        Some(&Value::Concrete(ConcreteValue::Bool(false)))
    );
    carina_core::assert_differ_eq!(
        fields.route_table_ids(),
        Some(&Value::Concrete(ConcreteValue::List(vec![
            Value::Concrete(ConcreteValue::String("rtb-12345678".to_string().into()))
        ])))
    );
    carina_core::assert_differ_eq!(
        fields.security_group_ids(),
        Some(&Value::Concrete(ConcreteValue::List(vec![
            Value::Concrete(ConcreteValue::String("sg-12345678".to_string().into()))
        ])))
    );
}

#[test]
fn test_extract_ec2_vpc_endpoint_attributes_minimal() {
    let endpoint = carina_aws_types::sdk::ec2::types::VpcEndpoint::builder().build();
    let fields = AwsProvider::extract_ec2_vpc_endpoint_attributes(&endpoint);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

#[test]
fn test_extract_ec2_vpc_endpoint_attributes_interface() {
    let group = carina_aws_types::sdk::ec2::types::SecurityGroupIdentifier::builder()
        .group_id("sg-99999999")
        .build();
    let endpoint = carina_aws_types::sdk::ec2::types::VpcEndpoint::builder()
        .vpc_endpoint_id("vpce-99999999")
        .vpc_endpoint_type(carina_aws_types::sdk::ec2::types::VpcEndpointType::Interface)
        .vpc_id("vpc-12345678")
        .service_name("com.amazonaws.ap-northeast-1.execute-api")
        .private_dns_enabled(true)
        .subnet_ids("subnet-12345678")
        .groups(group)
        .build();
    let fields = AwsProvider::extract_ec2_vpc_endpoint_attributes(&endpoint);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("vpce-99999999".to_string()));
    carina_core::assert_differ_eq!(
        fields.vpc_endpoint_type(),
        Some(&Value::Concrete(ConcreteValue::String(
            "Interface".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.private_dns_enabled(),
        Some(&Value::Concrete(ConcreteValue::Bool(true)))
    );
    carina_core::assert_differ_eq!(
        fields.subnet_ids(),
        Some(&Value::Concrete(ConcreteValue::List(vec![
            Value::Concrete(ConcreteValue::String("subnet-12345678".to_string().into()))
        ])))
    );
}

// --- extract_ec2_flow_log_attributes tests ---

#[test]
fn test_extract_ec2_flow_log_attributes() {
    let fl = carina_aws_types::sdk::ec2::types::FlowLog::builder()
        .flow_log_id("fl-12345678")
        .resource_id("vpc-12345678")
        .traffic_type(carina_aws_types::sdk::ec2::types::TrafficType::All)
        .log_destination_type(carina_aws_types::sdk::ec2::types::LogDestinationType::S3)
        .log_destination("arn:aws:s3:::my-bucket")
        .max_aggregation_interval(600)
        .flow_log_status("ACTIVE")
        .build();
    let fields = AwsProvider::extract_ec2_flow_log_attributes(&fl);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("fl-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.flow_log_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "fl-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.traffic_type(),
        Some(&Value::Concrete(ConcreteValue::String(
            "ALL".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.log_destination_type(),
        Some(&Value::Concrete(ConcreteValue::String(
            "s3".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.log_destination(),
        Some(&Value::Concrete(ConcreteValue::String(
            "arn:aws:s3:::my-bucket".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.max_aggregation_interval(),
        Some(&Value::Concrete(ConcreteValue::Int(600)))
    );
}

#[test]
fn test_extract_ec2_flow_log_attributes_minimal() {
    let fl = carina_aws_types::sdk::ec2::types::FlowLog::builder().build();
    let fields = AwsProvider::extract_ec2_flow_log_attributes(&fl);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

#[test]
fn test_extract_ec2_flow_log_attributes_cloudwatch() {
    let fl = carina_aws_types::sdk::ec2::types::FlowLog::builder()
        .flow_log_id("fl-87654321")
        .resource_id("subnet-12345678")
        .traffic_type(carina_aws_types::sdk::ec2::types::TrafficType::Accept)
        .log_destination_type(carina_aws_types::sdk::ec2::types::LogDestinationType::CloudWatchLogs)
        .log_group_name("/aws/vpc/flow-logs")
        .deliver_logs_permission_arn("arn:aws:iam::123456789012:role/flow-log-role")
        .flow_log_status("ACTIVE")
        .build();
    let fields = AwsProvider::extract_ec2_flow_log_attributes(&fl);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("fl-87654321".to_string()));
    carina_core::assert_differ_eq!(
        fields.log_group_name(),
        Some(&Value::Concrete(ConcreteValue::String(
            "/aws/vpc/flow-logs".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.deliver_logs_permission_arn(),
        Some(&Value::Concrete(ConcreteValue::String(
            "arn:aws:iam::123456789012:role/flow-log-role"
                .to_string()
                .into()
        )))
    );
}

// --- extract_ec2_vpn_gateway_attributes tests ---

#[test]
fn test_extract_ec2_vpn_gateway_attributes() {
    let vgw = carina_aws_types::sdk::ec2::types::VpnGateway::builder()
        .vpn_gateway_id("vgw-12345678")
        .r#type(carina_aws_types::sdk::ec2::types::GatewayType::Ipsec1)
        .amazon_side_asn(64512)
        .build();
    let fields = AwsProvider::extract_ec2_vpn_gateway_attributes(&vgw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("vgw-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.vpn_gateway_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vgw-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.r#type(),
        Some(&Value::Concrete(ConcreteValue::String(
            "ipsec.1".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.amazon_side_asn(),
        Some(&Value::Concrete(ConcreteValue::Int(64512)))
    );
}

#[test]
fn test_extract_ec2_vpn_gateway_attributes_minimal() {
    let vgw = carina_aws_types::sdk::ec2::types::VpnGateway::builder().build();
    let fields = AwsProvider::extract_ec2_vpn_gateway_attributes(&vgw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
    assert!(fields.applied_identifier().is_none());
}

// --- extract_iam_role_attributes tests ---

#[test]
fn test_extract_iam_role_attributes() {
    let role = carina_aws_types::sdk::iam::types::Role::builder()
        .role_name("test-role")
        .role_id("AROAEXAMPLE12345")
        .arn("arn:aws:iam::123456789012:role/test-role")
        .path("/")
        .assume_role_policy_document(
            "%7B%22Version%22%3A%222012-10-17%22%2C%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22Service%22%3A%22ec2.amazonaws.com%22%7D%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%5D%7D",
        )
        .description("Test role")
        .max_session_duration(7200)
        .create_date(carina_aws_types::sdk::iam::primitives::DateTime::from_secs(0))
        .build()
        .expect("failed to build Role");
    let fields = AwsProvider::extract_iam_role_attributes(&role);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("test-role".to_string()));
    carina_core::assert_differ_eq!(
        fields.role_name(),
        Some(&Value::Concrete(ConcreteValue::String(
            "test-role".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.role_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "AROAEXAMPLE12345".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.arn(),
        Some(&Value::Concrete(ConcreteValue::String(
            "arn:aws:iam::123456789012:role/test-role"
                .to_string()
                .into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.path(),
        Some(&Value::Concrete(ConcreteValue::String(
            "/".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.description(),
        Some(&Value::Concrete(ConcreteValue::String(
            "Test role".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.max_session_duration(),
        Some(&Value::Concrete(ConcreteValue::Int(7200)))
    );
    // The generated extractor preserves the SDK string. The managed read
    // URL-decodes and parses it before constructing IamRoleReadModel.
    let policy_doc = fields
        .assume_role_policy_document()
        .expect("assume_role_policy_document should be present");
    carina_core::assert_differ_eq!(
        policy_doc,
        &Value::Concrete(ConcreteValue::String(
            "%7B%22Version%22%3A%222012-10-17%22%2C%22Statement%22%3A%5B%7B%22Effect%22%3A%22Allow%22%2C%22Principal%22%3A%7B%22Service%22%3A%22ec2.amazonaws.com%22%7D%2C%22Action%22%3A%22sts%3AAssumeRole%22%7D%5D%7D"
                .to_string()
                .into()
        ))
    );
}

#[test]
fn test_extract_iam_role_attributes_minimal() {
    let role = carina_aws_types::sdk::iam::types::Role::builder()
        .role_name("minimal-role")
        .role_id("AROAMINIMAL")
        .arn("arn:aws:iam::123456789012:role/minimal-role")
        .path("/")
        .create_date(carina_aws_types::sdk::iam::primitives::DateTime::from_secs(
            0,
        ))
        .build()
        .expect("failed to build Role");
    let fields = AwsProvider::extract_iam_role_attributes(&role);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("minimal-role".to_string()));
    carina_core::assert_differ_eq!(fields.description(), None);
    carina_core::assert_differ_eq!(fields.max_session_duration(), None);
}

// --- extract_ec2_transit_gateway_attributes tests ---

#[test]
fn test_extract_ec2_transit_gateway_attributes() {
    let options = carina_aws_types::sdk::ec2::types::TransitGatewayOptions::builder()
        .amazon_side_asn(64512)
        .auto_accept_shared_attachments(
            carina_aws_types::sdk::ec2::types::AutoAcceptSharedAttachmentsValue::Enable,
        )
        .default_route_table_association(
            carina_aws_types::sdk::ec2::types::DefaultRouteTableAssociationValue::Enable,
        )
        .default_route_table_propagation(
            carina_aws_types::sdk::ec2::types::DefaultRouteTablePropagationValue::Enable,
        )
        .dns_support(carina_aws_types::sdk::ec2::types::DnsSupportValue::Enable)
        .vpn_ecmp_support(carina_aws_types::sdk::ec2::types::VpnEcmpSupportValue::Enable)
        .build();
    let tgw = carina_aws_types::sdk::ec2::types::TransitGateway::builder()
        .transit_gateway_id("tgw-12345678")
        .description("Test TGW")
        .options(options)
        .build();
    let fields = AwsProvider::extract_ec2_transit_gateway_attributes(&tgw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("tgw-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.transit_gateway_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "tgw-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.description(),
        Some(&Value::Concrete(ConcreteValue::String(
            "Test TGW".to_string().into()
        )))
    );
    let Some(Value::Concrete(ConcreteValue::Map(options))) = fields.options() else {
        panic!("expected nested options map");
    };
    carina_core::assert_differ_eq!(
        options.get("amazon_side_asn"),
        Some(&Value::Concrete(ConcreteValue::Int(64512)))
    );
    carina_core::assert_differ_eq!(
        options.get("auto_accept_shared_attachments"),
        Some(&Value::Concrete(ConcreteValue::String(
            "enable".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        options.get("dns_support"),
        Some(&Value::Concrete(ConcreteValue::String(
            "enable".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        options.get("vpn_ecmp_support"),
        Some(&Value::Concrete(ConcreteValue::String(
            "enable".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_transit_gateway_attributes_minimal() {
    let tgw = carina_aws_types::sdk::ec2::types::TransitGateway::builder().build();
    let fields = AwsProvider::extract_ec2_transit_gateway_attributes(&tgw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

// --- extract_ec2_transit_gateway_attachment_attributes tests ---

#[test]
fn test_extract_ec2_transit_gateway_attachment_attributes() {
    let att = carina_aws_types::sdk::ec2::types::TransitGatewayVpcAttachment::builder()
        .transit_gateway_attachment_id("tgw-attach-12345678")
        .transit_gateway_id("tgw-12345678")
        .vpc_id("vpc-12345678")
        .subnet_ids("subnet-12345678")
        .subnet_ids("subnet-87654321")
        .build();
    let fields = AwsProvider::extract_ec2_transit_gateway_attachment_attributes(&att);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("tgw-attach-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.transit_gateway_attachment_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "tgw-attach-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.transit_gateway_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "tgw-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.subnet_ids(),
        Some(&Value::Concrete(ConcreteValue::List(vec![
            Value::Concrete(ConcreteValue::String("subnet-12345678".to_string().into())),
            Value::Concrete(ConcreteValue::String("subnet-87654321".to_string().into())),
        ])))
    );
}

#[test]
fn test_extract_ec2_transit_gateway_attachment_attributes_minimal() {
    let att = carina_aws_types::sdk::ec2::types::TransitGatewayVpcAttachment::builder().build();
    let fields = AwsProvider::extract_ec2_transit_gateway_attachment_attributes(&att);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

// --- extract_ec2_vpc_peering_connection_attributes tests ---

#[test]
fn test_extract_ec2_vpc_peering_connection_attributes() {
    let requester = carina_aws_types::sdk::ec2::types::VpcPeeringConnectionVpcInfo::builder()
        .vpc_id("vpc-11111111")
        .build();
    let accepter = carina_aws_types::sdk::ec2::types::VpcPeeringConnectionVpcInfo::builder()
        .vpc_id("vpc-22222222")
        .owner_id("123456789012")
        .region("ap-northeast-1")
        .build();
    let pcx = carina_aws_types::sdk::ec2::types::VpcPeeringConnection::builder()
        .vpc_peering_connection_id("pcx-12345678")
        .requester_vpc_info(requester)
        .accepter_vpc_info(accepter)
        .build();
    let fields = AwsProvider::extract_ec2_vpc_peering_connection_attributes(&pcx);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("pcx-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.vpc_peering_connection_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "pcx-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-11111111".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.peer_vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-22222222".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.peer_owner_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "123456789012".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_vpc_peering_connection_attributes_minimal() {
    let pcx = carina_aws_types::sdk::ec2::types::VpcPeeringConnection::builder().build();
    let fields = AwsProvider::extract_ec2_vpc_peering_connection_attributes(&pcx);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

// --- extract_ec2_egress_only_internet_gateway_attributes tests ---

#[test]
fn test_extract_ec2_egress_only_internet_gateway_attributes() {
    let attachment = carina_aws_types::sdk::ec2::types::InternetGatewayAttachment::builder()
        .vpc_id("vpc-12345678")
        .state(carina_aws_types::sdk::ec2::types::AttachmentStatus::from(
            "attached",
        ))
        .build();
    let eigw = carina_aws_types::sdk::ec2::types::EgressOnlyInternetGateway::builder()
        .egress_only_internet_gateway_id("eigw-12345678")
        .attachments(attachment)
        .build();
    let fields = AwsProvider::extract_ec2_egress_only_internet_gateway_attributes(&eigw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("eigw-12345678".to_string()));
    carina_core::assert_differ_eq!(
        fields.egress_only_internet_gateway_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "eigw-12345678".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.vpc_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "vpc-12345678".to_string().into()
        )))
    );
}

#[test]
fn test_extract_ec2_egress_only_internet_gateway_attributes_minimal() {
    let eigw = carina_aws_types::sdk::ec2::types::EgressOnlyInternetGateway::builder().build();
    let fields = AwsProvider::extract_ec2_egress_only_internet_gateway_attributes(&eigw);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
}

// --- extract_organizations_organization_attributes tests ---

#[test]
fn test_extract_organizations_organization_attributes() {
    let org = carina_aws_types::sdk::organizations::types::Organization::builder()
        .id("o-abc123")
        .arn("arn:aws:organizations::123456789012:organization/o-abc123")
        .feature_set(carina_aws_types::sdk::organizations::types::OrganizationFeatureSet::All)
        .master_account_id("123456789012")
        .master_account_arn("arn:aws:organizations::123456789012:account/o-abc123/123456789012")
        .master_account_email("admin@example.com")
        .build();
    let fields = AwsProvider::extract_organizations_organization_attributes(&org);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("o-abc123".to_string()));
    carina_core::assert_differ_eq!(
        fields.id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "o-abc123".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.arn(),
        Some(&Value::Concrete(ConcreteValue::String(
            "arn:aws:organizations::123456789012:organization/o-abc123"
                .to_string()
                .into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.feature_set(),
        Some(&Value::Concrete(ConcreteValue::String(
            "ALL".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.master_account_id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "123456789012".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.master_account_arn(),
        Some(&Value::Concrete(ConcreteValue::String(
            "arn:aws:organizations::123456789012:account/o-abc123/123456789012"
                .to_string()
                .into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.master_account_email(),
        Some(&Value::Concrete(ConcreteValue::String(
            "admin@example.com".to_string().into()
        )))
    );
}

#[test]
fn test_extract_organizations_organization_attributes_consolidated_billing() {
    let org = carina_aws_types::sdk::organizations::types::Organization::builder()
        .id("o-xyz789")
        .feature_set(carina_aws_types::sdk::organizations::types::OrganizationFeatureSet::ConsolidatedBilling)
        .build();
    let fields = AwsProvider::extract_organizations_organization_attributes(&org);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("o-xyz789".to_string()));
    carina_core::assert_differ_eq!(
        fields.feature_set(),
        Some(&Value::Concrete(ConcreteValue::String(
            "CONSOLIDATED_BILLING".to_string().into()
        )))
    );
}

#[test]
fn test_extract_organizations_organization_attributes_minimal() {
    let org = carina_aws_types::sdk::organizations::types::Organization::builder().build();
    let fields = AwsProvider::extract_organizations_organization_attributes(&org);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
    assert!(fields.applied_identifier().is_none());
}

#[test]
fn test_organizations_organization_schema_feature_set_enum() {
    let config =
        crate::schemas::generated::organizations::organization::organizations_organization_config();
    let feature_set = config
        .schema
        .attributes()
        .get("feature_set")
        .expect("feature_set attribute not found");
    if let carina_core::schema::Shape::Enum {
        values: Some(values),
        ..
    } = config.schema.shape_of(feature_set.attr_type())
    {
        assert!(values.contains(&"ALL".to_string()));
        assert!(values.contains(&"CONSOLIDATED_BILLING".to_string()));
        assert_eq!(values.len(), 2);
    } else {
        panic!("feature_set should be enum");
    }
}

// --- extract_organizations_account_attributes tests ---

#[test]
fn test_extract_organizations_account_attributes() {
    let account = carina_aws_types::sdk::organizations::types::Account::builder()
        .id("123456789012")
        .arn("arn:aws:organizations::111111111111:account/o-abc123/123456789012")
        .name("production")
        .email("prod@example.com")
        .status(carina_aws_types::sdk::organizations::types::AccountStatus::Active)
        .joined_method(carina_aws_types::sdk::organizations::types::AccountJoinedMethod::Created)
        .joined_timestamp(
            carina_aws_types::sdk::organizations::primitives::DateTime::from_secs(1700000000),
        )
        .build();
    let fields = AwsProvider::extract_organizations_account_attributes(&account);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("123456789012".to_string()));
    carina_core::assert_differ_eq!(
        fields.id(),
        Some(&Value::Concrete(ConcreteValue::String(
            "123456789012".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.arn(),
        Some(&Value::Concrete(ConcreteValue::String(
            "arn:aws:organizations::111111111111:account/o-abc123/123456789012"
                .to_string()
                .into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.name(),
        Some(&Value::Concrete(ConcreteValue::String(
            "production".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.email(),
        Some(&Value::Concrete(ConcreteValue::String(
            "prod@example.com".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.status(),
        Some(&Value::Concrete(ConcreteValue::String(
            "ACTIVE".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.joined_method(),
        Some(&Value::Concrete(ConcreteValue::String(
            "CREATED".to_string().into()
        )))
    );
    assert_eq!(
        account.joined_timestamp().expect("joined timestamp").secs(),
        1_700_000_000
    );
}

#[test]
fn test_extract_organizations_account_attributes_minimal() {
    let account = carina_aws_types::sdk::organizations::types::Account::builder().build();
    let fields = AwsProvider::extract_organizations_account_attributes(&account);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, None);
    assert!(fields.applied_identifier().is_none());
}

#[test]
fn test_extract_organizations_account_attributes_suspended() {
    let account = carina_aws_types::sdk::organizations::types::Account::builder()
        .id("999999999999")
        .status(carina_aws_types::sdk::organizations::types::AccountStatus::Suspended)
        .joined_method(carina_aws_types::sdk::organizations::types::AccountJoinedMethod::Invited)
        .build();
    let fields = AwsProvider::extract_organizations_account_attributes(&account);
    let identifier = fields.applied_identifier().clone();
    assert_eq!(identifier, Some("999999999999".to_string()));
    carina_core::assert_differ_eq!(
        fields.status(),
        Some(&Value::Concrete(ConcreteValue::String(
            "SUSPENDED".to_string().into()
        )))
    );
    carina_core::assert_differ_eq!(
        fields.joined_method(),
        Some(&Value::Concrete(ConcreteValue::String(
            "INVITED".to_string().into()
        )))
    );
}

#[test]
fn test_organizations_account_schema_attributes() {
    let config = crate::schemas::generated::organizations::account::organizations_account_config();
    let schema = &config.schema;
    // Verify key attributes exist
    assert!(schema.attributes().contains_key("account_name"));
    assert!(schema.attributes().contains_key("email"));
    assert!(schema.attributes().contains_key("id"));
    assert!(schema.attributes().contains_key("arn"));
    assert!(schema.attributes().contains_key("status"));
    // `account_name` is the canonical schema key; the duplicate Smithy `name`
    // member cannot be independently round-tripped.
    assert!(!schema.attributes().contains_key("name"));
    assert!(schema.attributes().contains_key("tags"));
    // Verify has_tags
    assert!(config.has_tags);
}

// --- ip_protocol enum canonical values and aliases ---

#[test]
fn test_security_group_egress_schema_keeps_all_as_alias_only() {
    let config =
        crate::schemas::generated::ec2::security_group_egress::ec2_security_group_egress_config();
    let ip_protocol = config
        .schema
        .attributes()
        .get("ip_protocol")
        .expect("ip_protocol attribute not found");
    if let carina_core::schema::Shape::Enum {
        values: Some(values),
        dsl_aliases,
        ..
    } = config.schema.shape_of(ip_protocol.attr_type())
    {
        assert!(
            values.contains(&"-1".to_string()) && !values.contains(&"all".to_string()),
            "enum values must include '-1' and exclude alias 'all': {:?}",
            values
        );
        assert!(
            dsl_aliases
                .iter()
                .any(|(api, dsl)| api == "-1" && dsl == "all"),
            "enum dsl_aliases must retain all -> -1: {dsl_aliases:?}"
        );
    } else {
        panic!("ip_protocol should be enum");
    }
}

#[test]
fn test_security_group_ingress_schema_keeps_all_as_alias_only() {
    let config =
        crate::schemas::generated::ec2::security_group_ingress::ec2_security_group_ingress_config();
    let ip_protocol = config
        .schema
        .attributes()
        .get("ip_protocol")
        .expect("ip_protocol attribute not found");
    if let carina_core::schema::Shape::Enum {
        values: Some(values),
        dsl_aliases,
        ..
    } = config.schema.shape_of(ip_protocol.attr_type())
    {
        assert!(
            values.contains(&"-1".to_string()) && !values.contains(&"all".to_string()),
            "enum values must include '-1' and exclude alias 'all': {:?}",
            values
        );
        assert!(
            dsl_aliases
                .iter()
                .any(|(api, dsl)| api == "-1" && dsl == "all"),
            "enum dsl_aliases must retain all -> -1: {dsl_aliases:?}"
        );
    } else {
        panic!("ip_protocol should be enum");
    }
}

// --- Issue #247: D7 snake_case enum DSL spelling ---

/// Per naming-conventions design D7, every enum emitted by codegen must carry
/// a `dsl_aliases` entry that maps each canonical AWS value to its snake_case
/// DSL alias. The host resolves either authored spelling before the provider
/// boundary.
#[test]
fn test_organization_feature_set_host_canonicalizes_snake_case_alias() {
    use carina_core::resource::{ConcreteValue, Resource, Value};

    let registry = crate::schemas::schema_registry();

    for (authored, api) in [
        ("all", "ALL"),
        ("consolidated_billing", "CONSOLIDATED_BILLING"),
    ] {
        let mut resource: Resource =
            Resource::with_provider("aws", "organizations.Organization", authored, None);
        resource.set_attr(
            "feature_set",
            Value::Concrete(ConcreteValue::enum_identifier(authored)),
        );
        let mut resources = vec![resource];
        carina_core::value::canonicalize_resources_with_schemas(&mut resources, &registry)
            .unwrap_or_else(|error| panic!("{authored} should canonicalize: {error}"));
        assert!(matches!(
            resources[0].get_attr("feature_set"),
            Some(Value::Concrete(ConcreteValue::CanonicalEnum(value)))
                if value.api_value() == api
        ));
    }

    let mut invalid: Resource =
        Resource::with_provider("aws", "organizations.Organization", "invalid", None);
    invalid.set_attr(
        "feature_set",
        Value::Concrete(ConcreteValue::enum_identifier("not_a_value")),
    );
    assert!(
        carina_core::value::canonicalize_resources_with_schemas(&mut [invalid], &registry).is_err(),
        "unknown values must still be rejected by the host"
    );
}

/// Sibling check for a PascalCase StringEnum: route53.RecordSet's `Type`
/// should retain lowercase DSL aliases for the SHOUTY AWS API spellings.
#[test]
fn test_route53_record_type_host_canonicalizes_snake_case_alias() {
    use carina_core::resource::{ConcreteValue, Resource, Value};

    let registry = crate::schemas::schema_registry();

    for (authored, api) in [
        ("a", "A"),
        ("cname", "CNAME"),
        ("Type.cname", "CNAME"),
        ("aws.route53.RecordSet.Type.cname", "CNAME"),
    ] {
        let mut resource: Resource =
            Resource::with_provider("aws", "route53.RecordSet", authored, None);
        resource.set_attr(
            "type",
            Value::Concrete(ConcreteValue::enum_identifier(authored)),
        );
        let mut resources = vec![resource];
        carina_core::value::canonicalize_resources_with_schemas(&mut resources, &registry)
            .unwrap_or_else(|error| panic!("{authored} should canonicalize: {error}"));
        assert!(matches!(
            resources[0].get_attr("type"),
            Some(Value::Concrete(ConcreteValue::CanonicalEnum(value)))
                if value.api_value() == api
        ));
    }
}
