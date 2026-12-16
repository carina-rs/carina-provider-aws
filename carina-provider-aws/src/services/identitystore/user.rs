//! Data source read for `aws.identitystore.User`.
//!
//! Looks a user up by `user_name` (via `GetUserId` → `DescribeUser`) or by
//! `user_id` (via `DescribeUser` directly). One of the two must be set.
//! `identity_store_id` is always required.

use std::fmt;

use carina_aws_types::sdk::identitystore::operation::describe_user::DescribeUserError;
use carina_aws_types::sdk::identitystore::operation::get_user_id::GetUserIdError;
use carina_aws_types::sdk::identitystore::types::{AlternateIdentifier, UniqueAttribute};
use carina_core::provider::{BoxFuture, ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, DataSource, NoPlaceholder, State, Value,
};

use crate::AwsProvider;
use crate::error_helpers::{AwsSdkError, api_error_with_meta_and_subject};
use crate::helpers::value_as_str;
use crate::read_model::found_data_source_read;
use crate::read_models_generated::IdentitystoreUserDataSourceReadModel;
use crate::resend_safety_generated::IdentityStoreClient;

#[derive(Debug)]
enum IdentityStoreUserSubject {
    UserId {
        user_id: String,
        identity_store_id: String,
    },
    UserName {
        identity_store_id: String,
    },
}

impl fmt::Display for IdentityStoreUserSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UserId {
                user_id,
                identity_store_id,
            } => write!(f, "user '{user_id}' in store '{identity_store_id}'"),
            Self::UserName { identity_store_id } => {
                write!(f, "user lookup by user_name in store '{identity_store_id}'")
            }
        }
    }
}

fn describe_user_api_error(
    user_id: &str,
    identity_store_id: &str,
    error: AwsSdkError<DescribeUserError>,
) -> ProviderError {
    api_error_with_meta_and_subject(
        "Failed to describe identitystore user",
        IdentityStoreUserSubject::UserId {
            user_id: user_id.to_string(),
            identity_store_id: identity_store_id.to_string(),
        },
        error,
    )
}

fn lookup_user_id_api_error(
    identity_store_id: &str,
    error: AwsSdkError<GetUserIdError>,
) -> ProviderError {
    api_error_with_meta_and_subject(
        "Failed to look up identitystore user_id",
        IdentityStoreUserSubject::UserName {
            identity_store_id: identity_store_id.to_string(),
        },
        error,
    )
}

impl AwsProvider {
    /// Read `identitystore.user` given a `DataSource` with user-supplied
    /// lookup inputs. Wired into `DataSourceLookups` via
    /// `data_source_lookups::DataSourceLookups`.
    pub(crate) fn do_read_identitystore_user_data_source(
        &self,
        resource: &DataSource<
            impl Clone + Send + Sync + 'static,
            NoPlaceholder,
            AbsoluteBindingAddress,
            impl Clone + Send + Sync + 'static,
        >,
    ) -> BoxFuture<'_, ProviderResult<State>> {
        let resource = resource.clone();
        Box::pin(async move {
            let identity_store_id = resource
                .get_attr("identity_store_id")
                .and_then(value_as_str)
                .ok_or_else(|| {
                    ProviderError::invalid_input("identitystore.user requires `identity_store_id`")
                        .for_resource(resource.id.clone())
                })?;

            let user_id =
                resolve_user_id(&self.identitystore_client, identity_store_id, &resource).await?;

            let describe = self
                .identitystore_client
                .describe_user()
                .identity_store_id(identity_store_id)
                .user_id(&user_id)
                .send()
                .await
                .map_err(|e| {
                    describe_user_api_error(&user_id, identity_store_id, e)
                        .for_resource(resource.id.clone())
                })?;

            let model = extract_identitystore_user(&describe);
            found_data_source_read(&resource.id, None, model)
        })
    }
}

