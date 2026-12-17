//! Exercise the AWS component's desired normalization through the real host.
//!
//! Build locally with `CARGO_PROFILE_DEV_DEBUG=0 cargo build -p carina-provider-aws
//! --target wasm32-wasip2`; large DWARF sections can exceed the host's module-size
//! limit. CI selects its release component through `CARINA_AWS_WASM`.
#![cfg(not(target_arch = "wasm32"))]

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use carina_core::parser::{
    ConfigurationAttributes, ExpandedInferredFile, PreReadProviderSecrets, ProviderConfig,
    ProviderConfigValue, ProviderContext,
};
use carina_core::paths::ResolvedPath;
use carina_core::provider::{
    HostError as ProviderError, ProviderBoundary, ProviderFactory as _, ProviderNormalizer as _,
    ProviderPlan,
};
use carina_core::resource::{ConcreteValue, DeferredValue, ProviderResource, Resource, Value};
use carina_plugin_host::{WasmLoadNoticeSink, WasmProviderFactory};
use carina_provider_resolver::{
    LockFile, ProviderLoadIdentity, VerifiedEgressDeclaration, VerifiedLoad,
};
use indexmap::IndexMap;

fn string(value: &str) -> Value {
    Value::Concrete(ConcreteValue::String(value.into()))
}

fn secret(value: Value) -> Value {
    Value::Deferred(DeferredValue::Secret(
        carina_core::resource::SecretPayload::from_observation(value),
    ))
}

fn reference(attribute: &str) -> Value {
    Value::resource_ref("peer", attribute, vec![]).resolve_root_for_test()
}

fn map(fields: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Concrete(ConcreteValue::Map(
        fields
            .into_iter()
            .map(|(name, value)| (name.into(), value))
            .collect(),
    ))
}

fn test_egress(
    load: &VerifiedLoad,
    directory: &std::path::Path,
) -> carina_provider_resolver::LockedEgress {
    let declaration = VerifiedEgressDeclaration::read(load).expect("guest egress declaration");
    let canonical_source = declaration.source().to_string();
    let source = canonical_source
        .strip_prefix("file://")
        .map(|path| format!("file://{}", directory.join(path).display()))
        .unwrap_or(canonical_source);
    let hosts = declaration
        .patterns()
        .iter()
        .map(|pattern| format!("    {:?},", pattern.to_string()))
        .collect::<Vec<_>>()
        .join("\n");
    let lock = format!(
        "version = 6\n\n[[provider]]\nname = \"aws\"\nsource = {source:?}\nmode = \"file\"\nsha256 = {:?}\n\n[provider.egress]\nconsent = \"explicit\"\nhosts = [\n{hosts}\n]\n",
        declaration.sha256().as_str(),
    );
    std::fs::write(directory.join("carina-providers.lock"), lock).expect("write test consent");
    let project_dir = ResolvedPath::new(directory).expect("resolve test directory");
    let lock = LockFile::load(&project_dir)
        .expect("read test consent")
        .expect("test consent file");
    lock.locked_egress(&declaration, &project_dir)
        .expect("test consent matches guest")
}

async fn guest_factory() -> (WasmProviderFactory, tempfile::TempDir) {
    let path = std::env::var_os("CARINA_AWS_WASM")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../target/wasm32-wasip2/debug/carina-provider-aws.wasm")
        });
    let bytes = std::fs::read(&path).unwrap_or_else(|error| {
        panic!("read AWS guest {}: {error}; build with CARGO_PROFILE_DEV_DEBUG=0 cargo build -p carina-provider-aws --target wasm32-wasip2", path.display())
    });
    let cache = tempfile::tempdir().expect("component cache directory");
    let load = VerifiedLoad::for_test(bytes, ProviderLoadIdentity::for_test("aws"));
    let egress = test_egress(&load, cache.path());
    // The runtime normalizer requires consent; all credentials are synthetic.
    let factory = WasmProviderFactory::from_bytes_with_cache_dir_and_egress(
        load,
        cache.path(),
        Some(&egress),
        &mut WasmLoadNoticeSink::new(|notice| eprintln!("{notice}")),
    )
    .await
    .expect("load the built AWS component");
    (factory, cache)
}

