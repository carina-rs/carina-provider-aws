//! Exercise missing-resource classification through the real SDK serializers.

use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::resource::{ConcreteValue, ResourceId, Value};

use crate::read_model::AwsReadErrorKind;
use crate::test_http::{Response, provider_with_responses, provider_with_routes};

const CERTIFICATE_ARN: &str =
    "arn:aws:acm:us-east-1:123456789012:certificate/00000000-0000-0000-0000-000000000001";
const QUEUE_URL: &str = "https://sqs.us-east-1.amazonaws.com/123456789012/test-queue";

fn id(resource_type: &str) -> ResourceId {
    ResourceId::with_provider_identity("aws", resource_type, "absent", None)
}

async fn assert_error_read(
    resource_type: &str,
    identifier: &str,
    responses: Vec<Response>,
    absent: bool,
) {
    let (provider, connector) = provider_with_responses(responses);
    let result = provider
        .read_managed(
            &id(resource_type),
            &AppliedIdentifier::new(identifier).unwrap(),
        )
        .await;
    connector.assert_finished();
    if absent {
        assert!(
            matches!(result, Ok(ReadOutcome::NotFound { .. })),
            "{resource_type}: {result:?}"
        );
    } else {
        assert!(
            matches!(&result, Err(error) if matches!(error.kind(), AwsReadErrorKind::Provider(_))),
            "{resource_type}: {result:?}"
        );
    }
}

fn s3_error(code: &str) -> String {
    format!(
        "<Error><Code>{code}</Code><Message>The specified bucket does not exist</Message></Error>"
    )
}

fn head_bucket() -> Response {
    Response::new(200, "")
        .method("HEAD")
        .header("x-amz-bucket-region", "us-east-1")
}

#[tokio::test]
async fn every_managed_s3_type_treats_no_such_bucket_as_absent() {
    // Keep this list aligned with the S3 arms of read_managed_dispatch.
    let resource_types = [
        "s3.Bucket",
        "s3.BucketPolicy",
        "s3.BucketPublicAccessBlock",
        "s3.BucketVersioning",
        "s3.BucketObjectLockConfiguration",
        "s3.BucketServerSideEncryptionConfiguration",
        "s3.BucketAcl",
        "s3.BucketOwnershipControls",
        "s3.BucketReplicationConfiguration",
        "s3.BucketLifecycleConfiguration",
        "s3.BucketWebsiteConfiguration",
        "s3.BucketCorsConfiguration",
        "s3.BucketNotificationConfiguration",
        "s3.BucketLogging",
    ];
    let identifier = AppliedIdentifier::new("missing-bucket").unwrap();
    for resource_type in resource_types {
        let (provider, connector) =
            provider_with_routes([head_bucket(), Response::new(404, s3_error("NoSuchBucket"))]);
        let result = provider.read_managed(&id(resource_type), &identifier).await;
        assert!(
            matches!(result, Ok(ReadOutcome::NotFound { .. })),
            "{resource_type}: {result:?}"
        );
        connector.assert_finished();
        let requests = connector.requests();
        assert_eq!(
            requests.len(),
            if resource_type == "s3.Bucket" { 2 } else { 1 }
        );
        assert!(requests.last().unwrap().contains("method=GET"));
    }
}

#[tokio::test]
async fn s3_missing_tag_set_keeps_the_bucket_with_empty_tags() {
    let (provider, connector) = provider_with_responses([
        head_bucket(),
        Response::new(404, s3_error("NoSuchTagSet"))
            .method("GET")
            .uri_contains("tagging"),
    ]);
    let id = id("s3.Bucket");
    let outcome = provider
        .read_managed(&id, &AppliedIdentifier::new("test-bucket").unwrap())
        .await;
    connector.assert_finished();
    let Ok(ReadOutcome::Found { state }) = outcome else {
        panic!("a missing tag set must preserve the bucket: {outcome:?}");
    };
    let attributes = crate::read_model::live_attributes(&id, state.attributes()).unwrap();
    assert!(
        matches!(attributes.get("tags"), Some(Value::Concrete(ConcreteValue::Map(tags))) if tags.is_empty())
    );
}

