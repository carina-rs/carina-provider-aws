//! Round-trip regressions against scripted AWS protocol responses.
//! No real AWS account is contacted.

#![cfg(not(target_arch = "wasm32"))]

#[path = "support/comparison.rs"]
mod comparison;

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::str;
use std::sync::{Arc, Mutex};

use carina_core::differ::{Diff, Orphans, PlanPriorStates, create_plan};
use carina_core::effect::Effect;
use carina_core::provider::{
    AppliedIdentifier, CreateRequest, HostCreateFailure as CreateFailure, NestedWriteOnlyRecord,
    NoopNormalizer, PersistedAttributes, Provider, ProviderNormalizer, RawSavedAttrs, ReadRequest,
    UpdateRequest,
};
use carina_core::replacement::{create_permit_for_test, update_permit_for_test};
use carina_core::resource::{
    ConcreteValue, Current, ResolvedResource, Resource, SnapshotState, State, StateValueLeaf,
    Value, into_plan_input_current_map,
};
use carina_core::schema::{SchemaKind, SchemaRegistry};
use carina_provider_aws::{AwsNormalizer, AwsProvider, BoundedSdkConfig, test_existing_state};
use indexmap::IndexMap;
use winterbaume_core::{
    MockAws, MockRequest, MockResponse, MockService, StatefulService, default_account_id,
    rest_json_error,
};
use winterbaume_s3::views::BucketStateView;
use winterbaume_s3::{S3Service, S3StateView};

const REGION: &str = "ap-northeast-1";
const LOG_GROUP_NAME: &str = "/carina/read-roundtrip";
const CERTIFICATE_ARN: &str =
    "arn:aws:acm:ap-northeast-1:123456789012:certificate/01234567-89ab-cdef-0123-456789abcdef";
const QUEUE_NAME: &str = "carina-read-roundtrip";
const QUEUE_URL: &str =
    "https://sqs.ap-northeast-1.amazonaws.com/123456789012/carina-read-roundtrip";
const FIFO_QUEUE_NAME: &str = "carina-read-roundtrip.fifo";
const FIFO_QUEUE_URL: &str =
    "https://sqs.ap-northeast-1.amazonaws.com/123456789012/carina-read-roundtrip.fifo";
const VPC_ID: &str = "vpc-0123456789abcdef0";
const SUBNET_ID: &str = "subnet-0123456789abcdef0";
const EIP_ALLOCATION_ID: &str = "eipalloc-0123456789abcdef0";
const INTERNET_GATEWAY_ID: &str = "igw-0123456789abcdef0";
const NAT_GATEWAY_ID: &str = "nat-0123456789abcdef0";
const SECURITY_GROUP_ID: &str = "sg-0123456789abcdef0";
const SOURCE_SECURITY_GROUP_ID: &str = "sg-0fedcba9876543210";
const SECURITY_GROUP_RULE_ID: &str = "sgr-0123456789abcdef0";
const FLOW_LOG_ID: &str = "fl-0123456789abcdef0";
const VPC_ENDPOINT_ID: &str = "vpce-0123456789abcdef0";
const REPLICATION_BUCKET: &str = "carina-read-roundtrip-replication";
const ORGANIZATIONS_MANAGEMENT_ACCOUNT_ID: &str = "111111111111";
const ORGANIZATIONS_ACCOUNT_ID: &str = "123456789012";

fn string(value: &str) -> Value {
    Value::Concrete(ConcreteValue::String(value.to_string().into()))
}

fn bool_value(value: bool) -> Value {
    Value::Concrete(ConcreteValue::Bool(value))
}

fn list(values: &[&str]) -> Value {
    Value::Concrete(ConcreteValue::List(
        values.iter().map(|value| string(value)).collect(),
    ))
}

fn empty_map() -> Value {
    Value::Concrete(ConcreteValue::Map(IndexMap::new()))
}

fn assert_api_text(value: Option<&Value<impl carina_core::resource::ValueKind>>, expected: &str) {
    let actual = match value {
        Some(Value::Concrete(ConcreteValue::String(value))) => value.expose_plaintext(),
        Some(Value::Concrete(ConcreteValue::CanonicalEnum(value))) => value.api_value(),
        other => panic!("expected string-like value {expected:?}, got {other:?}"),
    };
    assert_eq!(actual, expected);
}

fn applied_identifier(value: &str) -> AppliedIdentifier {
    AppliedIdentifier::new(value).expect("test provider identifier must be non-empty")
}

fn query_body(request: &MockRequest) -> &str {
    str::from_utf8(&request.body).expect("AWS Query body must be UTF-8")
}

fn query_action(request: &MockRequest) -> &str {
    query_body(request)
        .split('&')
        .find_map(|parameter| parameter.strip_prefix("Action="))
        .expect("AWS Query body must contain Action")
}

fn assert_query_contains(request: &MockRequest, parameter: &str) {
    let body = query_body(request);
    assert!(
        body.split('&').any(|actual| actual == parameter),
        "expected query parameter {parameter:?}, got {body}"
    );
}

fn schema_registry() -> SchemaRegistry {
    carina_provider_aws::schemas::schema_registry()
}

async fn provider_from_service(service: impl MockService + 'static) -> Arc<AwsProvider> {
    let mock = MockAws::builder().with_service(service).build();
    let sdk_config = mock.sdk_config(REGION).await;
    Arc::new(AwsProvider::from_sdk_config(
        REGION.to_string(),
        vec![],
        vec![],
        &BoundedSdkConfig::for_test(sdk_config),
    ))
}

struct ReplicationRoundTripService {
    inner: S3Service,
}

impl MockService for ReplicationRoundTripService {
    fn service_name(&self) -> &str {
        self.inner.service_name()
    }

    fn url_patterns(&self) -> Vec<&str> {
        self.inner.url_patterns()
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let is_replication = request.uri.split_once('?').is_some_and(|(_, query)| {
            query
                .split('&')
                .any(|parameter| parameter.split('=').next() == Some("replication"))
        });
        if request.method == "PUT" && is_replication {
            let body =
                str::from_utf8(&request.body).expect("replication request XML must be UTF-8");
            assert!(
                body.contains(
                    "<DeleteMarkerReplication><Status>Disabled</Status></DeleteMarkerReplication>"
                ),
                "normalized replication request must send the canonical Disabled default: {body}"
            );
        }
        self.inner.handle(request)
    }
}

async fn provider_with_replication_bucket() -> Arc<AwsProvider> {
    let service = S3Service::new();
    service
        .restore(
            default_account_id(),
            REGION,
            S3StateView {
                buckets: HashMap::from([(
                    REPLICATION_BUCKET.to_string(),
                    BucketStateView {
                        name: REPLICATION_BUCKET.to_string(),
                        region: REGION.to_string(),
                        ..Default::default()
                    },
                )]),
            },
        )
        .await
        .expect("stage source bucket for replication");
    provider_from_service(ReplicationRoundTripService { inner: service }).await
}

fn request_target(request: &MockRequest) -> &str {
    request
        .headers
        .get("x-amz-target")
        .and_then(|value| value.to_str().ok())
        .expect("AWS JSON request must carry x-amz-target")
}

fn assert_no_diff(desired: Resource, current: State<impl StateValueLeaf>) {
    let registry = schema_registry();
    let router = comparison::test_comparison_router();
    let comparison = router
        .comparison_for(&registry, &desired.id)
        .expect("managed resource comparison context");
    let saved = carina_core::provider::RawSavedAttrs::default().lift(&registry);
    let desired = ResolvedResource::new(desired.into_resolved_dependency_phase_for_test());
    let result = comparison::test_diff(&desired, &current, &saved, None, comparison);
    assert!(matches!(result, Diff::NoChange(_)), "{result:?}");
}

async fn assert_no_diff_with_nested_write_only(
    desired: Resource,
    current: State<impl StateValueLeaf>,
    sent_attributes: &[&str],
) {
    let registry = schema_registry();
    let schema = registry
        .get(
            "aws",
            desired.id.resource_type.as_str(),
            SchemaKind::Resource,
        )
        .expect("managed resource schema");
    let router = comparison::test_comparison_router();
    let comparison = router
        .comparison_for(&registry, &desired.id)
        .expect("managed resource comparison context");
    let current = current.to_snapshot();
    let mut nested_write_only = NestedWriteOnlyRecord::new();
    nested_write_only
        .record_sent(
            schema.schema().as_schema(),
            sent_attributes.iter().copied(),
            &desired.attributes,
            None,
        )
        .expect("accepted nested write-only values should be persistable");
    let persisted =
        PersistedAttributes::from_typed_persisted_wire_values(current.attributes.clone())
            .expect("scripted provider state should be persistable");
    let saved = RawSavedAttrs::from_persisted(
        HashMap::from([(desired.id.clone(), persisted)]),
        HashMap::from([(desired.id.clone(), nested_write_only)]),
    )
    .lift(&registry);
    let request = create_transport_request_for_test(desired.clone()).await;
    let accepted = carina_core::executor::AcceptedRequest::from_create_permit_for_test(
        &create_permit_for_test(request),
    );
    let sent_desired = accepted.sent_desired_attributes();
    let explicit = carina_core::explicit::build_from_resource_for_stored_values_after_send(
        &desired,
        None,
        &current.attributes,
        &sent_desired,
        Some(schema.schema().as_schema()),
        &carina_core::differ::ObservationComparison::for_test(),
    );
    let desired = ResolvedResource::new(desired.into_resolved_dependency_phase_for_test());
    let result = comparison::test_diff(
        &desired,
        &current,
        &saved,
        Some(&explicit.view()),
        comparison,
    );
    assert!(matches!(result, Diff::NoChange(_)), "{result:?}");
}

async fn create_request_for_test(resource: Resource) -> CreateRequest {
    carina_core::validation::deferred_types::with_session_for_test_async(
        &carina_core::parser::LoadedProviderContext::empty_for_test(),
        async |type_checks| {
            let bindings = carina_core::binding_index::ResolvedBindings::default();
            let module_gate =
                carina_core::executor::ModuleConstraintGate::from_live_compositions(&[]);
            let schemas = schema_registry();
            let fixture_normalizer =
                carina_core::test_utils::provider_text::normalizer("aws", Box::new(AwsNormalizer));
            let preparation = carina_core::executor::ProviderPreparationContext::for_test(
                &bindings,
                &module_gate,
                &[],
                &fixture_normalizer,
                &schemas,
                type_checks,
            );
            carina_core::executor::prepare_create_request(resource, &preparation)
                .await
                .expect("test resource should pass checked create preparation")
        },
    )
    .await
}

async fn create_transport_request_for_test(resource: Resource) -> CreateRequest {
    carina_core::validation::deferred_types::with_session_for_test_async(
        &carina_core::parser::LoadedProviderContext::empty_for_test(),
        async |type_checks| {
            let bindings = carina_core::binding_index::ResolvedBindings::default();
            let module_gate =
                carina_core::executor::ModuleConstraintGate::from_live_compositions(&[]);
            // These fixtures exercise transport/read-back with raw SDK spellings.
            let schemas = carina_core::test_utils::preparation_schemas_with_attributes(
                &resource.id,
                SchemaKind::Resource,
                &resource.attributes,
            );
            let preparation = carina_core::executor::ProviderPreparationContext::for_test(
                &bindings,
                &module_gate,
                &[],
                &NoopNormalizer,
                &schemas,
                type_checks,
            );
            carina_core::executor::prepare_create_request(resource, &preparation)
                .await
                .expect("test resource should become a provider-ready create request")
        },
    )
    .await
}

async fn create_outcome_for_test(
    provider: &Arc<AwsProvider>,
    request: CreateRequest,
) -> Result<carina_core::executor::CreateWriteback, CreateFailure> {
    let boundary = carina_core::test_utils::provider_text::boundary_with_components(
        Box::new(Arc::clone(provider)),
        Box::new(AwsNormalizer),
        &schema_registry(),
    );
    let (create, _cancellation) = carina_core::executor::dispatch_create_for_writeback(
        &boundary,
        create_permit_for_test(request),
    );
    create.await
}