/// Resolve a Carina `DataSource` to the Identity Store `UserId` used by the
/// subsequent `DescribeUser` call. If the user supplied `user_id` directly
/// we use it as-is; otherwise we look it up by `user_name` via `GetUserId`.
///
/// All returned errors are already tagged with `resource.id`.
async fn resolve_user_id(
    client: &IdentityStoreClient,
    identity_store_id: &str,
    resource: &DataSource<
        impl Clone + Send + Sync + 'static,
        NoPlaceholder,
        AbsoluteBindingAddress,
        impl Clone + Send + Sync + 'static,
    >,
) -> Result<String, ProviderError> {
    if let Some(user_id) = resource.get_attr("user_id").and_then(value_as_str) {
        return Ok(user_id.to_string());
    }
    let user_name = resource
        .get_attr("user_name")
        .and_then(value_as_str)
        .ok_or_else(|| {
            ProviderError::invalid_input(
                "identitystore.user requires either `user_id` or `user_name`",
            )
            .for_resource(resource.id.clone())
        })?;

    let unique_attribute = UniqueAttribute::builder()
        .attribute_path("userName")
        .attribute_value(aws_smithy_types::Document::String(user_name.to_string()))
        .build()
        .map_err(|e| {
            ProviderError::api_error_caused_by("Failed to build userName lookup request", e)
                .for_resource(resource.id.clone())
        })?;

    let alt = AlternateIdentifier::UniqueAttribute(unique_attribute);

    let resp = client
        .get_user_id()
        .identity_store_id(identity_store_id)
        .alternate_identifier(alt)
        .send()
        .await
        .map_err(|e| {
            lookup_user_id_api_error(identity_store_id, e).for_resource(resource.id.clone())
        })?;

    Ok(resp.user_id().to_string())
}