#[tokio::test]
async fn s3_missing_policy_keeps_the_existing_configuration_absence_semantics() {
    assert_error_read(
        "s3.BucketPolicy",
        "test-bucket",
        vec![
            Response::new(404, s3_error("NoSuchBucketPolicy"))
                .method("GET")
                .uri_contains("policy"),
        ],
        true,
    )
    .await;
}

#[tokio::test]
async fn s3_tagging_access_denied_is_an_error() {
    assert_error_read(
        "s3.Bucket",
        "test-bucket",
        vec![
            head_bucket(),
            Response::new(403, s3_error("AccessDenied"))
                .method("GET")
                .uri_contains("tagging"),
        ],
        false,
    )
    .await;
}

fn ec2_error(code: &str) -> String {
    format!(
        "<Response><Errors><Error><Code>{code}</Code><Message>scripted error</Message></Error></Errors><RequestID>test-request</RequestID></Response>"
    )
}

#[tokio::test]
async fn vpc_primary_read_does_not_classify_an_unlisted_operation_as_absent() {
    // DescribeVpcAttribute is allowlisted for this code; DescribeVpcs is not.
    assert_error_read(
        "ec2.Vpc",
        "vpc-test",
        vec![Response::new(400, ec2_error("InvalidVpcID.NotFound")).action("DescribeVpcs")],
        false,
    )
    .await;
}

#[tokio::test]
async fn security_group_rules_are_absent_only_when_every_id_is_missing() {
    for resource_type in ["ec2.SecurityGroupIngress", "ec2.SecurityGroupEgress"] {
        let missing = Response::new(400, ec2_error("InvalidSecurityGroupRuleId.NotFound"))
            .action("DescribeSecurityGroupRules");
        let (provider, connector) =
            provider_with_responses([missing.clone(), missing.clone(), missing]);
        let result = provider
            .read_managed(
                &id(resource_type),
                &AppliedIdentifier::new("sgr-first,sgr-second").unwrap(),
            )
            .await;
        connector.assert_finished();
        assert!(
            matches!(result, Ok(ReadOutcome::NotFound { .. })),
            "{resource_type}: {result:?}"
        );
        let requests = connector.requests();
        assert_eq!(requests.len(), 3);
        assert!(requests[0].contains("SecurityGroupRuleId.1=sgr-first"));
        assert!(requests[0].contains("SecurityGroupRuleId.2=sgr-second"));
        for (request, rule_id) in requests[1..].iter().zip(["sgr-first", "sgr-second"]) {
            assert!(request.contains(&format!("SecurityGroupRuleId.1={rule_id}")));
            assert!(!request.contains("SecurityGroupRuleId.2="));
        }
    }
}

#[tokio::test]
async fn security_group_rule_probes_preserve_the_relevant_error() {
    use carina_core::test_utils::provider_text::BindProviderText;

    for resource_type in ["ec2.SecurityGroupIngress", "ec2.SecurityGroupEgress"] {
        for (status, body) in [
            (
                200,
                r#"<DescribeSecurityGroupRulesResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><securityGroupRuleSet><item><securityGroupRuleId>sgr-second</securityGroupRuleId></item></securityGroupRuleSet></DescribeSecurityGroupRulesResponse>"#.to_string(),
            ),
            (403, ec2_error("AccessDenied")),
        ] {
            let missing = Response::new(400, ec2_error("InvalidSecurityGroupRuleId.NotFound"))
                .action("DescribeSecurityGroupRules");
            let (provider, connector) = provider_with_responses([
                Response::new(
                    400,
                    ec2_error("InvalidSecurityGroupRuleId.NotFound")
                        .replace("test-request", "batch-request"),
                )
                .action("DescribeSecurityGroupRules")
                .header("x-amzn-requestid", "batch-request"),
                missing,
                Response::new(status, body).action("DescribeSecurityGroupRules"),
            ]);
            let result = provider
                .read_managed(
                    &id(resource_type),
                    &AppliedIdentifier::new("sgr-first,sgr-second").unwrap(),
                )
                .await;
            connector.assert_finished();
            let Err(error) = result else {
                panic!("{resource_type}: must preserve the batch or probe error: {result:?}");
            };
            assert!(matches!(error.kind(), AwsReadErrorKind::Provider(_)));
            let wire = error.into_provider_error().into_host_for_test().to_wire();
            assert_eq!(wire.message, "Failed to describe security group rules");
            assert_eq!(wire.operation.as_deref(), Some("ec2.DescribeSecurityGroupRules"));
            if status == 200 {
                assert_eq!(wire.code.as_deref(), Some("InvalidSecurityGroupRuleId.NotFound"));
                assert_eq!(wire.status, Some(400));
                assert_eq!(wire.request_id.as_deref(), Some("batch-request"));
            } else {
                assert_eq!(wire.code.as_deref(), Some("AccessDenied"));
                assert_eq!(wire.status, Some(403));
                assert_eq!(wire.request_id.as_deref(), Some("test-request"));
            }
        }
    }
}