async fn create_state_for_test(
    provider: &Arc<AwsProvider>,
    request: CreateRequest,
) -> Result<SnapshotState, CreateFailure> {
    create_outcome_for_test(provider, request)
        .await
        .map(|outcome| outcome.state)
}

async fn normalize_desired_for_test(mut resource: Resource) -> Resource {
    let mut resources = vec![resource.clone().into()];
    AwsNormalizer
        .normalize_desired(&mut resources)
        .await
        .expect("test resource should normalize");
    resource.attributes = resources
        .pop()
        .expect("one normalized test resource")
        .attributes;
    resource
}

async fn create_round_trip_state(provider: &Arc<AwsProvider>, desired: &Resource) -> SnapshotState {
    create_state_for_test(
        provider,
        create_transport_request_for_test(desired.clone()).await,
    )
    .await
    .expect("scripted AWS create should succeed")
}

async fn update_request_for_test(
    resource: Resource,
    from: State<impl StateValueLeaf>,
    changed_attributes: &[String],
) -> UpdateRequest {
    carina_core::validation::deferred_types::with_session_for_test_async(
        &carina_core::parser::LoadedProviderContext::empty_for_test(),
        async |type_checks| {
            let bindings = carina_core::binding_index::ResolvedBindings::default();
            let module_gate =
                carina_core::executor::ModuleConstraintGate::from_live_compositions(&[]);
            let schemas = schema_registry();
            let fixture_normalizer =
                carina_core::test_utils::provider_text::normalizer("aws", Box::new(AwsNormalizer));
            let preparation = carina_core::executor::ProviderPreparationContext::for_test(
                &bindings,
                &module_gate,
                &[],
                &fixture_normalizer,
                &schemas,
                type_checks,
            );
            carina_core::executor::prepare_update_request(
                resource,
                from.to_snapshot(),
                changed_attributes,
                &preparation,
            )
            .await
            .expect("test resource should pass checked update preparation")
        },
    )
    .await
}

struct LogGroupService;

impl MockService for LogGroupService {
    fn service_name(&self) -> &str {
        "logs"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://logs\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "Logs_20140328.DescribeLogGroups" => MockResponse::json(
                200,
                format!(r#"{{"logGroups":[{{"logGroupName":"{LOG_GROUP_NAME}"}}]}}"#),
            ),
            "Logs_20140328.ListTagsLogGroup" => MockResponse::json(200, r#"{"tags":{}}"#),
            target => panic!("unexpected CloudWatch Logs operation {target}"),
        };
        Box::pin(async move { response })
    }
}

struct LogGroupTagsDeniedService;

impl MockService for LogGroupTagsDeniedService {
    fn service_name(&self) -> &str {
        "logs"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://logs\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "Logs_20140328.DescribeLogGroups" => MockResponse::json(
                200,
                format!(r#"{{"logGroups":[{{"logGroupName":"{LOG_GROUP_NAME}"}}]}}"#),
            ),
            "Logs_20140328.ListTagsLogGroup" => MockResponse::json(
                403,
                r#"{"__type":"AccessDeniedException","message":"not authorized"}"#,
            ),
            target => panic!("unexpected CloudWatch Logs operation {target}"),
        };
        Box::pin(async move { response })
    }
}

struct AcmService {
    key_algorithm: &'static str,
    subject_alternative_names: &'static [&'static str],
}

// Exact read spellings observed in carina-test-004 on 2026-11-05. Only the
// transport is scripted: SDK deserialization, record lookup, generated read
// projection, desired normalization and the core differ all run normally.
struct Route53DnsReadService {
    name: &'static str,
    alias_dns_name: Option<&'static str>,
    record_type: &'static str,
    record_value: &'static str,
}

impl MockService for Route53DnsReadService {
    fn service_name(&self) -> &str {
        "route53"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://route53\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        assert_eq!(request.method, "GET");
        assert!(
            request
                .uri
                .contains("/2013-04-01/hostedzone/Z123EXAMPLE/rrset"),
            "{}",
            request.uri
        );
        let data = if let Some(alias) = self.alias_dns_name {
            format!(
                "<AliasTarget><HostedZoneId>Z123EXAMPLE</HostedZoneId><DNSName>{alias}</DNSName><EvaluateTargetHealth>false</EvaluateTargetHealth></AliasTarget>"
            )
        } else {
            format!(
                "<TTL>300</TTL><ResourceRecords><ResourceRecord><Value>{}</Value></ResourceRecord></ResourceRecords>",
                self.record_value
            )
        };
        let response = MockResponse::xml(
            200,
            format!(
                "<ListResourceRecordSetsResponse xmlns=\"https://route53.amazonaws.com/doc/2013-04-01/\"><ResourceRecordSets><ResourceRecordSet><Name>{}</Name><Type>{}</Type>{data}</ResourceRecordSet></ResourceRecordSets><IsTruncated>false</IsTruncated><MaxItems>100</MaxItems></ListResourceRecordSetsResponse>",
                self.name, self.record_type,
            ),
        );
        Box::pin(async move { response })
    }
}