/// Pure projection of a `DescribeUserOutput` into the DSL-visible attribute
/// map for `identitystore.user`. Extracted from the read path so it can be
/// unit-tested without hitting the AWS SDK.
pub(crate) fn extract_identitystore_user(
    resp: &carina_aws_types::sdk::identitystore::operation::describe_user::DescribeUserOutput,
) -> IdentitystoreUserDataSourceReadModel {
    let string_value =
        |value: &str| Value::Concrete(ConcreteValue::String(value.to_string().into()));
    let name = resp.name().and_then(|name| {
        let mut name_fields = indexmap::IndexMap::new();
        if let Some(v) = name.formatted() {
            name_fields.insert("formatted".to_string(), string_value(v));
        }
        if let Some(v) = name.family_name() {
            name_fields.insert("family_name".to_string(), string_value(v));
        }
        if let Some(v) = name.given_name() {
            name_fields.insert("given_name".to_string(), string_value(v));
        }
        if let Some(v) = name.middle_name() {
            name_fields.insert("middle_name".to_string(), string_value(v));
        }
        if let Some(v) = name.honorific_prefix() {
            name_fields.insert("honorific_prefix".to_string(), string_value(v));
        }
        if let Some(v) = name.honorific_suffix() {
            name_fields.insert("honorific_suffix".to_string(), string_value(v));
        }
        (!name_fields.is_empty()).then(|| Value::Concrete(ConcreteValue::Map(name_fields)))
    });
    let email_values: Vec<Value> = resp
        .emails()
        .iter()
        .filter_map(|e: &carina_aws_types::sdk::identitystore::types::Email| {
            e.value()
                .map(|v| Value::Concrete(ConcreteValue::String(v.to_string().into())))
        })
        .collect();
    IdentitystoreUserDataSourceReadModel {
        identity_store_id: string_value(resp.identity_store_id()),
        user_id: Some(string_value(resp.user_id())),
        user_name: resp.user_name().map(string_value),
        display_name: resp.display_name().map(string_value),
        name,
        emails: (!email_values.is_empty())
            .then(|| Value::Concrete(ConcreteValue::List(email_values))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::read_model::DataSourceReadModel;
    use aws_smithy_runtime_api::http::{Response, StatusCode};
    use aws_smithy_types::body::SdkBody;
    use aws_smithy_types::error::metadata::ErrorMetadata;
    use carina_aws_types::sdk::identitystore::error::SdkError;
    use carina_aws_types::sdk::identitystore::operation::describe_user::{
        DescribeUserError, DescribeUserOutput,
    };
    use carina_aws_types::sdk::identitystore::types::error::AccessDeniedException;
    use carina_aws_types::sdk::identitystore::types::{Email, Name};

    fn extract_attributes(resp: &DescribeUserOutput) -> std::collections::HashMap<String, Value> {
        extract_identitystore_user(resp)
            .into_attributes()
            .expect("generated data-source model")
    }

    #[test]
    fn describe_user_error_renders_typed_subject_once() {
        const USER_ID: &str = "user-123";
        const IDENTITY_STORE_ID: &str = "d-store-456";
        const AWS_MESSAGE: &str = "not authorized to describe this user";

        let inner = DescribeUserError::AccessDeniedException(
            AccessDeniedException::builder()
                .meta(
                    ErrorMetadata::builder()
                        .code("AccessDeniedException")
                        .message(AWS_MESSAGE)
                        .build(),
                )
                .build(),
        );
        let raw = Response::new(StatusCode::try_from(403).unwrap(), SdkBody::empty());
        let sdk_error = SdkError::service_error(inner, raw);

        let rendered =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(
                describe_user_api_error(USER_ID, IDENTITY_STORE_ID, sdk_error),
            )
            .to_string();

        assert_eq!(
            rendered.lines().next(),
            Some("Failed to describe identitystore user")
        );
        for expected in [USER_ID, IDENTITY_STORE_ID, AWS_MESSAGE] {
            assert_eq!(
                rendered.matches(expected).count(),
                1,
                "{expected:?} must appear exactly once: {rendered}"
            );
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn lookup_error_omits_user_name_and_keeps_identity_store() {
        use crate::test_http::provider;

        const USER_NAME: &str = "private-lookup@example.test";
        const IDENTITY_STORE_ID: &str = "d-store-456";

        let (provider, responses) = provider([(
            400,
            r#"{"__type":"AccessDeniedException","message":"lookup denied"}"#.into(),
        )]);
        let string = |value: &str| Value::Concrete(ConcreteValue::String(value.to_string().into()));
        let resource = DataSource::with_provider("aws", "identitystore.User", "test", None)
            .with_attribute("identity_store_id", string(IDENTITY_STORE_ID))
            .with_attribute("user_name", string(USER_NAME));
        let error = resolve_user_id(&provider.identitystore_client, IDENTITY_STORE_ID, &resource)
            .await
            .unwrap_err();
        let rendered =
            carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(error)
                .to_string();

        let requests = responses.requests();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].contains(USER_NAME),
            "lookup must send the supplied name"
        );
        responses.assert_finished();
        assert!(!rendered.contains(USER_NAME), "{rendered}");
        assert!(rendered.contains("user lookup by user_name"), "{rendered}");
        assert_eq!(rendered.matches(IDENTITY_STORE_ID).count(), 1, "{rendered}");
        assert!(rendered.contains("lookup denied"), "{rendered}");
    }

    fn name_block() -> Name {
        Name::builder()
            .formatted("Gosuke Miyashita")
            .family_name("Miyashita")
            .given_name("Gosuke")
            .build()
    }

    fn primary_email() -> Email {
        Email::builder().value("gosukenator@gmail.com").build()
    }

    fn describe_user_full() -> DescribeUserOutput {
        DescribeUserOutput::builder()
            .user_id("37846ac8-4021-705b-1bf2-26861723348f")
            .identity_store_id("d-9567916d09")
            .user_arn("arn:aws:identitystore:::user/37846ac8-4021-705b-1bf2-26861723348f")
            .revision("1")
            .user_name("gosukenator@gmail.com")
            .display_name("Gosuke Miyashita")
            .name(name_block())
            .emails(primary_email())
            .build()
            .unwrap()
    }

    #[test]
    fn extract_populates_required_fields() {
        let resp = describe_user_full();
        let attrs = extract_attributes(&resp);

        carina_core::assert_differ_eq!(
            attrs.get("user_id"),
            Some(&Value::Concrete(ConcreteValue::String(
                "37846ac8-4021-705b-1bf2-26861723348f".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            attrs.get("identity_store_id"),
            Some(&Value::Concrete(ConcreteValue::String(
                "d-9567916d09".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            attrs.get("user_name"),
            Some(&Value::Concrete(ConcreteValue::String(
                "gosukenator@gmail.com".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            attrs.get("display_name"),
            Some(&Value::Concrete(ConcreteValue::String(
                "Gosuke Miyashita".to_string().into()
            )))
        );
    }

    #[test]
    fn extract_populates_name_struct() {
        let resp = describe_user_full();
        let attrs = extract_attributes(&resp);

        let Some(Value::Concrete(ConcreteValue::Map(name))) = attrs.get("name") else {
            panic!("expected name map, got {:?}", attrs.get("name"));
        };
        carina_core::assert_differ_eq!(
            name.get("formatted"),
            Some(&Value::Concrete(ConcreteValue::String(
                "Gosuke Miyashita".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            name.get("family_name"),
            Some(&Value::Concrete(ConcreteValue::String(
                "Miyashita".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            name.get("given_name"),
            Some(&Value::Concrete(ConcreteValue::String(
                "Gosuke".to_string().into()
            )))
        );
        // Unset optional fields must not appear in the map.
        assert!(!name.contains_key("middle_name"));
        assert!(!name.contains_key("honorific_prefix"));
    }

    #[test]
    fn extract_populates_emails_list() {
        let resp = describe_user_full();
        let attrs = extract_attributes(&resp);

        let Some(Value::Concrete(ConcreteValue::List(emails))) = attrs.get("emails") else {
            panic!("expected emails list, got {:?}", attrs.get("emails"));
        };
        assert_eq!(emails.len(), 1);
        carina_core::assert_differ_eq!(
            emails[0],
            Value::Concrete(ConcreteValue::String(
                "gosukenator@gmail.com".to_string().into()
            ))
        );
    }

    #[test]
    fn extract_omits_optional_fields_when_absent() {
        // Minimal response: only fields required by the current SDK model.
        let resp = DescribeUserOutput::builder()
            .user_id("uid-min")
            .identity_store_id("d-min")
            .user_arn("arn:aws:identitystore:::user/uid-min")
            .revision("1")
            .build()
            .unwrap();
        let attrs = extract_attributes(&resp);

        carina_core::assert_differ_eq!(
            attrs.get("user_id"),
            Some(&Value::Concrete(ConcreteValue::String(
                "uid-min".to_string().into()
            )))
        );
        carina_core::assert_differ_eq!(
            attrs.get("identity_store_id"),
            Some(&Value::Concrete(ConcreteValue::String(
                "d-min".to_string().into()
            )))
        );
        assert!(!attrs.contains_key("user_name"));
        assert!(!attrs.contains_key("display_name"));
        assert!(!attrs.contains_key("name"));
        assert!(!attrs.contains_key("emails"));
    }

    #[test]
    fn extract_populates_partial_name_struct() {
        // Only `given_name` is set — the `name` map must still be emitted
        // (non-empty) and must contain only the fields that were present.
        let resp = DescribeUserOutput::builder()
            .user_id("uid")
            .identity_store_id("d")
            .user_arn("arn:aws:identitystore:::user/uid")
            .revision("1")
            .name(Name::builder().given_name("Gosuke").build())
            .build()
            .unwrap();
        let attrs = extract_attributes(&resp);

        let Some(Value::Concrete(ConcreteValue::Map(name))) = attrs.get("name") else {
            panic!("expected name map, got {:?}", attrs.get("name"));
        };
        assert_eq!(name.len(), 1);
        carina_core::assert_differ_eq!(
            name.get("given_name"),
            Some(&Value::Concrete(ConcreteValue::String(
                "Gosuke".to_string().into()
            )))
        );
        assert!(!name.contains_key("formatted"));
        assert!(!name.contains_key("family_name"));
    }

    #[test]
    fn extract_omits_empty_emails_list() {
        // DescribeUserOutput with empty emails should not add an empty list
        // attribute — that's just noise downstream.
        let resp = DescribeUserOutput::builder()
            .user_id("uid")
            .identity_store_id("d")
            .user_arn("arn:aws:identitystore:::user/uid")
            .revision("1")
            .set_emails(Some(vec![]))
            .build()
            .unwrap();
        let attrs = extract_attributes(&resp);
        assert!(!attrs.contains_key("emails"));
    }
}