async fn guest_normalizer() -> (
    carina_core::provider::ConfiguredNormalizer,
    tempfile::TempDir,
) {
    let (factory, cache) = guest_factory().await;
    let context = ProviderContext::new(carina_core::EnvironmentSnapshot::empty())
        .with_config_schema("aws", factory.schema_witness().config().clone())
        .with_credential_defaults("aws", factory.credential_defaults())
        .expect("guest credential defaults match its schema");
    let preread = PreReadProviderSecrets::new(
        [
            ("access_key_id", "AWS_ACCESS_KEY_ID", "test-access-key"),
            (
                "secret_access_key",
                "AWS_SECRET_ACCESS_KEY",
                "test-secret-key",
            ),
        ]
        .map(|(attribute, variable, value)| {
            (
                (
                    carina_core::provider::ProviderInstanceKey::new("aws", None),
                    attribute.into(),
                ),
                carina_core::resource::SecretPayload::from_provider_env(
                    variable.into(),
                    value.into(),
                ),
            )
        }),
    );
    let mut parsed = ExpandedInferredFile::default();
    parsed.providers = vec![ProviderConfig {
        name: "aws".into(),
        attributes: ConfigurationAttributes::from(IndexMap::from([(
            "region",
            ProviderConfigValue::public(
                carina_core::resource::PublicValue::admit(string("us-east-1"))
                    .expect("public fixture value"),
            ),
        )])),
        default_tags: ConfigurationAttributes::new(),
        source: None,
        version: None,
        revision: None,
        unresolved_attributes: ConfigurationAttributes::new(),
        binding: None,
    }];
    let configs = carina_core::validation::deferred_types::with_session_for_test_async(
        &context,
        async |type_checks| {
            carina_core::parser::resolve_provider_attributes_with_remote(
                &parsed,
                &BTreeMap::new(),
                type_checks,
                &preread,
            )
            .expect("resolve local provider configuration")
        },
    )
    .await;
    let resolved_config = configs.iter().next().expect("local provider configuration");
    let construction = carina_core::validation::admission::configuration::provider::construction(
        &factory,
        resolved_config,
        &ProviderPlan::state_only(),
    )
    .expect("prepare provider configuration");
    let normalizer = ProviderBoundary::initialize_normalizer(&construction)
        .await
        .expect("initialize the real AWS guest normalizer without AWS calls");
    (normalizer, cache)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the built wasm32-wasip2 AWS guest; run explicitly after cargo build"]
async fn wasm_guest_enforces_ec2_rules_and_preserves_deferred_leaves() {
    let (normalizer, _cache) = guest_normalizer().await;
    let mut invalid: Vec<ProviderResource> = vec![
        Resource::with_provider("aws", "ec2.FlowLog", "transit-interval", None)
            .with_attribute("resource_type", string("TransitGateway"))
            .with_attribute(
                "max_aggregation_interval",
                Value::Concrete(ConcreteValue::Int(600)),
            )
            .with_attribute("log_destination_type", string("s3"))
            .into(),
    ];
    let error = normalizer
        .normalize_desired(&mut invalid)
        .await
        .expect_err("transit gateway intervals must be checked by the guest");
    assert!(
        error.to_string().contains("max_aggregation_interval"),
        "{error}"
    );
    let mut invalid: Vec<ProviderResource> = vec![
        Resource::with_provider("aws", "ec2.Subnet", "ipv6-hostname", None)
            .with_attribute("ipv6_native", Value::Concrete(ConcreteValue::Bool(true)))
            .with_attribute(
                "private_dns_name_options_on_launch",
                map([("hostname_type", string("ip-name"))]),
            )
            .into(),
    ];
    let error = normalizer
        .normalize_desired(&mut invalid)
        .await
        .expect_err("IPv6-only hostnames must be checked by the guest");
    assert!(error.to_string().contains("hostname_type"), "{error}");
    let mut invalid: Vec<ProviderResource> = vec![
        Resource::with_provider("aws", "ec2.Vpc", "host-tenancy", None)
            .with_attribute("instance_tenancy", string("host"))
            .into(),
    ];
    let error = normalizer
        .normalize_desired(&mut invalid)
        .await
        .expect_err("request-only tenancy restrictions must be checked by the guest");
    assert!(error.to_string().contains("instance_tenancy"), "{error}");

    let interval = secret(Value::Concrete(ConcreteValue::Int(600)));
    let traffic = reference("traffic_type");
    let mut resources: Vec<ProviderResource> = vec![
        Resource::with_provider("aws", "ec2.FlowLog", "unknown", None)
            .with_attribute("resource_type", string("TransitGateway"))
            .with_attribute("log_destination_type", string("s3"))
            .with_attribute("max_aggregation_interval", interval.clone())
            .with_attribute("traffic_type", traffic.clone())
            .into(),
        Resource::with_provider("awscc", "ec2.Vpc", "other-provider", None)
            .with_attribute("instance_tenancy", string("host"))
            .into(),
    ];
    normalizer
        .normalize_desired(&mut resources)
        .await
        .expect("deferred values and the other provider must pass unchanged");
    carina_core::assert_differ_eq!(
        resources[0].get_attr("max_aggregation_interval"),
        Some(&interval)
    );
    carina_core::assert_differ_eq!(resources[0].get_attr("traffic_type"), Some(&traffic));
    carina_core::assert_differ_eq!(
        resources[1].get_attr("instance_tenancy"),
        Some(&string("host"))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the built wasm32-wasip2 AWS guest; run explicitly after cargo build"]
async fn wasm_guest_normalizes_mixed_leaves_restores_deferred_values_and_maps_errors() {
    let (normalizer, _cache) = guest_normalizer().await;

    let private_san = secret(string("PRIVATE.EXAMPLE.COM."));
    let san_ref = reference("domain_name");
    let certificate = Resource::with_provider("aws", "acm.Certificate", "mixed-sans", None)
        .with_attribute("domain_name", string("Example.COM."))
        .with_attribute(
            "subject_alternative_names",
            Value::Concrete(ConcreteValue::List(vec![
                string("EXAMPLE.COM."),
                private_san.clone(),
                string("WWW.EXAMPLE.COM.."),
                san_ref.clone(),
                string("API.EXAMPLE.COM."),
            ])),
        );
    let zone_ref = reference("hosted_zone_id");
    let health = secret(Value::Concrete(ConcreteValue::Bool(false)));
    let record = Resource::with_provider("aws", "route53.RecordSet", "mixed-alias", None)
        .with_attribute("name", string("www.example.com."))
        .with_attribute(
            "alias_target",
            map([
                ("dns_name", string("lb.example.com.")),
                ("hosted_zone_id", zone_ref.clone()),
                ("evaluate_target_health", health.clone()),
            ]),
        );
    let mut resources: Vec<ProviderResource> = vec![certificate.into(), record.into()];
    normalizer
        .normalize_desired(&mut resources)
        .await
        .expect("normalize through host projection, guest view and host restoration");

    carina_core::assert_differ_eq!(
        resources[0].get_attr("subject_alternative_names"),
        Some(&Value::Concrete(ConcreteValue::List(vec![
            private_san,
            string("www.example.com"),
            san_ref,
            string("api.example.com"),
        ])))
    );
    carina_core::assert_differ_eq!(
        resources[1].get_attr("name"),
        Some(&string("www.example.com"))
    );
    carina_core::assert_differ_eq!(
        resources[1].get_attr("alias_target"),
        Some(&map([
            ("dns_name", string("lb.example.com")),
            ("hosted_zone_id", zone_ref),
            ("evaluate_target_health", health),
        ]))
    );

    let mut invalid: Vec<ProviderResource> =
        vec![Resource::with_provider("aws", "ec2.NatGateway", "missing-subnet", None).into()];
    let original = invalid[0].attributes.clone();
    let error = normalizer
        .normalize_desired(&mut invalid)
        .await
        .expect_err("guest validation error must cross the protocol boundary");
    assert!(
        matches!(&error, ProviderError::InvalidInput(_)),
        "{error:?}"
    );
    let wire_error = error.to_wire();
    assert_eq!(
        wire_error
            .resource_id
            .as_ref()
            .expect("error resource")
            .identity,
        "missing-subnet"
    );
    assert!(
        wire_error.message.contains("subnet_id is required"),
        "{wire_error:?}"
    );
    carina_core::assert_differ_eq!(invalid[0].attributes, original);

    let normalized = resources
        .iter()
        .map(|resource| resource.attributes.clone())
        .collect::<Vec<_>>();
    normalizer
        .normalize_desired(&mut resources)
        .await
        .expect("a guest input error must not poison subsequent normalization");
    carina_core::assert_differ_eq!(
        resources
            .iter()
            .map(|resource| resource.attributes.clone())
            .collect::<Vec<_>>(),
        normalized
    );
}

/// Identity constraints survive transport and semantic validation crosses the
/// WIT boundary into the real guest's SDK cache. Loading admits every schema,
/// including the Smithy-constrained built-in Email list element.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires the built wasm32-wasip2 AWS guest; CI runs all ignored guest tests"]
async fn wasm_guest_dispatches_identity_layers_and_semantic_validation() {
    use carina_core::parser::{
        CustomTypeValidationTarget, IdentifiedCustomTypeDeclaration, validate_custom_type_value,
    };
    use carina_core::provider::ProviderFactory;
    use carina_core::schema::RawShape;
    let (factory, _cache) = guest_factory().await;
    let schemas = factory.schemas();
    let factories: Vec<Box<dyn ProviderFactory>> = vec![Box::new(factory)];
    let loaded = carina_core::provider::loaded_provider_snapshot_from_factories(
        Arc::new(factories),
        carina_core::schema::SchemaRegistry::new(),
        carina_core::EnvironmentSnapshot::empty(),
    );
    let check = |resource: &str, attribute: &str, value: &str| {
        let schema = schemas
            .iter()
            .find(|s| s.parts().resource_type == resource)
            .unwrap();
        let ty = schema.parts().attributes[attribute].attr_type();
        let RawShape::String { identity_layer, .. } = ty.raw_shape() else {
            panic!("String")
        };
        assert!(
            identity_layer.pattern.is_some() && identity_layer.validate.is_none(),
            "portable identity metadata survives; executable callbacks stay in the guest"
        );
        let declaration = IdentifiedCustomTypeDeclaration::new(ty).unwrap();
        let value = string(value);
        let known = value
            .knowledge(&carina_core::resource::knowledge::KnowledgeContext::validation())
            .unwrap()
            .into_classification()
            .into_known()
            .unwrap();
        validate_custom_type_value(
            loaded.provider_context().custom_type_resolver(),
            CustomTypeValidationTarget::Declaration {
                owner: "aws",
                declaration,
            },
            &known,
        )
        .map_err(Box::new)
    };
    for (resource, attribute, bad, good) in [
        ("s3.Bucket", "hosted_zone_id", "/hostedzone/Z0", "Z012345"),
        ("ec2.Subnet", "vpc_id", "vpc-ABCDEF12", "vpc-abcdef12"),
        (
            "iam.Role",
            "arn",
            "arn:aws:iam::123:role/a",
            "arn:aws:iam::123456789012:role/a",
        ),
    ] {
        let error = check(resource, attribute, bad).unwrap_err();
        if resource == "iam.Role" {
            assert!(
                matches!(
                    *error,
                    carina_core::parser::CustomTypeValidationError::ProviderRejected { .. }
                ),
                "{error}"
            );
        }
        check(resource, attribute, good).unwrap();
    }
    assert!(
        check(
            "s3.Bucket",
            "hosted_zone_id",
            &format!("Z{}", "A".repeat(39))
        )
        .is_err()
    );
}