async fn assert_route53_dns_read_no_diff(
    desired_name: &str,
    read_name: &'static str,
    identifier_name: &str,
    alias: Option<(&str, &'static str)>,
) {
    let provider = provider_from_service(Route53DnsReadService {
        name: read_name,
        alias_dns_name: alias.map(|(_, read)| read),
        record_type: "A",
        record_value: "185.199.108.153",
    })
    .await;
    let mut desired = Resource::with_provider("aws", "route53.RecordSet", "dns-roundtrip", None);
    desired.set_attr("name", string(desired_name));
    desired.set_attr("hosted_zone_id", string("Z123EXAMPLE"));
    desired.set_attr(
        "type",
        Value::Concrete(ConcreteValue::enum_identifier(
            "aws.route53.RecordSet.Type.a",
        )),
    );
    if let Some((dns_name, _)) = alias {
        desired.set_attr(
            "alias_target",
            Value::Concrete(ConcreteValue::Map(IndexMap::from([
                ("dns_name".into(), string(dns_name)),
                ("hosted_zone_id".into(), string("Z123EXAMPLE")),
                ("evaluate_target_health".into(), bool_value(false)),
            ]))),
        );
    } else {
        desired.set_attr("ttl", Value::Concrete(ConcreteValue::Int(300)));
        desired.set_attr("resource_records", list(&["185.199.108.153"]));
    }
    carina_core::value::canonicalize_resources_with_schemas(
        std::slice::from_mut(&mut desired),
        &schema_registry(),
    )
    .unwrap();
    let desired = normalize_desired_for_test(desired).await;
    let current = provider
        .read(
            &desired.id,
            &applied_identifier(&format!("Z123EXAMPLE|{identifier_name}|A")),
            ReadRequest,
        )
        .await
        .expect("read Route 53 DNS spellings")
        .into_state();
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn route53_aws_probe_dns_read_round_trip_has_no_diff() {
    for (desired, read) in [
        ("example.com", "example.com."),
        ("example.com.", "example.com."),
        ("Example.com", "example.com."),
        ("EXAMPLE.COM.", "example.com."),
        (r"\105xample.com", "example.com."),
        (r"\101bc.example.com", "abc.example.com."),
        ("*.example.com", r"\052.example.com."),
        ("a.*.example.com", r"a.\052.example.com."),
        (r"\052.example.com", r"\052.example.com."),
        (
            "T4.Carina-588-Probe2.Example",
            "t4.carina-588-probe2.example.",
        ),
    ] {
        // Authored identifiers exercise lookup; returned identifiers isolate
        // read projection and differ behavior. Avoid repeating identical ones.
        for identifier in std::iter::once(desired).chain((desired != read).then_some(read)) {
            assert_route53_dns_read_no_diff(desired, read, identifier, None).await;
        }
    }
}

#[tokio::test]
async fn route53_aws_probe_alias_dns_read_round_trip_has_no_diff() {
    for alias in [
        ("d123.cloudfront.net", "d123.cloudfront.net."),
        ("D123.CLOUDFRONT.NET.", "d123.cloudfront.net."),
        (r"\104123.cloudfront.net", "d123.cloudfront.net."),
        ("*.example.com", r"\052.example.com."),
        ("a.*.example.com", r"a.\052.example.com."),
    ] {
        assert_route53_dns_read_no_diff(
            "alias.example.com",
            "alias.example.com.",
            "alias.example.com",
            Some(alias),
        )
        .await;
    }
}

#[tokio::test]
async fn route53_aws_probe_txt_read_preserves_quoted_chunks() {
    for value in [
        r#""5b78b5973e386afa9e64155fe3541d" "a" "b""#,
        r#""a\"b""#,
        r#""a"  "b""#,
        r#""a""b""#,
    ] {
        let provider = provider_from_service(Route53DnsReadService {
            name: "_github-pages-challenge-carina-rs.carina-rs.dev.",
            alias_dns_name: None,
            record_type: "TXT",
            record_value: value,
        })
        .await;
        let mut desired =
            Resource::with_provider("aws", "route53.RecordSet", "txt-roundtrip", None);
        desired.set_attr(
            "name",
            string("_github-pages-challenge-carina-rs.carina-rs.dev"),
        );
        desired.set_attr("hosted_zone_id", string("Z123EXAMPLE"));
        desired.set_attr(
            "type",
            Value::Concrete(ConcreteValue::enum_identifier(
                "aws.route53.RecordSet.Type.txt",
            )),
        );
        desired.set_attr("ttl", Value::Concrete(ConcreteValue::Int(300)));
        desired.set_attr("resource_records", list(&[value]));
        carina_core::value::canonicalize_resources_with_schemas(
            std::slice::from_mut(&mut desired),
            &schema_registry(),
        )
        .unwrap();
        let desired = normalize_desired_for_test(desired).await;
        let current = provider
            .read(
                &desired.id,
                &applied_identifier(
                    "Z123EXAMPLE|_github-pages-challenge-carina-rs.carina-rs.dev|TXT",
                ),
                ReadRequest,
            )
            .await
            .unwrap()
            .into_state();
        carina_core::assert_differ_eq!(
            current.attributes.get("resource_records"),
            Some(&list(&[value]).to_snapshot())
        );
        assert_no_diff(desired, current);
    }
}

#[tokio::test]
async fn route53_aws_probe_lookup_does_not_confuse_escaped_label_dots_with_separators() {
    let provider = provider_from_service(Route53DnsReadService {
        name: r"a\056b.example.com.",
        alias_dns_name: None,
        record_type: "A",
        record_value: "185.199.108.153",
    })
    .await;
    let resource: Resource =
        Resource::with_provider("aws", "route53.RecordSet", "distinct-labels", None);
    let id = resource.id;
    let current = provider
        .read(
            &id,
            &applied_identifier("Z123EXAMPLE|a.b.example.com|A"),
            ReadRequest,
        )
        .await
        .unwrap();
    assert!(matches!(
        current,
        carina_core::provider::ReadOutcome::NotFound { .. }
    ));
}

impl MockService for AcmService {
    fn service_name(&self) -> &str {
        "acm"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://acm\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "CertificateManager.RequestCertificate" => {
                let body = str::from_utf8(&request.body)
                    .expect("RequestCertificate body must be UTF-8 JSON");
                assert!(
                    body.contains(r#""ValidationMethod":"DNS""#),
                    "nested options validation method must reach RequestCertificate: {body}"
                );
                MockResponse::json(200, format!(r#"{{"CertificateArn":"{CERTIFICATE_ARN}"}}"#))
            }
            "CertificateManager.DescribeCertificate" => MockResponse::json(
                200,
                format!(
                    r#"{{"Certificate":{{"CertificateArn":"{CERTIFICATE_ARN}","DomainName":"example.com","SubjectAlternativeNames":{subject_alternative_names},"Status":"ISSUED","Type":"AMAZON_ISSUED","KeyAlgorithm":"{key_algorithm}","Options":{{"CertificateTransparencyLoggingPreference":"ENABLED","Export":"DISABLED"}}}}}}"#,
                    key_algorithm = self.key_algorithm,
                    subject_alternative_names =
                        serde_json::to_string(self.subject_alternative_names).unwrap(),
                ),
            ),
            "CertificateManager.ListTagsForCertificate" => {
                MockResponse::json(200, r#"{"Tags":[]}"#)
            }
            target => panic!("unexpected ACM operation {target}"),
        };
        Box::pin(async move { response })
    }
}

struct ProtectedLogGroupUpdateService;

impl MockService for ProtectedLogGroupUpdateService {
    fn service_name(&self) -> &str {
        "logs"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://logs\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "Logs_20140328.TagLogGroup" => MockResponse::json(200, r#"{}"#),
            "Logs_20140328.DescribeLogGroups" => MockResponse::json(
                200,
                format!(
                    r#"{{"logGroups":[{{"logGroupName":"{LOG_GROUP_NAME}","deletionProtectionEnabled":true}}]}}"#
                ),
            ),
            "Logs_20140328.ListTagsLogGroup" => {
                MockResponse::json(200, r#"{"tags":{"purpose":"roundtrip"}}"#)
            }
            "Logs_20140328.PutLogGroupDeletionProtection" => {
                panic!("an omitted desired attribute must not disable deletion protection")
            }
            target => panic!("unexpected CloudWatch Logs operation {target}"),
        };
        Box::pin(async move { response })
    }
}

struct OrganizationsAccountService;

impl MockService for OrganizationsAccountService {
    fn service_name(&self) -> &str {
        "organizations"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://organizations\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "AWSOrganizationsV20161128.CreateAccount" => {
                let body: serde_json::Value =
                    serde_json::from_slice(&request.body).expect("CreateAccount body must be JSON");
                assert_eq!(body["AccountName"], "member");
                assert_eq!(body["Email"], "member@example.com");
                assert_eq!(body["RoleName"], "OrganizationAccountAccessRole");
                assert_eq!(body["IamUserAccessToBilling"], "ALLOW");
                MockResponse::json(
                    200,
                    r#"{"CreateAccountStatus":{"Id":"car-create","State":"IN_PROGRESS"}}"#,
                )
            }
            "AWSOrganizationsV20161128.DescribeAccount" => MockResponse::json(
                200,
                r#"{"Account":{"Id":"123456789012","Arn":"arn:aws:organizations::111111111111:account/o-exampleorgid/123456789012","Email":"member@example.com","Name":"member","Status":"ACTIVE","JoinedMethod":"CREATED"}}"#,
            ),
            "AWSOrganizationsV20161128.DescribeCreateAccountStatus" => MockResponse::json(
                200,
                r#"{"CreateAccountStatus":{"Id":"car-create","State":"SUCCEEDED","AccountId":"123456789012"}}"#,
            ),
            "AWSOrganizationsV20161128.ListTagsForResource" => {
                MockResponse::json(200, r#"{"Tags":[]}"#)
            }
            target => panic!("unexpected Organizations operation {target}"),
        };
        Box::pin(async move { response })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AccountRenameMode {
    Success,
    AccessDenied,
    OtherError,
}

#[derive(Debug, PartialEq, Eq)]
struct PutAccountNameCall {
    account_id: Option<String>,
    account_name: String,
}

#[derive(Debug)]
struct AccountRenameState {
    account_name: String,
    tags: IndexMap<String, String>,
    management_account_id: String,
    calls: Vec<PutAccountNameCall>,
    operations: Vec<&'static str>,
    mode: AccountRenameMode,
}

struct OrganizationsAccountRenameService {
    state: Arc<Mutex<AccountRenameState>>,
}

impl MockService for OrganizationsAccountRenameService {
    fn service_name(&self) -> &str {
        "organizations"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://organizations\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "AWSOrganizationsV20161128.DescribeOrganization" => {
                let management_account_id = self
                    .state
                    .lock()
                    .expect("account rename state lock")
                    .management_account_id
                    .clone();
                MockResponse::json(
                    200,
                    serde_json::json!({
                        "Organization": {
                            "MasterAccountId": management_account_id
                        }
                    })
                    .to_string(),
                )
            }
            "AWSOrganizationsV20161128.DescribeAccount" => {
                let account_name = self
                    .state
                    .lock()
                    .expect("account rename state lock")
                    .account_name
                    .clone();
                MockResponse::json(
                    200,
                    serde_json::json!({
                        "Account": {
                            "Id": ORGANIZATIONS_ACCOUNT_ID,
                            "Arn": "arn:aws:organizations::111111111111:account/o-exampleorgid/123456789012",
                            "Email": "member@example.com",
                            "Name": account_name,
                            "Status": "ACTIVE",
                            "JoinedMethod": "CREATED"
                        }
                    })
                    .to_string(),
                )
            }
            "AWSOrganizationsV20161128.ListTagsForResource" => {
                let tags = self
                    .state
                    .lock()
                    .expect("account rename state lock")
                    .tags
                    .iter()
                    .map(|(key, value)| serde_json::json!({ "Key": key, "Value": value }))
                    .collect::<Vec<_>>();
                MockResponse::json(200, serde_json::json!({ "Tags": tags }).to_string())
            }
            "AWSOrganizationsV20161128.TagResource" => {
                let body: serde_json::Value =
                    serde_json::from_slice(&request.body).expect("TagResource body must be JSON");
                assert_eq!(body["ResourceId"], ORGANIZATIONS_ACCOUNT_ID);
                let tags = body["Tags"].as_array().expect("TagResource Tags array");
                let mut state = self.state.lock().expect("account rename state lock");
                for tag in tags {
                    let key = tag["Key"].as_str().expect("TagResource tag key");
                    let value = tag["Value"].as_str().expect("TagResource tag value");
                    state.tags.insert(key.to_string(), value.to_string());
                }
                state.operations.push("TagResource");
                MockResponse::json(200, r#"{}"#)
            }
            target => panic!("unexpected Organizations operation {target}"),
        };
        Box::pin(async move { response })
    }
}

struct AccountManagementRenameService {
    state: Arc<Mutex<AccountRenameState>>,
}

impl MockService for AccountManagementRenameService {
    fn service_name(&self) -> &str {
        "account"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://account\.us-east-1\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        assert_eq!(request.method, "POST");
        assert!(
            request.uri.ends_with("/putAccountName"),
            "unexpected Account Management URI: {}",
            request.uri
        );
        let body: serde_json::Value =
            serde_json::from_slice(&request.body).expect("PutAccountName body must be JSON");
        let account_id = body.get("AccountId").map(|value| {
            value
                .as_str()
                .expect("PutAccountName AccountId must be a string")
                .to_string()
        });
        let account_name = body["AccountName"]
            .as_str()
            .expect("PutAccountName AccountName")
            .to_string();

        let mut state = self.state.lock().expect("account rename state lock");
        state.calls.push(PutAccountNameCall {
            account_id,
            account_name: account_name.clone(),
        });
        state.operations.push("PutAccountName");
        let response = match state.mode {
            AccountRenameMode::Success => {
                state.account_name = account_name;
                MockResponse::rest_json(200, r#"{}"#)
            }
            AccountRenameMode::AccessDenied => rest_json_error(
                403,
                "AccessDeniedException",
                "not authorized to rename this account",
            ),
            AccountRenameMode::OtherError => rest_json_error(
                400,
                "ValidationException",
                "trusted access prerequisite wording is not an AccessDenied error",
            ),
        };
        Box::pin(async move { response })
    }
}

async fn provider_with_account_rename(
    initial_name: &str,
    management_account_id: &str,
    mode: AccountRenameMode,
) -> (Arc<AwsProvider>, Arc<Mutex<AccountRenameState>>) {
    let state = Arc::new(Mutex::new(AccountRenameState {
        account_name: initial_name.to_string(),
        tags: IndexMap::new(),
        management_account_id: management_account_id.to_string(),
        calls: Vec::new(),
        operations: Vec::new(),
        mode,
    }));
    let mock = MockAws::builder()
        .with_service(OrganizationsAccountRenameService {
            state: Arc::clone(&state),
        })
        .with_service(AccountManagementRenameService {
            state: Arc::clone(&state),
        })
        .build();
    let sdk_config = mock.sdk_config(REGION).await;
    let provider = Arc::new(AwsProvider::from_sdk_config(
        REGION.to_string(),
        vec![],
        vec![],
        &BoundedSdkConfig::for_test(sdk_config),
    ));
    (provider, state)
}

fn organizations_account_resource(account_name: &str) -> Resource {
    organizations_account_resource_with_tags(account_name, IndexMap::new())
}

fn organizations_account_resource_with_tags(
    account_name: &str,
    tags: IndexMap<String, Value>,
) -> Resource {
    let mut resource = Resource::with_provider("aws", "organizations.Account", "member", None);
    resource.set_attr("account_name", string(account_name));
    resource.set_attr("email", string("member@example.com"));
    resource.set_attr("tags", Value::Concrete(ConcreteValue::Map(tags)));
    resource
}

fn organizations_account_state(resource: &Resource, account_name: &str) -> State {
    test_existing_state(
        resource.id.clone(),
        HashMap::from([
            ("account_name".to_string(), string(account_name)),
            ("email".to_string(), string("member@example.com")),
            ("tags".to_string(), empty_map()),
        ]),
    )
    .with_identifier(ORGANIZATIONS_ACCOUNT_ID)
}

#[derive(Clone, Copy)]
enum Ec2RoundTripCase {
    VpcIpam,
    SubnetIpamIpv6,
    EipAddress,
    DetachedInternetGateway,
    NatRegional,
    SecurityGroupIngress,
    FlowLog,
    VpcEndpoint,
}

struct Ec2RoundTripService(Ec2RoundTripCase);

impl MockService for Ec2RoundTripService {
    fn service_name(&self) -> &str {
        "ec2"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://ec2\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        assert_eq!(request.method, "POST", "EC2 Query requests use POST");
        let response = match (self.0, query_action(&request)) {
            (Ec2RoundTripCase::VpcIpam, "CreateVpc") => {
                assert_query_contains(&request, "Ipv4IpamPoolId=ipam-pool-0123456789abcdef0");
                assert_query_contains(&request, "Ipv4NetmaskLength=16");
                MockResponse::xml(
                    200,
                    format!(
                        r#"<CreateVpcResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>vpc-create</requestId><vpc><vpcId>{VPC_ID}</vpcId><cidrBlock>10.42.0.0/16</cidrBlock><state>pending</state><instanceTenancy>default</instanceTenancy></vpc></CreateVpcResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::VpcIpam, "DescribeVpcs") => MockResponse::xml(
                200,
                format!(
                    r#"<DescribeVpcsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>vpc-read</requestId><vpcSet><item><vpcId>{VPC_ID}</vpcId><cidrBlock>10.42.0.0/16</cidrBlock><state>available</state><instanceTenancy>default</instanceTenancy><tagSet/></item></vpcSet></DescribeVpcsResponse>"#,
                ),
            ),
            (Ec2RoundTripCase::VpcIpam, "DescribeVpcAttribute") => MockResponse::xml(
                200,
                r#"<DescribeVpcAttributeResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>vpc-attribute</requestId><enableDnsSupport><value>false</value></enableDnsSupport><enableDnsHostnames><value>false</value></enableDnsHostnames></DescribeVpcAttributeResponse>"#,
            ),
            (Ec2RoundTripCase::SubnetIpamIpv6, "CreateSubnet") => {
                assert_query_contains(&request, &format!("VpcId={VPC_ID}"));
                assert_query_contains(&request, "Ipv4IpamPoolId=ipam-pool-0123456789abcdef0");
                assert_query_contains(&request, "Ipv4NetmaskLength=24");
                assert_query_contains(&request, "Ipv6CidrBlock=2001%3Adb8%3A%3A%2F64");
                MockResponse::xml(
                    200,
                    format!(
                        r#"<CreateSubnetResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>subnet-create</requestId><subnet><subnetId>{SUBNET_ID}</subnetId><vpcId>{VPC_ID}</vpcId><cidrBlock>10.42.1.0/24</cidrBlock><availabilityZone>ap-northeast-1a</availabilityZone><availabilityZoneId>apne1-az4</availabilityZoneId><state>pending</state></subnet></CreateSubnetResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::SubnetIpamIpv6, "DescribeSubnets") => MockResponse::xml(
                200,
                format!(
                    r#"<DescribeSubnetsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>subnet-read</requestId><subnetSet><item><subnetId>{SUBNET_ID}</subnetId><vpcId>{VPC_ID}</vpcId><cidrBlock>10.42.1.0/24</cidrBlock><availabilityZone>ap-northeast-1a</availabilityZone><availabilityZoneId>apne1-az4</availabilityZoneId><state>available</state><ipv6CidrBlockAssociationSet><item><associationId>subnet-cidr-assoc-pending</associationId><ipv6CidrBlock>2001:db8:1::/64</ipv6CidrBlock><ipv6CidrBlockState><state>associating</state></ipv6CidrBlockState></item><item><associationId>subnet-cidr-assoc-ready</associationId><ipv6CidrBlock>2001:db8::/64</ipv6CidrBlock><ipv6CidrBlockState><state>associated</state></ipv6CidrBlockState></item></ipv6CidrBlockAssociationSet><tagSet/></item></subnetSet></DescribeSubnetsResponse>"#,
                ),
            ),
            (Ec2RoundTripCase::EipAddress, "AllocateAddress") => {
                assert_query_contains(&request, "Address=198.51.100.42");
                MockResponse::xml(
                    200,
                    format!(
                        r#"<AllocateAddressResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>eip-create</requestId><publicIp>198.51.100.42</publicIp><allocationId>{EIP_ALLOCATION_ID}</allocationId><domain>vpc</domain></AllocateAddressResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::EipAddress, "DescribeAddresses") => MockResponse::xml(
                200,
                format!(
                    r#"<DescribeAddressesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>eip-read</requestId><addressesSet><item><publicIp>198.51.100.42</publicIp><allocationId>{EIP_ALLOCATION_ID}</allocationId><domain>vpc</domain><tagSet/></item></addressesSet></DescribeAddressesResponse>"#,
                ),
            ),
            (Ec2RoundTripCase::DetachedInternetGateway, "DescribeInternetGateways") => {
                MockResponse::xml(
                    200,
                    format!(
                        r#"<DescribeInternetGatewaysResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>igw-read</requestId><internetGatewaySet><item><internetGatewayId>{INTERNET_GATEWAY_ID}</internetGatewayId><attachmentSet/><tagSet/></item></internetGatewaySet></DescribeInternetGatewaysResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::NatRegional, "CreateNatGateway") => {
                let body = query_body(&request);
                assert_query_contains(&request, "AvailabilityMode=regional");
                assert_query_contains(&request, "ConnectivityType=private");
                assert_query_contains(&request, &format!("VpcId={VPC_ID}"));
                assert_query_contains(&request, "PrivateIpAddress=10.42.0.5");
                assert!(body.contains("ap-northeast-1a"), "{body}");
                assert!(body.contains(EIP_ALLOCATION_ID), "{body}");
                assert!(!body.contains("SubnetId="), "{body}");
                MockResponse::xml(
                    200,
                    format!(
                        r#"<CreateNatGatewayResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>nat-create</requestId><natGateway><natGatewayId>{NAT_GATEWAY_ID}</natGatewayId><state>pending</state></natGateway></CreateNatGatewayResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::NatRegional, "DescribeNatGateways") => MockResponse::xml(
                200,
                format!(
                    r#"<DescribeNatGatewaysResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>nat-read</requestId><natGatewaySet><item><natGatewayId>{NAT_GATEWAY_ID}</natGatewayId><state>available</state><availabilityMode>regional</availabilityMode><connectivityType>private</connectivityType><vpcId>{VPC_ID}</vpcId><natGatewayAddressSet><item><allocationId>{EIP_ALLOCATION_ID}</allocationId><privateIp>10.42.0.5</privateIp><isPrimary>true</isPrimary><availabilityZone>ap-northeast-1a</availabilityZone><availabilityZoneId>apne1-az4</availabilityZoneId></item></natGatewayAddressSet><tagSet/></item></natGatewaySet></DescribeNatGatewaysResponse>"#,
                ),
            ),
            (Ec2RoundTripCase::SecurityGroupIngress, "AuthorizeSecurityGroupIngress") => {
                let body = query_body(&request);
                assert!(
                    body.contains("IpPermissions.1.Groups.1.UserId=123456789012"),
                    "{body}"
                );
                MockResponse::xml(
                    200,
                    format!(
                        r#"<AuthorizeSecurityGroupIngressResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>sgr-create</requestId><return>true</return><securityGroupRuleSet><item><securityGroupRuleId>{SECURITY_GROUP_RULE_ID}</securityGroupRuleId><groupId>{SECURITY_GROUP_ID}</groupId><groupOwnerId>123456789012</groupOwnerId><isEgress>false</isEgress><ipProtocol>tcp</ipProtocol><fromPort>443</fromPort><toPort>443</toPort><referencedGroupInfo><groupId>{SOURCE_SECURITY_GROUP_ID}</groupId><userId>123456789012</userId></referencedGroupInfo></item></securityGroupRuleSet></AuthorizeSecurityGroupIngressResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::SecurityGroupIngress, "DescribeSecurityGroupRules") => {
                MockResponse::xml(
                    200,
                    format!(
                        r#"<DescribeSecurityGroupRulesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>sgr-read</requestId><securityGroupRuleSet><item><securityGroupRuleId>{SECURITY_GROUP_RULE_ID}</securityGroupRuleId><groupId>{SECURITY_GROUP_ID}</groupId><groupOwnerId>123456789012</groupOwnerId><isEgress>false</isEgress><ipProtocol>tcp</ipProtocol><fromPort>443</fromPort><toPort>443</toPort><referencedGroupInfo><groupId>{SOURCE_SECURITY_GROUP_ID}</groupId><userId>123456789012</userId></referencedGroupInfo></item></securityGroupRuleSet></DescribeSecurityGroupRulesResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::FlowLog, "CreateFlowLogs") => {
                assert_query_contains(&request, "ResourceType=VPC");
                assert_query_contains(&request, &format!("ResourceId.1={VPC_ID}"));
                assert_query_contains(&request, "TagFieldSpecification.1.ResourceType=instance");
                assert_query_contains(&request, "TagFieldSpecification.1.TagKey.1=Name");
                assert_query_contains(&request, "TagFieldSpecification.1.TagKey.2=Environment");
                MockResponse::xml(
                    200,
                    format!(
                        r#"<CreateFlowLogsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>flow-create</requestId><flowLogIdSet><item>{FLOW_LOG_ID}</item></flowLogIdSet><unsuccessful/></CreateFlowLogsResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::FlowLog, "DescribeFlowLogs") => MockResponse::xml(
                200,
                format!(
                    r#"<DescribeFlowLogsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>flow-read</requestId><flowLogSet><item><flowLogId>{FLOW_LOG_ID}</flowLogId><resourceId>{VPC_ID}</resourceId><trafficType>ALL</trafficType><flowLogStatus>ACTIVE</flowLogStatus><tagFieldSpecificationSet><item><resourceType>instance</resourceType><tagKeySet><item>Name</item><item>Environment</item></tagKeySet></item></tagFieldSpecificationSet><tagSet/></item></flowLogSet></DescribeFlowLogsResponse>"#,
                ),
            ),
            (Ec2RoundTripCase::VpcEndpoint, "CreateVpcEndpoint") => {
                let body = query_body(&request);
                assert!(body.contains("ResourceConfigurationArn="), "{body}");
                assert!(
                    body.contains("resourceconfiguration%2Frcfg-0123456789abcdef0"),
                    "{body}"
                );
                assert!(body.contains("ServiceNetworkArn="), "{body}");
                assert!(
                    body.contains("servicenetwork%2Fsn-0123456789abcdef0"),
                    "{body}"
                );
                assert_query_contains(&request, "ServiceRegion=ap-northeast-1");
                MockResponse::xml(
                    200,
                    format!(
                        r#"<CreateVpcEndpointResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>vpce-create</requestId><vpcEndpoint><vpcEndpointId>{VPC_ENDPOINT_ID}</vpcEndpointId><vpcId>{VPC_ID}</vpcId><serviceName>com.amazonaws.vpce.ap-northeast-1.vpce-svc-0123456789abcdef0</serviceName><vpcEndpointType>Resource</vpcEndpointType></vpcEndpoint></CreateVpcEndpointResponse>"#,
                    ),
                )
            }
            (Ec2RoundTripCase::VpcEndpoint, "DescribeVpcEndpoints") => MockResponse::xml(
                200,
                format!(
                    r#"<DescribeVpcEndpointsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><requestId>vpce-read</requestId><vpcEndpointSet><item><vpcEndpointId>{VPC_ENDPOINT_ID}</vpcEndpointId><vpcId>{VPC_ID}</vpcId><serviceName>com.amazonaws.vpce.ap-northeast-1.vpce-svc-0123456789abcdef0</serviceName><state>available</state><vpcEndpointType>Resource</vpcEndpointType><resourceConfigurationArn>arn:aws:vpc-lattice:ap-northeast-1:123456789012:resourceconfiguration/rcfg-0123456789abcdef0</resourceConfigurationArn><serviceNetworkArn>arn:aws:vpc-lattice:ap-northeast-1:123456789012:servicenetwork/sn-0123456789abcdef0</serviceNetworkArn><serviceRegion>ap-northeast-1</serviceRegion><routeTableIdSet/><subnetIdSet/><groupSet/><tagSet/></item></vpcEndpointSet></DescribeVpcEndpointsResponse>"#,
                ),
            ),
            (_, action) => panic!(
                "unexpected EC2 operation {action}: {}",
                query_body(&request)
            ),
        };
        Box::pin(async move { response })
    }
}

struct SqsService;

impl MockService for SqsService {
    fn service_name(&self) -> &str {
        "sqs"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://sqs\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "AmazonSQS.CreateQueue" => {
                let body: serde_json::Value =
                    serde_json::from_slice(&request.body).expect("CreateQueue body must be JSON");
                let attributes = body
                    .get("Attributes")
                    .and_then(serde_json::Value::as_object);
                assert!(
                    attributes.is_none_or(|attributes| !attributes.contains_key("FifoQueue")),
                    "CreateQueue must not send FifoQueue=false for a standard queue: {body}"
                );
                assert!(
                    attributes.is_none_or(|attributes| {
                        !attributes.contains_key("ContentBasedDeduplication")
                    }),
                    "CreateQueue must not send ContentBasedDeduplication=false for a standard queue: {body}"
                );
                MockResponse::json(200, format!(r#"{{"QueueUrl":"{QUEUE_URL}"}}"#))
            }
            "AmazonSQS.GetQueueAttributes" => MockResponse::json(
                200,
                r#"{"Attributes":{"QueueArn":"arn:aws:sqs:ap-northeast-1:123456789012:carina-read-roundtrip","VisibilityTimeout":"30","MaximumMessageSize":"262144","MessageRetentionPeriod":"345600","DelaySeconds":"0","ReceiveMessageWaitTimeSeconds":"0","CreatedTimestamp":"1793260800","LastModifiedTimestamp":"1793260800"}}"#,
            ),
            "AmazonSQS.ListQueueTags" => MockResponse::json(200, r#"{"Tags":{}}"#),
            target => panic!("unexpected SQS operation {target}"),
        };
        Box::pin(async move { response })
    }
}

struct SqsTagsDeniedService;

impl MockService for SqsTagsDeniedService {
    fn service_name(&self) -> &str {
        "sqs"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://sqs\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "AmazonSQS.GetQueueAttributes" => MockResponse::json(
                200,
                r#"{"Attributes":{"QueueArn":"arn:aws:sqs:ap-northeast-1:123456789012:carina-read-roundtrip","VisibilityTimeout":"30","MaximumMessageSize":"262144","MessageRetentionPeriod":"345600","DelaySeconds":"0","ReceiveMessageWaitTimeSeconds":"0","CreatedTimestamp":"1793260800","LastModifiedTimestamp":"1793260800"}}"#,
            ),
            "AmazonSQS.ListQueueTags" => MockResponse::json(
                403,
                r#"{"__type":"AccessDeniedException","message":"not authorized"}"#,
            ),
            target => panic!("unexpected SQS operation {target}"),
        };
        Box::pin(async move { response })
    }
}

#[derive(Clone, Copy)]
enum SqsRoundTripCase {
    FifoDefaults,
    TypedSettings {
        scope: &'static str,
        throughput: &'static str,
        high: bool,
    },
    RedriveStringCount,
    KmsAlias,
}

struct SqsRoundTripService(SqsRoundTripCase);

impl MockService for SqsRoundTripService {
    fn service_name(&self) -> &str {
        "sqs"
    }

    fn url_patterns(&self) -> Vec<&str> {
        vec![r"^https://sqs\.[^/]+\.amazonaws\.com"]
    }

    fn handle(
        &self,
        request: MockRequest,
    ) -> Pin<Box<dyn Future<Output = MockResponse> + Send + '_>> {
        let response = match request_target(&request) {
            "AmazonSQS.CreateQueue" => {
                let body: serde_json::Value =
                    serde_json::from_slice(&request.body).expect("CreateQueue body must be JSON");
                let attributes = body
                    .get("Attributes")
                    .and_then(serde_json::Value::as_object)
                    .expect("round-trip fixture sends queue attributes");
                let queue_url = match self.0 {
                    SqsRoundTripCase::FifoDefaults => {
                        assert_eq!(
                            attributes.get("FifoQueue"),
                            Some(&serde_json::json!("true"))
                        );
                        assert_eq!(
                            attributes.get("ContentBasedDeduplication"),
                            Some(&serde_json::json!("true"))
                        );
                        assert!(!attributes.contains_key("DeduplicationScope"));
                        assert!(!attributes.contains_key("FifoThroughputLimit"));
                        FIFO_QUEUE_URL
                    }
                    SqsRoundTripCase::TypedSettings {
                        scope,
                        throughput,
                        high,
                    } => {
                        assert_eq!(attributes["DeduplicationScope"], scope);
                        assert_eq!(attributes["FifoThroughputLimit"], throughput);
                        for (name, low, high_value) in sqs_numeric_settings() {
                            assert_eq!(
                                attributes[name],
                                (if high { high_value } else { low }).to_string()
                            );
                        }
                        let policy: serde_json::Value =
                            serde_json::from_str(attributes["RedrivePolicy"].as_str().unwrap())
                                .unwrap();
                        assert_eq!(policy["maxReceiveCount"], if high { 1000 } else { 1 });
                        let allow: serde_json::Value = serde_json::from_str(
                            attributes["RedriveAllowPolicy"].as_str().unwrap(),
                        )
                        .unwrap();
                        assert_eq!(allow["redrivePermission"], "byQueue");
                        assert_eq!(
                            allow["sourceQueueArns"][0],
                            "arn:aws:sqs:ap-northeast-1:123456789012:source.fifo"
                        );
                        FIFO_QUEUE_URL
                    }
                    SqsRoundTripCase::RedriveStringCount => {
                        let policy: serde_json::Value = serde_json::from_str(
                            attributes
                                .get("RedrivePolicy")
                                .and_then(serde_json::Value::as_str)
                                .expect("RedrivePolicy string"),
                        )
                        .expect("RedrivePolicy JSON");
                        assert_eq!(policy["maxReceiveCount"], 5);
                        QUEUE_URL
                    }
                    SqsRoundTripCase::KmsAlias => {
                        assert_eq!(
                            attributes.get("KmsMasterKeyId"),
                            Some(&serde_json::json!("alias/aws/sqs"))
                        );
                        QUEUE_URL
                    }
                };
                MockResponse::json(200, serde_json::json!({"QueueUrl": queue_url}).to_string())
            }
            "AmazonSQS.GetQueueAttributes" => {
                let mut attributes = serde_json::Map::from_iter([
                    (
                        "QueueArn".to_string(),
                        serde_json::json!(
                            "arn:aws:sqs:ap-northeast-1:123456789012:carina-read-roundtrip"
                        ),
                    ),
                    ("VisibilityTimeout".to_string(), serde_json::json!("30")),
                    (
                        "MaximumMessageSize".to_string(),
                        serde_json::json!("262144"),
                    ),
                    (
                        "MessageRetentionPeriod".to_string(),
                        serde_json::json!("345600"),
                    ),
                    ("DelaySeconds".to_string(), serde_json::json!("0")),
                    (
                        "ReceiveMessageWaitTimeSeconds".to_string(),
                        serde_json::json!("0"),
                    ),
                    (
                        "CreatedTimestamp".to_string(),
                        serde_json::json!("1793260800"),
                    ),
                    (
                        "LastModifiedTimestamp".to_string(),
                        serde_json::json!("1793260800"),
                    ),
                ]);
                match self.0 {
                    SqsRoundTripCase::FifoDefaults => {
                        attributes.insert("FifoQueue".to_string(), serde_json::json!("true"));
                        attributes.insert(
                            "ContentBasedDeduplication".to_string(),
                            serde_json::json!("true"),
                        );
                        attributes
                            .insert("DeduplicationScope".to_string(), serde_json::json!("queue"));
                        attributes.insert(
                            "FifoThroughputLimit".to_string(),
                            serde_json::json!("perQueue"),
                        );
                    }
                    SqsRoundTripCase::TypedSettings {
                        scope,
                        throughput,
                        high,
                    } => {
                        attributes.insert("FifoQueue".into(), serde_json::json!("true"));
                        attributes.insert("DeduplicationScope".into(), serde_json::json!(scope));
                        attributes
                            .insert("FifoThroughputLimit".into(), serde_json::json!(throughput));
                        attributes
                            .insert("KmsMasterKeyId".into(), serde_json::json!("alias/aws/sqs"));
                        for (name, low, high_value) in sqs_numeric_settings() {
                            attributes.insert(
                                name.into(),
                                serde_json::json!(
                                    (if high { high_value } else { low }).to_string()
                                ),
                            );
                        }
                        attributes.insert("RedrivePolicy".into(), serde_json::json!(serde_json::json!({
                            "deadLetterTargetArn": "arn:aws:sqs:ap-northeast-1:123456789012:dead.fifo",
                            "maxReceiveCount": if high { 1000 } else { 1 },
                        }).to_string()));
                        attributes.insert("RedriveAllowPolicy".into(), serde_json::json!(serde_json::json!({
                            "redrivePermission": "byQueue",
                            "sourceQueueArns": ["arn:aws:sqs:ap-northeast-1:123456789012:source.fifo"],
                        }).to_string()));
                    }
                    SqsRoundTripCase::RedriveStringCount => {
                        attributes.insert(
                            "RedrivePolicy".to_string(),
                            serde_json::json!(
                                r#"{"deadLetterTargetArn":"arn:aws:sqs:ap-northeast-1:123456789012:dead","maxReceiveCount":"5"}"#
                            ),
                        );
                    }
                    SqsRoundTripCase::KmsAlias => {
                        attributes.insert(
                            "KmsMasterKeyId".to_string(),
                            serde_json::json!("alias/aws/sqs"),
                        );
                        attributes.insert(
                            "KmsDataKeyReusePeriodSeconds".to_string(),
                            serde_json::json!("300"),
                        );
                    }
                }
                MockResponse::json(
                    200,
                    serde_json::json!({"Attributes": attributes}).to_string(),
                )
            }
            "AmazonSQS.ListQueueTags" => MockResponse::json(200, r#"{"Tags":{}}"#),
            target => panic!("unexpected SQS operation {target}"),
        };
        Box::pin(async move { response })
    }
}

#[tokio::test]
async fn log_group_false_deletion_protection_round_trips() {
    let provider = provider_from_service(LogGroupService).await;
    let mut desired = Resource::with_provider("aws", "logs.LogGroup", "roundtrip", None);
    desired.set_attr("log_group_name", string(LOG_GROUP_NAME));
    desired.set_attr("deletion_protection_enabled", bool_value(false));
    desired.set_attr("tags", empty_map());

    let current = provider
        .read(
            &desired.id,
            &applied_identifier(LOG_GROUP_NAME),
            ReadRequest,
        )
        .await
        .expect("read log group")
        .into_state();

    carina_core::assert_differ_eq!(
        current.attributes.get("deletion_protection_enabled"),
        Some(&bool_value(false).to_snapshot())
    );
    carina_core::assert_differ_eq!(
        current.attributes.get("tags"),
        Some(&empty_map().to_snapshot())
    );
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn log_group_tag_side_read_failure_names_required_permission() {
    let provider = provider_from_service(LogGroupTagsDeniedService).await;
    let resource: Resource = Resource::with_provider("aws", "logs.LogGroup", "roundtrip", None);
    let id = resource.id;

    let error = provider
        .read(&id, &applied_identifier(LOG_GROUP_NAME), ReadRequest)
        .await
        .expect_err("a denied ListTagsLogGroup call must fail the managed read");
    let message =
        carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error)
            .to_string();
    assert!(message.contains("ListTagsLogGroup"), "{message}");
    assert!(message.contains("logs:ListTagsLogGroup"), "{message}");
}

#[tokio::test]
async fn unrelated_log_group_update_preserves_omitted_deletion_protection() {
    let provider = provider_from_service(ProtectedLogGroupUpdateService).await;
    let resource: Resource = Resource::with_provider("aws", "logs.LogGroup", "roundtrip", None);
    let id = resource.id;
    let from = test_existing_state(
        id.clone(),
        HashMap::from([
            ("log_group_name".to_string(), string(LOG_GROUP_NAME)),
            ("deletion_protection_enabled".to_string(), bool_value(true)),
            ("tags".to_string(), empty_map()),
        ]),
    )
    .with_identifier(LOG_GROUP_NAME);
    let mut desired = Resource::from_id(id.clone());
    desired.set_attr("log_group_name", string(LOG_GROUP_NAME));
    desired.set_attr(
        "tags",
        Value::Concrete(ConcreteValue::Map(IndexMap::from([(
            "purpose".to_string(),
            string("roundtrip"),
        )]))),
    );
    let request = update_request_for_test(desired, from, &["tags".to_string()]).await;

    let state = carina_core::executor::dispatch_update(
        &carina_core::test_utils::provider_text::boundary_with_components(
            Box::new(Arc::clone(&provider)),
            Box::new(AwsNormalizer),
            &schema_registry(),
        ),
        update_permit_for_test(applied_identifier(LOG_GROUP_NAME), request),
    )
    .await
    .expect("update tags without changing deletion protection")
    .into_state_for_writeback();

    carina_core::assert_differ_eq!(
        state.attributes.get("deletion_protection_enabled"),
        Some(&bool_value(true).to_snapshot())
    );
}

#[tokio::test]
async fn acm_apex_only_san_normalization_read_round_trip_has_no_diff() {
    let provider = provider_from_service(AcmService {
        key_algorithm: "RSA_2048",
        subject_alternative_names: &["example.com"],
    })
    .await;
    for name in ["example.com", "EXAMPLE.COM"] {
        let mut desired = Resource::with_provider("aws", "acm.Certificate", "apex-only", None);
        desired.set_attr("domain_name", string("example.com"));
        desired.set_attr("subject_alternative_names", list(&[name]));
        let desired = normalize_desired_for_test(desired).await;
        assert!(desired.get_attr("subject_alternative_names").is_none());

        let current = provider
            .read(
                &desired.id,
                &applied_identifier(CERTIFICATE_ARN),
                ReadRequest,
            )
            .await
            .expect("read apex-only certificate from the scripted transport")
            .into_state();
        carina_core::assert_differ_eq!(
            current.attributes.get("subject_alternative_names"),
            Some(&list(&[]).to_snapshot())
        );
        assert_no_diff(desired, current);
    }
}

#[tokio::test]
async fn certificate_options_validation_method_create_read_diff_round_trip() {
    let provider = provider_from_service(AcmService {
        key_algorithm: "POST_QUANTUM_2048",
        subject_alternative_names: &["www.example.com", "example.com"],
    })
    .await;
    let mut desired = Resource::with_provider("aws", "acm.Certificate", "roundtrip", None);
    desired.set_attr("domain_name", string("example.com"));
    desired.set_attr("subject_alternative_names", list(&["www.example.com"]));
    desired.set_attr(
        "options",
        Value::Concrete(ConcreteValue::Map(IndexMap::from([(
            "validation_method".to_string(),
            string("DNS"),
        )]))),
    );
    desired.set_attr("tags", empty_map());

    let current = create_round_trip_state(&provider, &desired).await;

    carina_core::assert_differ_eq!(
        current.attributes.get("subject_alternative_names"),
        Some(&list(&["www.example.com"]).to_snapshot())
    );
    carina_core::assert_differ_eq!(
        current.attributes.get("key_algorithm"),
        Some(&string("POST_QUANTUM_2048").to_snapshot()),
        "AWS values newer than the pinned closed enum must survive refresh"
    );
    let Some(Value::Concrete(ConcreteValue::Map(options))) = current.attributes.get("options")
    else {
        panic!("expected ACM options read state");
    };
    assert_api_text(
        options.get("certificate_transparency_logging_preference"),
        "ENABLED",
    );
    assert_api_text(options.get("export"), "DISABLED");
    assert!(!options.contains_key("validation_method"));
    carina_core::assert_differ_eq!(
        current.attributes.get("tags"),
        Some(&empty_map().to_snapshot())
    );
    assert_no_diff_with_nested_write_only(desired, current, &["options"]).await;
}

// carina-test-004, ap-northeast-1, 2026-11-04: DescribeCertificate uses
// RSA-2048 / EC-prime256v1 although RequestCertificate uses underscores.
#[tokio::test]
async fn acm_hyphenated_key_algorithm_read_round_trip_has_no_diff() {
    for (read, canonical, alias) in [
        ("RSA-2048", "RSA_2048", "rsa_2048"),
        ("EC-prime256v1", "EC_prime256v1", "ec_prime256v1"),
        ("EC-secp384r1", "EC_secp384r1", "ec_secp384r1"),
        ("RSA_2048", "RSA_2048", "rsa_2048"),
        ("EC_prime256v1", "EC_prime256v1", "ec_prime256v1"),
        ("EC_secp384r1", "EC_secp384r1", "ec_secp384r1"),
    ] {
        let provider = provider_from_service(AcmService {
            key_algorithm: read,
            subject_alternative_names: &["www.example.com", "example.com"],
        })
        .await;
        let mut desired = Resource::with_provider("aws", "acm.Certificate", "algorithm", None);
        desired.set_attr("domain_name", string("example.com"));
        desired.set_attr("subject_alternative_names", list(&["www.example.com"]));
        desired.set_attr(
            "key_algorithm",
            Value::Concrete(ConcreteValue::enum_identifier(format!(
                "aws.acm.Certificate.KeyAlgorithm.{alias}"
            ))),
        );
        desired.set_attr(
            "options",
            Value::Concrete(ConcreteValue::Map(IndexMap::from([
                (
                    "certificate_transparency_logging_preference".into(),
                    string("ENABLED"),
                ),
                ("export".into(), string("DISABLED")),
            ]))),
        );
        desired.set_attr("tags", empty_map());
        carina_core::value::canonicalize_resources_with_schemas(
            std::slice::from_mut(&mut desired),
            &schema_registry(),
        )
        .expect("canonicalize authored key algorithm");
        let current = provider
            .read(
                &desired.id,
                &applied_identifier(CERTIFICATE_ARN),
                ReadRequest,
            )
            .await
            .expect("describe certificate")
            .into_state();

        // Guard the create-only field against replacement or phantom diffs.
        assert_no_diff(desired.clone(), current.clone());
        carina_core::assert_differ_eq!(
            current.attributes.get("key_algorithm"),
            desired
                .get_attr("key_algorithm")
                .map(Value::to_snapshot)
                .as_ref(),
            "read spelling {read}"
        );
        assert_api_text(current.attributes.get("key_algorithm"), canonical);
    }
}

#[tokio::test(start_paused = true)]
async fn account_write_only_create_inputs_and_import_read_round_trip() {
    let provider = provider_from_service(OrganizationsAccountService).await;
    let mut desired = Resource::with_provider("aws", "organizations.Account", "member", None);
    desired.set_attr("account_name", string("member"));
    desired.set_attr("email", string("member@example.com"));
    desired.set_attr("role_name", string("OrganizationAccountAccessRole"));
    desired.set_attr("iam_user_access_to_billing", string("ALLOW"));
    desired.set_attr("tags", empty_map());
    let id = desired.id.clone();

    let created = create_state_for_test(
        &provider,
        create_transport_request_for_test(desired.clone()).await,
    )
    .await
    .expect("create and read back Organizations account");
    assert!(!created.attributes.contains_key("role_name"));
    assert!(
        !created
            .attributes
            .contains_key("iam_user_access_to_billing")
    );
    assert_no_diff(desired.clone(), created);

    let imported = provider
        .read(&id, &applied_identifier("123456789012"), ReadRequest)
        .await
        .expect("read imported Organizations account")
        .into_state();
    carina_core::assert_differ_eq!(
        imported.attributes.get("account_name"),
        Some(&string("member").to_snapshot())
    );
    carina_core::assert_differ_eq!(
        imported.attributes.get("email"),
        Some(&string("member@example.com").to_snapshot())
    );
    assert!(!imported.attributes.contains_key("role_name"));
    assert!(
        !imported
            .attributes
            .contains_key("iam_user_access_to_billing")
    );
    assert_no_diff(desired, imported);
}

#[test]
fn served_account_schema_updates_name_but_not_email_in_place() {
    let schema = carina_provider_aws::schemas::all_schemas()
        .into_iter()
        .find(|schema| schema.parts().resource_type == "organizations.Account")
        .expect("served Organizations account schema");

    assert!(
        !schema
            .effective_attribute("account_name")
            .expect("account_name attribute")
            .is_create_only(),
        "account_name must not force account replacement"
    );
    assert!(
        schema
            .effective_attribute("email")
            .expect("email attribute")
            .is_create_only(),
        "email changes still require replacement"
    );
}

#[tokio::test]
async fn account_name_change_plans_an_update_instead_of_replacement() {
    let provider = provider_from_service(OrganizationsAccountService).await;
    let mut providers = carina_core::provider::ProviderRouter::new();
    providers.add_provider(
        "aws".to_string(),
        carina_core::test_utils::provider_text::initialized(Box::new(provider)),
    );
    let schemas = schema_registry();
    let desired = organizations_account_resource("desired-name");
    let current = organizations_account_state(&desired, "renamed-outside-carina");
    let current_states = into_plan_input_current_map(
        HashMap::from([(desired.id.clone(), Current::from_state(current))]),
        &schemas,
        std::slice::from_ref(&desired),
    );
    let managed = [ResolvedResource::new(
        desired.into_resolved_dependency_phase_for_test(),
    )];
    let orphans = Orphans::new();
    let saved = RawSavedAttrs::default().lift(&schemas);

    let plan = create_plan(
        &managed,
        &[],
        &providers,
        PlanPriorStates::new(&current_states, &orphans),
        &HashMap::new(),
        &schemas,
        &saved,
        &HashMap::new(),
        &[],
        &carina_core::references::prepare_empty_for_tests(),
    )
    .expect("plan Organizations account rename");

    assert!(
        matches!(
            plan.effects(),
            [Effect::Update {
                changed_attributes,
                ..
            }] if changed_attributes == &["account_name".to_string()]
        ),
        "account rename must be one in-place update, got {:?}",
        plan.effects()
    );
}

#[tokio::test]
async fn account_name_update_sends_put_account_name_and_read_converges() {
    let (provider, observed) = provider_with_account_rename(
        "old-name",
        ORGANIZATIONS_MANAGEMENT_ACCOUNT_ID,
        AccountRenameMode::Success,
    )
    .await;
    let desired = organizations_account_resource("new-name");
    let current = organizations_account_state(&desired, "old-name");
    let request =
        update_request_for_test(desired.clone(), current, &["account_name".to_string()]).await;

    let updated = carina_core::executor::dispatch_update(
        &carina_core::test_utils::provider_text::boundary_with_components(
            Box::new(Arc::clone(&provider)),
            Box::new(AwsNormalizer),
            &schema_registry(),
        ),
        update_permit_for_test(applied_identifier(ORGANIZATIONS_ACCOUNT_ID), request),
    )
    .await
    .expect("rename Organizations account")
    .into_state_for_writeback();

    assert_eq!(
        observed.lock().expect("account rename state lock").calls,
        vec![PutAccountNameCall {
            account_id: Some(ORGANIZATIONS_ACCOUNT_ID.to_string()),
            account_name: "new-name".to_string(),
        }]
    );
    carina_core::assert_differ_eq!(
        updated.attributes.get("account_name"),
        Some(&string("new-name").to_snapshot())
    );
    assert_no_diff(desired, updated);
}

#[tokio::test]
async fn management_account_rename_omits_account_id() {
    let (provider, observed) = provider_with_account_rename(
        "old-name",
        ORGANIZATIONS_ACCOUNT_ID,
        AccountRenameMode::Success,
    )
    .await;
    let desired = organizations_account_resource("new-name");
    let current = organizations_account_state(&desired, "old-name");
    let request =
        update_request_for_test(desired.clone(), current, &["account_name".to_string()]).await;

    let updated = carina_core::executor::dispatch_update(
        &carina_core::test_utils::provider_text::boundary_with_components(
            Box::new(Arc::clone(&provider)),
            Box::new(AwsNormalizer),
            &schema_registry(),
        ),
        update_permit_for_test(applied_identifier(ORGANIZATIONS_ACCOUNT_ID), request),
    )
    .await
    .expect("rename Organizations management account")
    .into_state_for_writeback();

    assert_eq!(
        observed.lock().expect("account rename state lock").calls,
        vec![PutAccountNameCall {
            account_id: None,
            account_name: "new-name".to_string(),
        }]
    );
    assert_no_diff(desired, updated);
}

#[tokio::test]
async fn unchanged_account_name_sends_no_put_account_name() {
    let (provider, observed) = provider_with_account_rename(
        "same-name",
        ORGANIZATIONS_MANAGEMENT_ACCOUNT_ID,
        AccountRenameMode::Success,
    )
    .await;
    let desired = organizations_account_resource("same-name");
    let current = organizations_account_state(&desired, "same-name");
    let request =
        update_request_for_test(desired.clone(), current, &["account_name".to_string()]).await;

    carina_core::executor::dispatch_update(
        &carina_core::test_utils::provider_text::boundary_with_components(
            Box::new(Arc::clone(&provider)),
            Box::new(AwsNormalizer),
            &schema_registry(),
        ),
        update_permit_for_test(applied_identifier(ORGANIZATIONS_ACCOUNT_ID), request),
    )
    .await
    .expect("unchanged account name update");

    assert!(
        observed
            .lock()
            .expect("account rename state lock")
            .calls
            .is_empty(),
        "an unchanged account name must not call PutAccountName"
    );
}

#[tokio::test]
async fn account_name_and_tags_update_in_order_and_read_converges() {
    let (provider, observed) = provider_with_account_rename(
        "old-name",
        ORGANIZATIONS_MANAGEMENT_ACCOUNT_ID,
        AccountRenameMode::Success,
    )
    .await;
    let desired = organizations_account_resource_with_tags(
        "new-name",
        IndexMap::from([("environment".to_string(), string("production"))]),
    );
    let current = organizations_account_state(&desired, "old-name");
    let request = update_request_for_test(
        desired.clone(),
        current,
        &["account_name".to_string(), "tags".to_string()],
    )
    .await;

    let updated = carina_core::executor::dispatch_update(
        &carina_core::test_utils::provider_text::boundary_with_components(
            Box::new(Arc::clone(&provider)),
            Box::new(AwsNormalizer),
            &schema_registry(),
        ),
        update_permit_for_test(applied_identifier(ORGANIZATIONS_ACCOUNT_ID), request),
    )
    .await
    .expect("rename and tag Organizations account")
    .into_state_for_writeback();

    let state = observed.lock().expect("account rename state lock");
    assert_eq!(state.operations, vec!["PutAccountName", "TagResource"]);
    assert_eq!(
        state.calls,
        vec![PutAccountNameCall {
            account_id: Some(ORGANIZATIONS_ACCOUNT_ID.to_string()),
            account_name: "new-name".to_string(),
        }]
    );
    drop(state);
    assert_no_diff(desired, updated);
}

#[tokio::test]
async fn account_name_access_denied_error_names_required_setup() {
    let (provider, _observed) = provider_with_account_rename(
        "old-name",
        ORGANIZATIONS_MANAGEMENT_ACCOUNT_ID,
        AccountRenameMode::AccessDenied,
    )
    .await;
    let desired = organizations_account_resource("new-name");
    let current = organizations_account_state(&desired, "old-name");
    let request =
        update_request_for_test(desired.clone(), current, &["account_name".to_string()]).await;

    let error = carina_core::executor::dispatch_update(
        &carina_core::test_utils::provider_text::boundary_with_components(
            Box::new(Arc::clone(&provider)),
            Box::new(AwsNormalizer),
            &schema_registry(),
        ),
        update_permit_for_test(applied_identifier(ORGANIZATIONS_ACCOUNT_ID), request),
    )
    .await
    .expect_err("AccessDenied must fail account rename");
    let message = error.to_string();
    assert!(message.contains("missing IAM permission"), "{message}");
    assert!(message.contains("account:PutAccountName"), "{message}");
    assert!(
        message.contains("Account Management trusted access is not enabled"),
        "{message}"
    );
    assert!(
        message.contains(
            "aws organizations enable-aws-service-access --service-principal account.amazonaws.com"
        ),
        "{message}"
    );
}

#[tokio::test]
async fn account_name_non_access_denied_error_has_no_setup_hint() {
    let (provider, _observed) = provider_with_account_rename(
        "old-name",
        ORGANIZATIONS_MANAGEMENT_ACCOUNT_ID,
        AccountRenameMode::OtherError,
    )
    .await;
    let desired = organizations_account_resource("new-name");
    let current = organizations_account_state(&desired, "old-name");
    let request =
        update_request_for_test(desired.clone(), current, &["account_name".to_string()]).await;

    let error = carina_core::executor::dispatch_update(
        &carina_core::test_utils::provider_text::boundary_with_components(
            Box::new(Arc::clone(&provider)),
            Box::new(AwsNormalizer),
            &schema_registry(),
        ),
        update_permit_for_test(applied_identifier(ORGANIZATIONS_ACCOUNT_ID), request),
    )
    .await
    .expect_err("non-AccessDenied must fail account rename");
    let message = error.to_string();
    assert!(message.contains("Failed to rename account"), "{message}");
    assert!(!message.contains("account:PutAccountName"), "{message}");
    assert!(
        !message.contains(
            "aws organizations enable-aws-service-access --service-principal account.amazonaws.com"
        ),
        "{message}"
    );
}

#[tokio::test]
async fn vpc_ipam_pool_and_netmask_round_trip() {
    let provider = provider_from_service(Ec2RoundTripService(Ec2RoundTripCase::VpcIpam)).await;
    let mut desired = Resource::with_provider("aws", "ec2.Vpc", "ipam", None);
    desired.set_attr("ipv4_ipam_pool_id", string("ipam-pool-0123456789abcdef0"));
    desired.set_attr(
        "ipv4_netmask_length",
        Value::Concrete(ConcreteValue::Int(16)),
    );
    desired.set_attr("tags", empty_map());

    let current = create_round_trip_state(&provider, &desired).await;
    carina_core::assert_differ_eq!(
        current.attributes.get("ipv4_netmask_length"),
        Some(&Value::Concrete(ConcreteValue::Int(16)))
    );
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn subnet_ipam_and_associated_ipv6_cidr_round_trip() {
    let provider =
        provider_from_service(Ec2RoundTripService(Ec2RoundTripCase::SubnetIpamIpv6)).await;
    let mut desired = Resource::with_provider("aws", "ec2.Subnet", "ipam", None);
    desired.set_attr("vpc_id", string(VPC_ID));
    desired.set_attr("ipv4_ipam_pool_id", string("ipam-pool-0123456789abcdef0"));
    desired.set_attr(
        "ipv4_netmask_length",
        Value::Concrete(ConcreteValue::Int(24)),
    );
    desired.set_attr("ipv6_cidr_block", string("2001:0DB8:0:0:0:0:0:0/64"));
    desired.set_attr("tags", empty_map());
    let desired = normalize_desired_for_test(desired).await;
    carina_core::assert_differ_eq!(
        desired.get_attr("ipv6_cidr_block"),
        Some(&string("2001:db8::/64"))
    );

    let current = create_round_trip_state(&provider, &desired).await;
    carina_core::assert_differ_eq!(
        current.attributes.get("ipv6_cidr_block"),
        Some(&string("2001:db8::/64").to_snapshot())
    );
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn eip_requested_address_round_trip() {
    let provider = provider_from_service(Ec2RoundTripService(Ec2RoundTripCase::EipAddress)).await;
    let mut desired = Resource::with_provider("aws", "ec2.Eip", "address", None);
    desired.set_attr("address", string("198.51.100.42"));
    desired.set_attr("domain", string("vpc"));
    desired.set_attr("tags", empty_map());

    let current = create_round_trip_state(&provider, &desired).await;
    carina_core::assert_differ_eq!(
        current.attributes.get("public_ip"),
        Some(&string("198.51.100.42").to_snapshot())
    );
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn detached_internet_gateway_read_omits_vpc_id() {
    let provider = provider_from_service(Ec2RoundTripService(
        Ec2RoundTripCase::DetachedInternetGateway,
    ))
    .await;
    let resource: Resource =
        Resource::with_provider("aws", "ec2.InternetGateway", "detached", None);
    let id = resource.id;

    let outcome = provider
        .read(&id, &applied_identifier(INTERNET_GATEWAY_ID), ReadRequest)
        .await
        .expect("a detached internet gateway is a valid readable state");
    let current = outcome.into_state();

    assert!(current.exists);
    assert!(!current.attributes.contains_key("vpc_id"));
}

#[tokio::test(start_paused = true)]
async fn regional_nat_private_address_and_az_addresses_round_trip() {
    let provider = provider_from_service(Ec2RoundTripService(Ec2RoundTripCase::NatRegional)).await;
    let mut desired = Resource::with_provider("aws", "ec2.NatGateway", "regional", None);
    desired.set_attr("availability_mode", string("regional"));
    desired.set_attr("connectivity_type", string("private"));
    desired.set_attr("vpc_id", string(VPC_ID));
    desired.set_attr("private_ip_address", string("10.42.0.5"));
    desired.set_attr(
        "availability_zone_addresses",
        Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
            ConcreteValue::Map(IndexMap::from([
                ("allocation_ids".to_string(), list(&[EIP_ALLOCATION_ID])),
                ("availability_zone".to_string(), string("ap-northeast-1a")),
            ])),
        )])),
    );
    desired.set_attr("tags", empty_map());

    let current = create_round_trip_state(&provider, &desired).await;
    assert!(!current.attributes.contains_key("subnet_id"));
    carina_core::assert_differ_eq!(
        current.attributes.get("private_ip_address"),
        Some(&string("10.42.0.5").to_snapshot())
    );
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn security_group_source_owner_round_trip() {
    let provider =
        provider_from_service(Ec2RoundTripService(Ec2RoundTripCase::SecurityGroupIngress)).await;
    let mut desired =
        Resource::with_provider("aws", "ec2.SecurityGroupIngress", "source-owner", None);
    desired.set_attr("group_id", string(SECURITY_GROUP_ID));
    desired.set_attr("ip_protocol", string("tcp"));
    desired.set_attr("from_port", Value::Concrete(ConcreteValue::Int(443)));
    desired.set_attr("to_port", Value::Concrete(ConcreteValue::Int(443)));
    desired.set_attr("source_security_group_id", string(SOURCE_SECURITY_GROUP_ID));
    desired.set_attr("source_security_group_owner_id", string("123456789012"));

    let current = create_round_trip_state(&provider, &desired).await;
    carina_core::assert_differ_eq!(
        current.attributes.get("source_security_group_owner_id"),
        Some(&string("123456789012").to_snapshot())
    );
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn flow_log_resource_type_round_trip() {
    let provider = provider_from_service(Ec2RoundTripService(Ec2RoundTripCase::FlowLog)).await;
    let mut desired = Resource::with_provider("aws", "ec2.FlowLog", "vpc", None);
    desired.set_attr("resource_ids", list(&[VPC_ID]));
    desired.set_attr("resource_type", string("VPC"));
    desired.set_attr("traffic_type", string("ALL"));
    desired.set_attr(
        "tag_field_specifications",
        Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
            ConcreteValue::Map(IndexMap::from([
                ("resource_type".to_string(), string("instance")),
                ("tag_keys".to_string(), list(&["Name", "Environment"])),
            ])),
        )])),
    );
    desired.set_attr("tags", empty_map());

    let current = create_round_trip_state(&provider, &desired).await;
    assert_api_text(current.attributes.get("resource_type"), "VPC");
    let Some(Value::Concrete(ConcreteValue::List(specifications))) =
        current.attributes.get("tag_field_specifications")
    else {
        panic!("expected flow-log tag field specifications");
    };
    let Some(Value::Concrete(ConcreteValue::Map(specification))) = specifications.first() else {
        panic!("expected one flow-log tag field specification");
    };
    assert_api_text(specification.get("resource_type"), "instance");
    carina_core::assert_differ_eq!(
        specification.get("tag_keys"),
        Some(&list(&["Name", "Environment"]).to_snapshot())
    );
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn vpc_endpoint_new_create_attributes_round_trip() {
    let provider = provider_from_service(Ec2RoundTripService(Ec2RoundTripCase::VpcEndpoint)).await;
    let mut desired = Resource::with_provider("aws", "ec2.VpcEndpoint", "resource", None);
    desired.set_attr("vpc_id", string(VPC_ID));
    desired.set_attr(
        "service_name",
        string("com.amazonaws.vpce.ap-northeast-1.vpce-svc-0123456789abcdef0"),
    );
    desired.set_attr("vpc_endpoint_type", string("Resource"));
    desired.set_attr(
        "resource_configuration_arn",
        string(
            "arn:aws:vpc-lattice:ap-northeast-1:123456789012:resourceconfiguration/rcfg-0123456789abcdef0",
        ),
    );
    desired.set_attr(
        "service_network_arn",
        string(
            "arn:aws:vpc-lattice:ap-northeast-1:123456789012:servicenetwork/sn-0123456789abcdef0",
        ),
    );
    desired.set_attr("service_region", string(REGION));
    desired.set_attr("tags", empty_map());

    let current = create_round_trip_state(&provider, &desired).await;
    carina_core::assert_differ_eq!(
        current.attributes.get("resource_configuration_arn"),
        desired
            .get_attr("resource_configuration_arn")
            .map(Value::to_snapshot)
            .as_ref()
    );
    carina_core::assert_differ_eq!(
        current.attributes.get("service_network_arn"),
        desired
            .get_attr("service_network_arn")
            .map(Value::to_snapshot)
            .as_ref()
    );
    assert_api_text(current.attributes.get("service_region"), REGION);
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn standard_queue_false_fifo_flags_are_not_sent_and_round_trip() {
    let provider = provider_from_service(SqsService).await;
    let mut desired = Resource::with_provider("aws", "sqs.Queue", "roundtrip", None);
    desired.set_attr("queue_name", string(QUEUE_NAME));
    desired.set_attr("fifo_queue", bool_value(false));
    desired.set_attr("content_based_deduplication", bool_value(false));
    desired.set_attr("tags", empty_map());
    let request = create_request_for_test(desired.clone()).await;

    let current = create_state_for_test(&provider, request)
        .await
        .expect("create standard queue");

    carina_core::assert_differ_eq!(
        current.attributes.get("fifo_queue"),
        Some(&bool_value(false).to_snapshot())
    );
    carina_core::assert_differ_eq!(
        current.attributes.get("content_based_deduplication"),
        Some(&bool_value(false).to_snapshot())
    );
    carina_core::assert_differ_eq!(
        current.attributes.get("tags"),
        Some(&empty_map().to_snapshot())
    );
    assert!(
        !current
            .attributes
            .contains_key("kms_data_key_reuse_period_seconds"),
        "GetQueueAttributes(All) omits the reuse period when no KMS key is configured"
    );
    for optional_attribute in [
        "sqs_managed_sse_enabled",
        "approximate_number_of_messages",
        "approximate_number_of_messages_delayed",
        "approximate_number_of_messages_not_visible",
    ] {
        assert!(
            !current.attributes.contains_key(optional_attribute),
            "GetQueueAttributes(All) may legitimately omit {optional_attribute}"
        );
    }
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn fifo_queue_aws_defaults_round_trip_without_becoming_desired() {
    let provider = provider_from_service(SqsRoundTripService(SqsRoundTripCase::FifoDefaults)).await;
    let mut desired = Resource::with_provider("aws", "sqs.Queue", "fifo", None);
    desired.set_attr("queue_name", string(FIFO_QUEUE_NAME));
    desired.set_attr("fifo_queue", bool_value(true));
    desired.set_attr("content_based_deduplication", bool_value(true));
    desired.set_attr("tags", empty_map());
    let request = create_request_for_test(desired.clone()).await;
    let current = create_state_for_test(&provider, request)
        .await
        .expect("create FIFO queue");

    carina_core::assert_differ_eq!(
        current.attributes.get("fifo_queue"),
        Some(&bool_value(true).to_snapshot())
    );
    carina_core::assert_differ_eq!(
        current.attributes.get("content_based_deduplication"),
        Some(&bool_value(true).to_snapshot())
    );
    assert_api_text(current.attributes.get("deduplication_scope"), "queue");
    assert_api_text(current.attributes.get("fifo_throughput_limit"), "perQueue");
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn redrive_numeric_string_count_round_trips_as_an_integer() {
    let provider =
        provider_from_service(SqsRoundTripService(SqsRoundTripCase::RedriveStringCount)).await;
    let mut desired = Resource::with_provider("aws", "sqs.Queue", "redrive", None);
    desired.set_attr("queue_name", string(QUEUE_NAME));
    desired.set_attr(
        "redrive_policy",
        Value::Concrete(ConcreteValue::Map(IndexMap::from([
            (
                "dead_letter_target_arn".to_string(),
                string("arn:aws:sqs:ap-northeast-1:123456789012:dead"),
            ),
            (
                "max_receive_count".to_string(),
                Value::Concrete(ConcreteValue::Int(5)),
            ),
        ]))),
    );
    desired.set_attr("tags", empty_map());
    let request = create_request_for_test(desired.clone()).await;
    let current = create_state_for_test(&provider, request)
        .await
        .expect("create redrive queue");

    carina_core::assert_differ_eq!(
        current.attributes.get("redrive_policy"),
        desired
            .get_attr("redrive_policy")
            .map(Value::to_snapshot)
            .as_ref()
    );
    assert_no_diff(desired, current);
}

fn sqs_numeric_settings() -> [(&'static str, i64, i64); 6] {
    [
        ("VisibilityTimeout", 0, 43200),
        ("MessageRetentionPeriod", 60, 1209600),
        ("DelaySeconds", 0, 900),
        ("MaximumMessageSize", 1024, 1048576),
        ("ReceiveMessageWaitTimeSeconds", 0, 20),
        ("KmsDataKeyReusePeriodSeconds", 60, 86400),
    ]
}

#[tokio::test]
async fn sqs_typed_settings_preserve_enum_wire_spellings_and_decimal_string_packing() {
    for (scope_dsl, scope, throughput_dsl, throughput, high) in [
        (
            "message_group",
            "messageGroup",
            "per_message_group_id",
            "perMessageGroupId",
            true,
        ),
        ("queue", "queue", "per_queue", "perQueue", false),
        (
            "message_group",
            "messageGroup",
            "per_queue",
            "perQueue",
            true,
        ),
    ] {
        let provider =
            provider_from_service(SqsRoundTripService(SqsRoundTripCase::TypedSettings {
                scope,
                throughput,
                high,
            }))
            .await;
        let mut desired = Resource::with_provider("aws", "sqs.Queue", "typed", None);
        desired.set_attr("queue_name", string(FIFO_QUEUE_NAME));
        desired.set_attr("fifo_queue", bool_value(true));
        desired.set_attr(
            "deduplication_scope",
            Value::Concrete(ConcreteValue::enum_identifier(format!(
                "aws.sqs.Queue.DeduplicationScope.{scope_dsl}"
            ))),
        );
        desired.set_attr(
            "fifo_throughput_limit",
            Value::Concrete(ConcreteValue::enum_identifier(format!(
                "aws.sqs.Queue.FifoThroughputLimit.{throughput_dsl}"
            ))),
        );
        desired.set_attr("kms_master_key_id", string("alias/aws/sqs"));
        for (name, low, high_value) in sqs_numeric_settings() {
            let field = match name {
                "VisibilityTimeout" => "visibility_timeout",
                "MessageRetentionPeriod" => "message_retention_period",
                "DelaySeconds" => "delay_seconds",
                "MaximumMessageSize" => "maximum_message_size",
                "ReceiveMessageWaitTimeSeconds" => "receive_message_wait_time_seconds",
                "KmsDataKeyReusePeriodSeconds" => "kms_data_key_reuse_period_seconds",
                _ => unreachable!(),
            };
            desired.set_attr(
                field,
                Value::Concrete(ConcreteValue::Int(if high { high_value } else { low })),
            );
        }
        desired.set_attr(
            "redrive_policy",
            Value::Concrete(ConcreteValue::Map(IndexMap::from([
                (
                    "dead_letter_target_arn".into(),
                    string("arn:aws:sqs:ap-northeast-1:123456789012:dead.fifo"),
                ),
                (
                    "max_receive_count".into(),
                    Value::Concrete(ConcreteValue::Int(if high { 1000 } else { 1 })),
                ),
            ]))),
        );
        desired.set_attr(
            "redrive_allow_policy",
            Value::Concrete(ConcreteValue::Map(IndexMap::from([
                (
                    "redrive_permission".into(),
                    Value::Concrete(ConcreteValue::enum_identifier(
                        "aws.sqs.Queue.RedriveAllowPolicy.RedrivePermission.by_queue",
                    )),
                ),
                (
                    "source_queue_arns".into(),
                    list(&["arn:aws:sqs:ap-northeast-1:123456789012:source.fifo"]),
                ),
            ]))),
        );
        desired.set_attr("tags", empty_map());
        carina_core::value::canonicalize_resources_with_schemas(
            std::slice::from_mut(&mut desired),
            &schema_registry(),
        )
        .expect("canonicalize authored SQS enum identifiers");
        let request = create_request_for_test(desired.clone()).await;
        let current = create_state_for_test(&provider, request)
            .await
            .expect("create queue with typed settings");
        for (field, api) in [
            ("deduplication_scope", scope),
            ("fifo_throughput_limit", throughput),
        ] {
            assert!(
                matches!(current.attributes.get(field), Some(Value::Concrete(ConcreteValue::CanonicalEnum(value))) if value.api_value() == api),
                "{field} must read back as a canonical enum"
            );
        }
        assert_no_diff(desired, current);
    }
}

#[tokio::test]
async fn kms_alias_round_trips_without_arn_rewriting() {
    let provider = provider_from_service(SqsRoundTripService(SqsRoundTripCase::KmsAlias)).await;
    let mut desired = Resource::with_provider("aws", "sqs.Queue", "kms", None);
    desired.set_attr("queue_name", string(QUEUE_NAME));
    desired.set_attr("kms_master_key_id", string("alias/aws/sqs"));
    desired.set_attr("tags", empty_map());
    let request = create_request_for_test(desired.clone()).await;
    let current = create_state_for_test(&provider, request)
        .await
        .expect("create KMS-encrypted queue");

    carina_core::assert_differ_eq!(
        current.attributes.get("kms_master_key_id"),
        Some(&string("alias/aws/sqs").to_snapshot())
    );
    assert_no_diff(desired, current);
}

#[tokio::test]
async fn queue_tag_side_read_failure_names_required_permission() {
    let provider = provider_from_service(SqsTagsDeniedService).await;
    let resource: Resource = Resource::with_provider("aws", "sqs.Queue", "roundtrip", None);
    let id = resource.id;

    let error = provider
        .read(&id, &applied_identifier(QUEUE_URL), ReadRequest)
        .await
        .expect_err("a denied ListQueueTags call must fail the managed read");
    let message =
        carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error)
            .to_string();
    assert!(message.contains("ListQueueTags"), "{message}");
    assert!(message.contains("sqs:ListQueueTags"), "{message}");
}

#[tokio::test]
async fn queue_kms_reuse_period_without_master_key_is_rejected_during_normalization() {
    let mut desired = Resource::with_provider("aws", "sqs.Queue", "invalid-kms", None);
    desired.set_attr("queue_name", string(QUEUE_NAME));
    desired.set_attr(
        "kms_data_key_reuse_period_seconds",
        Value::Concrete(ConcreteValue::Int(300)),
    );
    let mut resources = vec![desired.clone().into()];

    let error = AwsNormalizer
        .normalize_desired(&mut resources)
        .await
        .expect_err("a truly absent KMS key must be rejected during v13 normalization");
    let message =
        carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error)
            .to_string();
    assert!(
        message.contains("kms_data_key_reuse_period_seconds"),
        "{message}"
    );
    assert!(message.contains("kms_master_key_id"), "{message}");
}

#[tokio::test]
async fn replication_omitted_delete_marker_default_has_no_diff() {
    let provider = provider_with_replication_bucket().await;
    let rule = Value::Concrete(ConcreteValue::Map(IndexMap::from([
        ("id".to_string(), string("replicate-all")),
        (
            "status".to_string(),
            Value::Concrete(ConcreteValue::enum_identifier(
                "aws.s3.BucketReplicationConfiguration.ReplicationRule.Status.enabled",
            )),
        ),
        (
            "destination".to_string(),
            Value::Concrete(ConcreteValue::Map(IndexMap::from([(
                "bucket".to_string(),
                string("arn:aws:s3:::destination"),
            )]))),
        ),
    ])));
    let mut desired = Resource::with_provider(
        "aws",
        "s3.BucketReplicationConfiguration",
        "roundtrip",
        None,
    );
    desired.set_attr("bucket", string(REPLICATION_BUCKET));
    desired.set_attr("role", string("arn:aws:iam::123456789012:role/replication"));
    desired.set_attr("rules", Value::Concrete(ConcreteValue::List(vec![rule])));

    let checked_request = create_request_for_test(desired.clone()).await;
    desired.attributes = checked_request.resource().as_resource().attributes.clone();

    let Value::Concrete(ConcreteValue::List(rules)) = desired
        .get_attr("rules")
        .expect("normalized replication rules")
    else {
        panic!("rules must stay a list");
    };
    let Value::Concrete(ConcreteValue::Map(rule)) = &rules[0] else {
        panic!("rule must stay a map");
    };
    let Some(Value::Concrete(ConcreteValue::Map(delete_marker_replication))) =
        rule.get("delete_marker_replication")
    else {
        panic!("normalized rule must contain delete_marker_replication");
    };
    assert_api_text(delete_marker_replication.get("status"), "Disabled");

    let current = create_state_for_test(&provider, checked_request)
        .await
        .expect("put and read back S3 replication configuration");
    assert_no_diff(desired, current);
}