#[tokio::test]
async fn either_vpc_attribute_sub_read_can_report_absence() {
    for failed_attribute in 0..2 {
        for (code, status, absent) in [
            ("InvalidVpcID.NotFound", 400, true),
            ("AccessDenied", 403, false),
        ] {
            let mut responses = vec![Response::new(200,
                r#"<DescribeVpcsResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><vpcSet><item><vpcId>vpc-test</vpcId><cidrBlock>10.0.0.0/16</cidrBlock><instanceTenancy>default</instanceTenancy></item></vpcSet></DescribeVpcsResponse>"#,
            ).action("DescribeVpcs")];
            if failed_attribute == 1 {
                responses.push(Response::new(200,
                    r#"<DescribeVpcAttributeResponse xmlns="http://ec2.amazonaws.com/doc/2016-11-15/"><vpcId>vpc-test</vpcId><enableDnsSupport><value>true</value></enableDnsSupport></DescribeVpcAttributeResponse>"#,
                ).action("DescribeVpcAttribute"));
            }
            responses.push(Response::new(status, ec2_error(code)).action("DescribeVpcAttribute"));
            assert_error_read("ec2.Vpc", "vpc-test", responses, absent).await;
        }
    }
}

fn json_error(action: &'static str, code: &'static str) -> Response {
    Response::new(
        400,
        format!(r#"{{"__type":"{code}","message":"scripted error"}}"#),
    )
    .action(action)
    .header("x-amzn-ErrorType", code)
    .header(
        "content-type",
        if action.starts_with("AmazonSQS.") {
            "application/x-amz-json-1.0"
        } else {
            "application/x-amz-json-1.1"
        },
    )
}

async fn assert_json_sub_read(
    resource_type: &str,
    identifier: &str,
    primary: Response,
    sub_action: &'static str,
    missing: Response,
) {
    for (error, absent) in [
        (missing, true),
        (json_error(sub_action, "AccessDeniedException"), false),
    ] {
        assert_error_read(
            resource_type,
            identifier,
            vec![primary.clone(), error],
            absent,
        )
        .await;
    }
}

#[tokio::test]
async fn logs_tag_sub_read_classifies_only_resource_not_found() {
    assert_json_sub_read(
        "logs.LogGroup",
        "test-log-group",
        Response::new(200, r#"{"logGroups":[{"logGroupName":"test-log-group"}]}"#)
            .action("Logs_20140328.DescribeLogGroups"),
        "Logs_20140328.ListTagsLogGroup",
        json_error(
            "Logs_20140328.ListTagsLogGroup",
            "ResourceNotFoundException",
        ),
    )
    .await;
}

#[tokio::test]
async fn acm_tag_sub_read_classifies_only_resource_not_found() {
    assert_json_sub_read(
        "acm.Certificate",
        CERTIFICATE_ARN,
        Response::new(200, r#"{"Certificate":{"DomainName":"example.com"}}"#)
            .action("CertificateManager.DescribeCertificate"),
        "CertificateManager.ListTagsForCertificate",
        json_error(
            "CertificateManager.ListTagsForCertificate",
            "ResourceNotFoundException",
        ),
    )
    .await;
}

#[tokio::test]
async fn sqs_tag_sub_read_classifies_only_queue_does_not_exist() {
    // The SDK uses JSON 1.0 and reads the query-compatible code from this header.
    assert_json_sub_read(
        "sqs.Queue",
        QUEUE_URL,
        Response::new(200, r#"{"Attributes":{}}"#)
            .action("AmazonSQS.GetQueueAttributes")
            .header("content-type", "application/x-amz-json-1.0"),
        "AmazonSQS.ListQueueTags",
        json_error("AmazonSQS.ListQueueTags", "QueueDoesNotExist").header(
            "x-amzn-query-error",
            "AWS.SimpleQueueService.NonExistentQueue;Sender",
        ),
    )
    .await;
}

#[tokio::test]
async fn organizations_tag_sub_read_classifies_only_target_not_found() {
    assert_json_sub_read(
        "organizations.Account", "123456789012",
        Response::new(200, r#"{"Account":{"Id":"123456789012","Name":"test","Email":"test@example.com","Status":"ACTIVE"}}"#)
            .action("AWSOrganizationsV20161128.DescribeAccount"),
        "AWSOrganizationsV20161128.ListTagsForResource",
        json_error("AWSOrganizationsV20161128.ListTagsForResource", "TargetNotFoundException"),
    ).await;
}

macro_rules! ec2_primary_absence_test {
    ($name:ident, $resource_type:literal, $identifier:literal, $action:literal, $missing:literal) => {
        #[tokio::test]
        async fn $name() {
            for (code, status, absent) in [($missing, 400, true), ("AccessDenied", 403, false)] {
                assert_error_read(
                    $resource_type,
                    $identifier,
                    vec![Response::new(status, ec2_error(code)).action($action)],
                    absent,
                )
                .await;
            }
        }
    };
}

ec2_primary_absence_test!(
    vpc_endpoint_primary_absence,
    "ec2.VpcEndpoint",
    "vpce-test",
    "DescribeVpcEndpoints",
    "InvalidVpcEndpointId.NotFound"
);
ec2_primary_absence_test!(
    transit_gateway_primary_absence,
    "ec2.TransitGateway",
    "tgw-test",
    "DescribeTransitGateways",
    "InvalidTransitGatewayID.NotFound"
);
ec2_primary_absence_test!(
    transit_gateway_attachment_primary_absence,
    "ec2.TransitGatewayAttachment",
    "tgw-attach-test",
    "DescribeTransitGatewayVpcAttachments",
    "InvalidTransitGatewayAttachmentID.NotFound"
);
ec2_primary_absence_test!(
    vpc_peering_connection_primary_absence,
    "ec2.VpcPeeringConnection",
    "pcx-test",
    "DescribeVpcPeeringConnections",
    "InvalidVpcPeeringConnectionID.NotFound"
);
ec2_primary_absence_test!(
    security_group_ingress_primary_absence,
    "ec2.SecurityGroupIngress",
    "sgr-test",
    "DescribeSecurityGroupRules",
    "InvalidSecurityGroupRuleId.NotFound"
);
ec2_primary_absence_test!(
    security_group_egress_primary_absence,
    "ec2.SecurityGroupEgress",
    "sgr-test",
    "DescribeSecurityGroupRules",
    "InvalidSecurityGroupRuleId.NotFound"
);
ec2_primary_absence_test!(
    route_parent_table_absence,
    "ec2.Route",
    "rtb-test|10.0.0.0/16",
    "DescribeRouteTables",
    "InvalidRouteTableID.NotFound"
);

#[tokio::test]
async fn route53_record_parent_zone_absence() {
    for (code, status, absent) in [
        ("NoSuchHostedZone", 404, true),
        ("AccessDenied", 403, false),
    ] {
        assert_error_read("route53.RecordSet", "Z123|example.com|A",
            vec![Response::new(status, format!(
                "<ErrorResponse xmlns=\"https://route53.amazonaws.com/doc/2013-04-01/\"><Error><Type>Sender</Type><Code>{code}</Code><Message>scripted error</Message></Error><RequestId>test-request</RequestId></ErrorResponse>"
            )).method("GET").uri_contains("/hostedzone/Z123/rrset")], absent,
        ).await;
    }
}

#[tokio::test]
async fn route53_delete_preserves_absence_error_details() {
    use carina_core::test_utils::provider_text::BindProviderText;

    let (provider, connector) = provider_with_responses([
        Response::new(404,
            r#"<ErrorResponse xmlns="https://route53.amazonaws.com/doc/2013-04-01/"><Error><Type>Sender</Type><Code>NoSuchHostedZone</Code><Message>scripted error</Message></Error><RequestId>test-request</RequestId></ErrorResponse>"#,
        ).method("GET").uri_contains("/hostedzone/Z123/rrset"),
    ]);
    let error = provider
        .delete_route53_record_set(
            id("route53.RecordSet"),
            &AppliedIdentifier::new("Z123|example.com|A").unwrap(),
        )
        .await
        .expect_err("the read error must retain its AWS details")
        .into_host_for_test();
    connector.assert_finished();
    let wire = error.to_wire();
    assert_eq!(wire.message, "Failed to list record sets");
    assert_eq!(
        wire.operation.as_deref(),
        Some("route53.ListResourceRecordSets")
    );
    assert_eq!(wire.code.as_deref(), Some("NoSuchHostedZone"));
    assert_eq!(wire.status, Some(404));
    assert_eq!(wire.request_id.as_deref(), Some("test-request"));
    assert!(wire.cause.unwrap().contains("scripted error"));
}

#[tokio::test]
async fn acm_certificate_primary_absence() {
    for (code, absent) in [
        ("ResourceNotFoundException", true),
        ("AccessDeniedException", false),
    ] {
        assert_error_read(
            "acm.Certificate",
            CERTIFICATE_ARN,
            vec![json_error("CertificateManager.DescribeCertificate", code)],
            absent,
        )
        .await;
    }
}

fn assert_absent_read_back(completion: crate::provider::CreateCompletion) {
    let crate::provider::CreateCompletion::ReadBackPending { reason, .. } = completion else {
        panic!("absent read-back must remain pending: {completion:?}");
    };
    assert!(reason.detail().cause().is_some());
    let reason =
        carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(reason);
    assert_eq!(
        reason.to_wire().message,
        "post-apply read-back did not find the resource"
    );
}

#[tokio::test]
async fn acm_read_back_preserves_absence_at_both_sdk_calls() {
    for (detail, validation_failed) in [
        (None, false),
        (
            Some(r#"{"Certificate":{"DomainName":"example.com"}}"#),
            false,
        ),
        (
            Some(
                r#"{"Certificate":{"DomainName":"example.com","Status":"FAILED","FailureReason":"DOMAIN_NOT_ALLOWED"}}"#,
            ),
            true,
        ),
    ] {
        let mut responses = Vec::new();
        if let Some(detail) = detail {
            responses
                .push(Response::new(200, detail).action("CertificateManager.DescribeCertificate"));
        }
        responses.push(json_error(
            if detail.is_some() {
                "CertificateManager.ListTagsForCertificate"
            } else {
                "CertificateManager.DescribeCertificate"
            },
            "ResourceNotFoundException",
        ));
        let (provider, connector) = provider_with_responses(responses);
        let completion = provider
            .read_acm_certificate_back(
                &id("acm.Certificate"),
                AppliedIdentifier::new(CERTIFICATE_ARN).unwrap(),
                Default::default(),
                Default::default(),
                "domain_validation_options",
                crate::read_back::ReadBackKind::Create,
            )
            .await;
        connector.assert_finished();
        if validation_failed {
            use carina_core::provider::Observation;
            use carina_core::test_utils::provider_text::BindProviderText;

            let crate::provider::CreateCompletion::Failed {
                observation, error, ..
            } = completion
            else {
                panic!("validation failure must decide completion: {completion:?}");
            };
            let Observation::ReadFailed(read_error) = observation else {
                panic!("the absent read must remain a failed observation: {observation:?}");
            };
            let error = error.into_host_for_test();
            assert!(error.to_string().contains("DOMAIN_NOT_ALLOWED"));
            let read_error = read_error.into_host_for_test().to_wire();
            assert_eq!(read_error.message, "ListTagsForCertificate failed");
            assert_eq!(
                read_error.code.as_deref(),
                Some("ResourceNotFoundException")
            );
            assert_eq!(read_error.request_id.as_deref(), Some("test-request"));
        } else {
            assert_absent_read_back(completion);
        }
    }
}
