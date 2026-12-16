use crate::helpers::AttributeChange;
use indexmap::IndexMap;
use std::collections::BTreeMap;

use carina_core::provider::{AppliedIdentifier, ReadOutcome};
use carina_core::provider::{ProviderError, ProviderResult};
use carina_core::resource::{
    AbsoluteBindingAddress, ConcreteValue, NoPlaceholder, Resource, ResourceId, SnapshotState,
    SnapshotValue, Value,
};

use crate::AwsProvider;
use crate::error_helpers::api_error_with_meta;
use crate::provider::TypedCreateCompletion;
use crate::read_model::{AbsentWhen, AwsReadError, LocalReadError, ReadScope, found_managed_read};
use crate::read_models_generated::IamRoleReadModelSupplement;
use crate::send_models_generated::{IamRoleCreateInput, IamRoleUpdateInput};

fn decode_assume_role_policy_document(
    id: &ResourceId,
    raw: Option<&str>,
) -> Result<Option<Value>, LocalReadError> {
    raw.map(|raw| {
        let decoded = urlencoding::decode(raw)
            .map_err(|error| IamPolicyDecodeError(IamPolicyDecodeKind::UrlDecode(error)))?;
        iam_policy_json_to_value(&decoded)
    })
    .transpose()
    .map_err(|error| {
        LocalReadError::api_error_caused_by("Failed to decode assume role policy document", error)
            .for_resource(id.clone())
    })
}

impl AwsProvider {
    /// Read an IAM Role
    pub(crate) async fn read_iam_role(
        &self,
        id: &ResourceId,
        identifier: &AppliedIdentifier,
    ) -> Result<ReadOutcome, AwsReadError> {
        let scope = ReadScope::new(id, identifier);
        let applied_identifier = identifier;

        let result = scope
            .send(
                "Failed to get IAM role",
                AbsentWhen::never(),
                |identifier| self.iam_client.get_role().role_name(identifier.as_str()),
            )
            .await;

        match result {
            Ok(output) => {
                if let Some(role) = output.role() {
                    let policy =
                        decode_assume_role_policy_document(id, role.assume_role_policy_document())?;
                    let fields = Self::extract_iam_role_attributes(role)
                        .map_assume_role_policy_document(|_| policy);

                    let mut tag_map = IndexMap::new();
                    for tag in role.tags() {
                        tag_map.insert(
                            tag.key().to_string(),
                            Value::Concrete(ConcreteValue::String(tag.value().to_string().into())),
                        );
                    }

                    let (_, model) = fields.into_model(
                        id,
                        IamRoleReadModelSupplement {
                            tags: Value::Concrete(ConcreteValue::Map(tag_map)),
                        },
                    )?;
                    found_managed_read(id, applied_identifier, model)
                } else {
                    Ok(ReadOutcome::not_found(id.clone()))
                }
            }
            Err(e) => {
                // Check if it's a NoSuchEntity error
                if let Some(service_err) = e.sdk_error().as_service_error()
                    && service_err.is_no_such_entity_exception()
                {
                    return Ok(ReadOutcome::not_found(id.clone()));
                }
                Err(e.into())
            }
        }
    }

    /// Create an IAM Role
    pub(crate) async fn create_iam_role(
        &self,
        resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    ) -> ProviderResult<TypedCreateCompletion> {
        let input = IamRoleCreateInput::decode(resource)?;
        let sent = input.sent();
        let crate::send_models_generated::IamRoleCreateParts {
            assume_role_policy_document,
            description,
            max_session_duration,
            path,
            role_name,
            tags,
        } = input.into_parts();
        let assume_role_policy_document = assume_role_policy_document.into_inner();
        let description = description.into_inner();
        let max_session_duration = max_session_duration.into_inner();
        let path = path.into_inner();
        let role_name = role_name.into_inner();
        let tags = tags.into_inner();
        let tags = crate::send_model::optional_tags_value(tags);
        let assume_role_policy_document = resolve_iam_policy_value(
            &resource.id,
            "assume_role_policy_document",
            &assume_role_policy_document,
        )?;

        let mut req = self
            .iam_client
            .create_role()
            .role_name(&role_name)
            .assume_role_policy_document(&assume_role_policy_document);

        if let Some(description) = description {
            req = req.description(description);
        }

        if let Some(path) = path {
            req = req.path(path);
        }

        if let Some(max_session_duration) = max_session_duration {
            req = req.max_session_duration(max_session_duration);
        }

        // Apply tags at creation time
        if let Some(Value::Concrete(ConcreteValue::Map(tag_map))) = tags.as_ref() {
            for (key, value) in tag_map {
                if let Value::Concrete(ConcreteValue::String(val)) = value {
                    let tag = carina_aws_types::sdk::iam::types::Tag::builder()
                        .key(key)
                        .value(val.expose_plaintext())
                        .build()
                        .map_err(|e| {
                            ProviderError::api_error_caused_by("Failed to build tag", e)
                                .for_resource(resource.id.clone())
                        })?;
                    req = req.tags(tag);
                }
            }
        }

        req.send().await.map_err(|e| {
            api_error_with_meta("Failed to create IAM role", e).for_resource(resource.id.clone())
        })?;

        let identifier =
            crate::helpers::applied_identifier(&resource.id, "iam.CreateRole", role_name)?;
        let outcome = self.read_iam_role(&resource.id, &identifier).await;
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

    /// Update an IAM Role
    pub(crate) async fn update_iam_role(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
        from: &SnapshotState,
        to: &crate::helpers::UpdateResource,
    ) -> ProviderResult<Result<ReadOutcome, AwsReadError>> {
        let input = IamRoleUpdateInput::decode(to)?;
        let crate::send_models_generated::IamRoleUpdateParts { tags } = input.into_parts();
        let tags = tags.into_inner();

        // Update tags
        self.apply_iam_tags(&id, identifier.as_str(), tags, Some(&from.attributes))
            .await?;

        Ok(self.read_iam_role(&id, identifier).await)
    }

    /// Delete an IAM Role
    pub(crate) async fn delete_iam_role(
        &self,
        id: ResourceId,
        identifier: &AppliedIdentifier,
    ) -> ProviderResult<()> {
        let identifier = identifier.as_str();
        self.iam_client
            .delete_role()
            .role_name(identifier)
            .send()
            .await
            .map_err(|e| {
                api_error_with_meta("Failed to delete IAM role", e).for_resource(id.clone())
            })?;
        Ok(())
    }

    /// Apply IAM tags (create/delete tag differences)
    async fn apply_iam_tags(
        &self,
        id: &ResourceId,
        role_name: &str,
        desired: AttributeChange<Option<crate::send_model::Tags>>,
        current: Option<&BTreeMap<String, SnapshotValue>>,
    ) -> ProviderResult<()> {
        let current_tags = match current.and_then(|c| c.get("tags")) {
            Some(Value::Concrete(ConcreteValue::Map(m))) => m.clone(),
            _ => IndexMap::new(),
        };

        // Tags to remove
        let (desired_tags, keys_to_remove): (_, Vec<String>) = match desired {
            AttributeChange::Set(tags) | AttributeChange::Unchanged(tags) => {
                let tags = tags.unwrap_or_default();
                let removed = current_tags
                    .keys()
                    .filter(|key| !tags.contains_key(*key))
                    .cloned()
                    .collect();
                (tags, removed)
            }
            AttributeChange::Removed => (
                crate::send_model::Tags::new(),
                current_tags.keys().cloned().collect(),
            ),
        };

        if !keys_to_remove.is_empty() {
            let mut req = self.iam_client.untag_role().role_name(role_name);
            for key in &keys_to_remove {
                req = req.tag_keys(key);
            }
            req.send().await.map_err(|e| {
                api_error_with_meta("Failed to untag IAM role", e).for_resource(id.clone())
            })?;
        }

        // Tags to add/update
        let mut tags_to_add = Vec::new();
        for (key, val) in &desired_tags {
            let should_add = match current_tags.get(key) {
                Some(Value::Concrete(ConcreteValue::String(current_val))) => {
                    current_val.expose_plaintext() != val.as_str()
                }
                _ => true,
            };
            if should_add {
                let tag = carina_aws_types::sdk::iam::types::Tag::builder()
                    .key(key)
                    .value(val)
                    .build()
                    .map_err(|e| {
                        ProviderError::api_error_caused_by("Failed to build tag", e)
                            .for_resource(id.clone())
                    })?;
                tags_to_add.push(tag);
            }
        }

        if !tags_to_add.is_empty() {
            let mut req = self.iam_client.tag_role().role_name(role_name);
            for tag in tags_to_add {
                req = req.tags(tag);
            }
            req.send().await.map_err(|e| {
                api_error_with_meta("Failed to tag IAM role", e).for_resource(id.clone())
            })?;
        }

        Ok(())
    }
}

/// Convert a Carina Value (Map with snake_case keys) to a JSON string
/// with PascalCase keys suitable for the IAM API.
///
/// The conversion is *position-aware*: only IAM standard fields (e.g.
/// `version` → `Version`, `statement` → `Statement`) and condition
/// operators (e.g. `bool` → `Bool`, `string_equals` → `StringEquals`)
/// are case-converted. Condition variable keys (`aws:SecureTransport`,
/// `s3:prefix`, ...), ARN values, and Action / Resource literals are
/// passed through verbatim. A blanket `snake_to_pascal` would mangle
/// them (e.g. `aws:SecureTransport` → `Aws:SecureTransport`), which
/// AWS treats as an unknown — and therefore unenforced — condition.
pub fn value_to_iam_policy_json(value: &Value) -> Result<String, String> {
    let json_value =
        dsl_value_to_iam_json(value, &carina_aws_types::iam_policy_document(), "policy");
    serde_json::to_string(&json_value).map_err(|e| format!("JSON serialization failed: {}", e))
}

/// Resolve an IAM-style policy attribute (e.g. `assume_role_policy_document`,
/// `policy`) on a `Resource` into a JSON string suitable for the AWS API.
///
/// Accepts either a pre-serialized JSON string or a Carina `Value::Map`
/// (block-syntax DSL form). Errors when the attribute is missing or has an
/// unsupported type.
pub fn resolve_iam_policy_attr(
    resource: &Resource<impl Sized, NoPlaceholder, AbsoluteBindingAddress, impl Sized>,
    attr_name: &str,
) -> ProviderResult<String> {
    let value = resource.get_attr(attr_name).ok_or_else(|| {
        ProviderError::invalid_input(format!(
            "{} is required (must be a JSON string or block)",
            attr_name
        ))
        .for_resource(resource.id.clone())
    })?;
    resolve_iam_policy_value(&resource.id, attr_name, value)
}

pub(crate) fn resolve_iam_policy_value(
    id: &ResourceId,
    attr_name: &str,
    value: &Value,
) -> ProviderResult<String> {
    match value {
        Value::Concrete(ConcreteValue::String(s)) => Ok(s.expose_plaintext().to_string()),
        value @ Value::Concrete(ConcreteValue::Map(_)) => {
            value_to_iam_policy_json(value).map_err(|error| {
                ProviderError::invalid_input(format!("Failed to convert {attr_name}: {error}"))
                    .for_resource(id.clone())
            })
        }
        _ => Err(ProviderError::invalid_input(format!(
            "{attr_name} is required (must be a JSON string or block)"
        ))
        .for_resource(id.clone())),
    }
}

/// IAM policy top-level standard fields (snake → PascalCase).
const POLICY_TOP_FIELDS: &[(&str, &str)] = &[
    ("version", "Version"),
    ("id", "Id"),
    ("statement", "Statement"),
];

/// IAM policy Statement fields (snake → PascalCase).
const STATEMENT_FIELDS: &[(&str, &str)] = &[
    ("sid", "Sid"),
    ("effect", "Effect"),
    ("principal", "Principal"),
    ("not_principal", "NotPrincipal"),
    ("action", "Action"),
    ("not_action", "NotAction"),
    ("resource", "Resource"),
    ("not_resource", "NotResource"),
    ("condition", "Condition"),
];

/// IAM Principal map field names (snake → PascalCase).
const PRINCIPAL_FIELDS: &[(&str, &str)] = &[
    ("aws", "AWS"),
    ("federated", "Federated"),
    ("service", "Service"),
    ("canonical_user", "CanonicalUser"),
];

fn lookup_snake(
    table: &'static [(&'static str, &'static str)],
    pascal: &str,
) -> Option<&'static str> {
    table.iter().find_map(|(s, p)| (*p == pascal).then_some(*s))
}

/// Convert a Carina IAM policy document `Value` to JSON, driven by the
/// `iam_policy_document()` schema.
///
/// This is the apply-path serializer (reached via `resolve_iam_policy_attr`
/// from `s3.BucketPolicy` / `iam.Role` / `sqs.Queue`). The host has already
/// resolved every enum leaf to its API spelling before this code runs. A
/// guest-side `String` is therefore serialized literally, while a native
/// `CanonicalEnum` contributes its `api_value`.
///
/// Mirrors awscc's `dsl_value_to_aws`. Field key casing comes from the
/// schema's `with_provider_name(...)`; condition operator keys are still
/// translated positionally (`attr_name == "condition"`) to match awscc.
pub(crate) fn policy_doc_to_json(value: &Value) -> serde_json::Value {
    dsl_value_to_iam_json(value, &carina_aws_types::iam_policy_document(), "policy")
}

/// Schema-type-driven Value → IAM-policy JSON walk. `attr_name` carries
/// the current DSL field name so the condition-operator key translation
/// (which is positional, not schema-expressible without a key-typed map
/// rewrite) can fire on `condition`, matching awscc's behavior.
fn dsl_value_to_iam_json(
    value: &Value,
    attr_type: &carina_core::schema::AttributeType,
    attr_name: &str,
) -> serde_json::Value {
    // Enum leaves are already in API spelling. Do not strip, fold, or
    // reinterpret strings that merely resemble DSL identifiers.
    if attr_type.enum_parts().is_some() {
        match value {
            Value::Concrete(ConcreteValue::String(s)) => {
                return serde_json::Value::String(s.expose_plaintext().to_string());
            }
            Value::Concrete(ConcreteValue::CanonicalEnum(c)) => {
                return serde_json::Value::String(c.api_value().to_string());
            }
            _ => return scalar_to_json(value),
        }
    }

    use carina_core::schema::Shape;
    let Ok(shape) = attr_type.shape_ref_free() else {
        return scalar_to_json(value);
    };
    match shape {
        Shape::Union => {
            let mut budget = carina_core::schema::ShapeWalkBudget::new(64);
            let Some(members) = attr_type
                .union_members_ref_free_with_budget(&mut budget)
                .expect("IAM schema is Ref-free")
            else {
                return scalar_to_json(value);
            };
            // Try each member; first whose *input* value-shape matches
            // wins. Gating on the input shape (not the output JSON)
            // avoids an empty Struct member ({} from a Map whose keys
            // are all unknown) shadowing the String member. Struct must
            // precede String in the schema (see
            // `string_or_principal_struct`) so a Map principal is not
            // matched against the String arm.
            for member in members.iter().flatten() {
                let member = member.as_attr();
                let value_matches_member = match member.shape_ref_free() {
                    Ok(shape) => match shape {
                        Shape::Struct { .. } => {
                            matches!(value, Value::Concrete(ConcreteValue::Map(_)))
                        }
                        Shape::List { .. } => {
                            matches!(value, Value::Concrete(ConcreteValue::List(_)))
                        }
                        _ => true,
                    },
                    Err(_) => true,
                };
                if value_matches_member {
                    return dsl_value_to_iam_json(value, member, attr_name);
                }
            }
            scalar_to_json(value)
        }
        Shape::List { element_type, .. } => match value {
            Value::Concrete(ConcreteValue::List(items)) => serde_json::Value::Array(
                items
                    .iter()
                    .map(|it| dsl_value_to_iam_json(it, element_type, attr_name))
                    .collect(),
            ),
            Value::Concrete(ConcreteValue::StringList(items)) => serde_json::Value::Array(
                items
                    .iter()
                    .map(|s| serde_json::Value::String(s.expose_plaintext().to_string()))
                    .collect(),
            ),
            // A scalar where the schema declares a list: emit the scalar
            // (AWS accepts a bare string for single-element Action etc.).
            _ => dsl_value_to_iam_json(value, element_type, attr_name),
        },
        Shape::Struct { .. } => {
            // Block syntax materializes a single-element List<Map>.
            let map = match value {
                Value::Concrete(ConcreteValue::Map(m)) => m,
                Value::Concrete(ConcreteValue::List(items)) if items.len() == 1 => {
                    match &items[0] {
                        Value::Concrete(ConcreteValue::Map(m)) => m,
                        _ => return scalar_to_json(value),
                    }
                }
                _ => return scalar_to_json(value),
            };
            let mut budget = carina_core::schema::ShapeWalkBudget::new(64);
            let Some(fields) = attr_type
                .struct_fields_ref_free_with_budget(&mut budget)
                .expect("IAM schema is Ref-free")
            else {
                return scalar_to_json(value);
            };
            // The schema is authoritative for IAM policy documents: the
            // grammar has no extension keys, so a map key not modeled in
            // `iam_policy_document()` is a user typo (`statment`) that
            // AWS would reject anyway. Emitting only schema fields (and
            // dropping unmodeled keys) matches awscc's `dsl_value_to_aws`
            // and is the deliberate behavior — the prior hand-written
            // serializer's verbatim passthrough would instead forward
            // the malformed key to AWS.
            let mut obj = serde_json::Map::new();
            for field in fields {
                let Some(fv) = map.get(field.name()) else {
                    continue;
                };
                let key = field
                    .provider_name()
                    .unwrap_or_else(|| field.name())
                    .to_string();
                obj.insert(
                    key,
                    dsl_value_to_iam_json(fv, field.field_type(), field.name()),
                );
            }
            serde_json::Value::Object(obj)
        }
        Shape::Map { value: inner, .. } => {
            let Value::Concrete(ConcreteValue::Map(map)) = value else {
                return scalar_to_json(value);
            };
            // IAM condition is `Map<Op, Map<Var, StringOrList>>`, so this
            // arm fires twice with `attr_name` still "condition": once
            // for operator keys, once for the inner variable keys. The
            // operator table (`condition_operator_to_aws`) PascalCases
            // operators; for variable keys (`aws:SecureTransport`) the
            // table lookup misses and `unwrap_or_else` keeps them
            // verbatim — a condition variable can never alias an
            // operator name (operators are bare lowercase, never contain
            // `:`), so the inner pass is a safe no-op. The schema types
            // the operator key as a StringEnum, but the Map walk does
            // not consult the key type, so the positional
            // `attr_name == "condition"` switch mirrors awscc's
            // `dsl_value_to_aws`.
            let is_condition = attr_name == "condition";
            let mut obj = serde_json::Map::new();
            for (k, v) in map {
                let key = if is_condition {
                    carina_aws_types::condition_operator_to_aws(k).unwrap_or_else(|| k.clone())
                } else {
                    k.clone()
                };
                obj.insert(key, dsl_value_to_iam_json(v, inner, attr_name));
            }
            serde_json::Value::Object(obj)
        }
        _ => scalar_to_json(value),
    }
}

/// Terminal scalar conversion. Enum leaves are handled in
/// `dsl_value_to_iam_json` before reaching this point.
fn scalar_to_json(value: &Value) -> serde_json::Value {
    match value {
        Value::Concrete(ConcreteValue::String(s)) => {
            serde_json::Value::String(s.expose_plaintext().to_string())
        }
        Value::Concrete(ConcreteValue::Int(n)) => serde_json::Value::Number((*n).into()),
        Value::Concrete(ConcreteValue::Float(f)) => serde_json::Value::Number(f.to_json_number()),
        Value::Concrete(ConcreteValue::Bool(b)) => serde_json::Value::Bool(*b),
        Value::Concrete(ConcreteValue::CanonicalEnum(c)) => {
            serde_json::Value::String(c.api_value().to_string())
        }
        Value::Concrete(ConcreteValue::EnumIdentifier(_)) => {
            unreachable!("unresolved enum identifier must not reach IAM JSON serialization")
        }
        Value::Concrete(ConcreteValue::List(items)) => {
            serde_json::Value::Array(items.iter().map(scalar_to_json).collect())
        }
        Value::Concrete(ConcreteValue::StringList(items)) => serde_json::Value::Array(
            items
                .iter()
                .map(|s| serde_json::Value::String(s.expose_plaintext().to_string()))
                .collect(),
        ),
        Value::Concrete(ConcreteValue::Map(map)) => {
            let mut obj = serde_json::Map::new();
            for (k, v) in map {
                obj.insert(k.clone(), scalar_to_json(v));
            }
            serde_json::Value::Object(obj)
        }
        _ => serde_json::Value::Null,
    }
}

/// A policy decode failure with its original parse or numeric cause.
#[derive(Debug, thiserror::Error)]
#[error(transparent)]
pub struct IamPolicyDecodeError(IamPolicyDecodeKind);

impl IamPolicyDecodeError {
    #[cfg(test)]
    pub(crate) fn is_json(&self) -> bool {
        matches!(self.0, IamPolicyDecodeKind::Json(_))
    }
}

#[derive(Debug, thiserror::Error)]
enum IamPolicyDecodeKind {
    #[error("URL decode failed")]
    UrlDecode(#[source] std::string::FromUtf8Error),
    #[error("JSON parse failed")]
    Json(#[source] serde_json::Error),
    #[error("invalid JSON number")]
    Number(#[source] std::num::ParseFloatError),
    #[error("non-finite JSON number")]
    NonFiniteFloat(#[source] carina_core::NonFiniteFloatError),
}

/// Convert an IAM policy JSON string (PascalCase keys) to a Carina Value::Map (snake_case keys).
///
/// Mirrors `value_to_iam_policy_json`'s position-aware case conversion:
/// only IAM standard fields and condition operators are mapped to
/// snake_case; condition variable keys, ARN values, and Action / Resource
/// literals are preserved verbatim.
pub fn iam_policy_json_to_value(json_str: &str) -> Result<Value, IamPolicyDecodeError> {
    let json: serde_json::Value = serde_json::from_str(json_str)
        .map_err(|error| IamPolicyDecodeError(IamPolicyDecodeKind::Json(error)))?;
    json_to_policy_doc(&json)
}

fn json_to_policy_doc(json: &serde_json::Value) -> Result<Value, IamPolicyDecodeError> {
    let serde_json::Value::Object(obj) = json else {
        return json_scalar_to_value(json);
    };
    let mut map = IndexMap::new();
    for (k, v) in obj {
        if v.is_null() {
            continue;
        }
        let snake_key = lookup_snake(POLICY_TOP_FIELDS, k).unwrap_or(k.as_str());
        let value = match snake_key {
            "statement" => match v {
                serde_json::Value::Array(items) => Value::Concrete(ConcreteValue::List(
                    items
                        .iter()
                        .map(json_to_policy_statement)
                        .collect::<Result<_, _>>()?,
                )),
                serde_json::Value::Object(_) => json_to_policy_statement(v)?,
                _ => json_scalar_to_value(v)?,
            },
            // `version` is a StringEnum but needs no special arm: emit
            // the raw AWS-canonical value (`"2012-10-17"`) directly as
            // a plain `String` via the catch-all. The alias↔canonical
            // reconciliation against the parsed-desired side is owned
            // by carina-core (the saved-state `lift_string_enum_leaves`
            // lift + the differ's spelling-agnostic `StringEnum` arm),
            // not by this read path emitting a pre-down-converted alias
            // (aws#326).
            _ => json_scalar_or_passthrough_to_value(v)?,
        };
        map.insert(snake_key.to_string(), value);
    }
    Ok(Value::Concrete(ConcreteValue::Map(map)))
}

fn json_to_policy_statement(json: &serde_json::Value) -> Result<Value, IamPolicyDecodeError> {
    let serde_json::Value::Object(obj) = json else {
        return json_scalar_to_value(json);
    };
    let mut map = IndexMap::new();
    for (k, v) in obj {
        if v.is_null() {
            continue;
        }
        let snake_key = lookup_snake(STATEMENT_FIELDS, k).unwrap_or(k.as_str());
        let value = match snake_key {
            "principal" | "not_principal" => json_to_principal(v)?,
            "condition" => json_to_condition(v)?,
            // `effect` is a StringEnum. Emit the raw AWS-canonical
            // value (`"Allow"`) directly as a plain `String` via the
            // catch-all; carina-core's saved-state lift + the differ's
            // spelling-agnostic `StringEnum` arm reconcile it against
            // the parsed-desired alias side (aws#326). No special arm
            // needed.
            // `Action` / `Resource` are `Map<String, StringOrList>`
            // — AWS may return a scalar (`"sts:AssumeRole"`) or a list.
            // The DSL schema accepts both, but to avoid post-apply
            // plan-verify churn we normalize scalars to a single-element
            // list (the typical DSL spelling).
            "action" | "not_action" | "resource" | "not_resource" => {
                json_scalar_to_singleton_list(v)?
            }
            _ => json_scalar_or_passthrough_to_value(v)?,
        };
        map.insert(snake_key.to_string(), value);
    }
    Ok(Value::Concrete(ConcreteValue::Map(map)))
}

/// AWS returns `Principal: {"AWS": "*"}` (scalar) for single-element
/// principals; the DSL schema declares `aws: List<String>`. Wrap the
/// scalar into a single-element list so post-apply plan-verify does
/// not see a shape mismatch.
fn json_scalar_to_singleton_list(v: &serde_json::Value) -> Result<Value, IamPolicyDecodeError> {
    Ok(match v {
        serde_json::Value::Array(items) => Value::Concrete(ConcreteValue::List(
            items
                .iter()
                .map(json_scalar_to_value)
                .collect::<Result<_, _>>()?,
        )),
        _ => Value::Concrete(ConcreteValue::List(vec![json_scalar_to_value(v)?])),
    })
}

fn json_to_principal(json: &serde_json::Value) -> Result<Value, IamPolicyDecodeError> {
    match json {
        serde_json::Value::Object(obj) => {
            let mut map = IndexMap::new();
            for (k, v) in obj {
                if v.is_null() {
                    continue;
                }
                let key = lookup_snake(PRINCIPAL_FIELDS, k).unwrap_or(k.as_str());
                // All Principal sub-fields (`aws`, `service`,
                // `federated`, `canonical_user`) are declared as
                // `List<String>` in the schema; normalize scalar JSON
                // (which AWS returns when there is only one entry)
                // into a singleton list.
                map.insert(key.to_string(), json_scalar_to_singleton_list(v)?);
            }
            Ok(Value::Concrete(ConcreteValue::Map(map)))
        }
        _ => json_scalar_to_value(json),
    }
}

fn json_to_condition(json: &serde_json::Value) -> Result<Value, IamPolicyDecodeError> {
    let serde_json::Value::Object(obj) = json else {
        return json_scalar_to_value(json);
    };
    let mut map = IndexMap::new();
    for (op_key, kv_value) in obj {
        if kv_value.is_null() {
            continue;
        }
        let op_snake =
            carina_aws_types::condition_operator_to_snake(op_key).unwrap_or_else(|| op_key.clone());
        let kv = match kv_value {
            // Condition variable keys (e.g. "aws:SecureTransport") pass through.
            serde_json::Value::Object(inner) => {
                let mut m = IndexMap::new();
                for (var, val) in inner {
                    if val.is_null() {
                        continue;
                    }
                    m.insert(var.clone(), json_scalar_or_passthrough_to_value(val)?);
                }
                Value::Concrete(ConcreteValue::Map(m))
            }
            _ => json_scalar_to_value(kv_value)?,
        };
        map.insert(op_snake, kv);
    }
    Ok(Value::Concrete(ConcreteValue::Map(map)))
}

fn json_scalar_or_passthrough_to_value(
    json: &serde_json::Value,
) -> Result<Value, IamPolicyDecodeError> {
    match json {
        serde_json::Value::Array(items) => Ok(Value::Concrete(ConcreteValue::List(
            items
                .iter()
                .map(json_scalar_or_passthrough_to_value)
                .collect::<Result<_, _>>()?,
        ))),
        serde_json::Value::Object(obj) => {
            let mut map = IndexMap::new();
            for (k, v) in obj {
                map.insert(k.clone(), json_scalar_or_passthrough_to_value(v)?);
            }
            Ok(Value::Concrete(ConcreteValue::Map(map)))
        }
        _ => json_scalar_to_value(json),
    }
}

fn json_scalar_to_value(json: &serde_json::Value) -> Result<Value, IamPolicyDecodeError> {
    Ok(match json {
        serde_json::Value::String(s) => Value::Concrete(ConcreteValue::String(s.clone().into())),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::Concrete(ConcreteValue::Int(i))
            } else {
                let raw = match n.as_f64() {
                    Some(value) => value,
                    // Reachable only if feature unification enables serde_json's
                    // arbitrary_precision; keep decoding checked at this trust boundary.
                    None => n.to_string().parse().map_err(|error| {
                        IamPolicyDecodeError(IamPolicyDecodeKind::Number(error))
                    })?,
                };
                let finite = carina_core::FiniteF64::new(raw).map_err(|error| {
                    IamPolicyDecodeError(IamPolicyDecodeKind::NonFiniteFloat(error))
                })?;
                Value::Concrete(ConcreteValue::Float(finite))
            }
        }
        serde_json::Value::Bool(b) => Value::Concrete(ConcreteValue::Bool(*b)),
        // JSON null in policy documents is uncommon and has no faithful
        // Carina counterpart (Value has no Null variant). Map to empty
        // string only as a last resort; callers should normally treat
        // null fields as absent.
        serde_json::Value::Null => Value::Concrete(ConcreteValue::String(String::new().into())),
        serde_json::Value::Array(_) | serde_json::Value::Object(_) => {
            json_scalar_or_passthrough_to_value(json)?
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use carina_core::provider::ProviderErrorKind;
    use indexmap::IndexMap;
    use std::error::Error;

    #[test]
    fn role_read_policy_url_decode_failure_keeps_its_typed_cause() {
        let id = ResourceId::with_provider_identity("aws", "iam.Role", "test", None);
        for raw in ["%FF", r#"{"Version":"%FF","Statement":[]}"#] {
            let error = decode_assume_role_policy_document(&id, Some(raw))
                .expect_err("invalid percent-encoded UTF-8 must fail the read")
                .into_provider_error();
            assert_eq!(error.kind(), ProviderErrorKind::ApiError);
            let decode = error
                .detail()
                .cause()
                .unwrap()
                .downcast_ref::<IamPolicyDecodeError>()
                .expect("typed IAM policy decode error");
            assert!(
                decode.matches_for_test::<IamPolicyDecodeError>(|error| matches!(
                    error.0,
                    IamPolicyDecodeKind::UrlDecode(_)
                ))
            );
            assert!(decode.source().unwrap().is::<std::string::FromUtf8Error>());
        }
    }

    #[test]
    fn role_read_policy_json_failure_keeps_its_typed_cause() {
        let id = ResourceId::with_provider_identity("aws", "iam.Role", "test", None);
        for raw in [
            "",
            "{",
            r#"{"Statement":[{"Condition":{"NumericLessThan":{"example:Limit":1e999}}}]}"#,
            r#"{"Statement":[{"Condition":{"NumericLessThan":{"example:Limit":-1e999}}}]}"#,
        ] {
            let encoded = urlencoding::encode(raw);
            let error = decode_assume_role_policy_document(&id, Some(&encoded))
                .expect_err("a malformed policy must fail the read")
                .into_provider_error();
            assert_eq!(error.kind(), ProviderErrorKind::ApiError);
            let decode = error
                .detail()
                .cause()
                .unwrap()
                .downcast_ref::<IamPolicyDecodeError>()
                .expect("typed IAM policy decode error");
            assert!(decode.matches_for_test::<IamPolicyDecodeError>(IamPolicyDecodeError::is_json));
            assert!(decode.source().unwrap().is::<serde_json::Error>());
        }
    }

    #[test]
    fn role_read_policy_preserves_absence_and_decodes_url_encoded_json() {
        let id = ResourceId::with_provider_identity("aws", "iam.Role", "test", None);
        carina_core::assert_differ_eq!(
            decode_assume_role_policy_document(&id, None).unwrap(),
            None
        );
        let raw = r#"{"Statement":[]}"#;
        for policy in [raw.to_string(), urlencoding::encode(raw).into_owned()] {
            carina_core::assert_differ_eq!(
                decode_assume_role_policy_document(&id, Some(&policy)).unwrap(),
                Some(Value::Concrete(ConcreteValue::Map(IndexMap::from([(
                    "statement".to_string(),
                    Value::Concrete(ConcreteValue::List(vec![])),
                )])))),
            );
        }
    }

    #[test]
    fn policy_json_preserves_finite_float_values() {
        for (json, expected) in [
            ("1.5", 1.5_f64),
            ("-0.0", -0.0_f64),
            ("1.7976931348623157e308", f64::MAX),
            ("18446744073709551615", u64::MAX as f64),
        ] {
            let value = iam_policy_json_to_value(json).expect("finite JSON number");
            let Value::Concrete(ConcreteValue::Float(number)) = &value else {
                panic!("expected a finite float for {json}, got {value:?}");
            };
            assert_eq!(number.get().to_bits(), expected.to_bits(), "{json}");
            assert_eq!(scalar_to_json(&value), serde_json::json!(expected));
        }
        carina_core::assert_differ_eq!(
            iam_policy_json_to_value("9223372036854775807").unwrap(),
            Value::Concrete(ConcreteValue::Int(i64::MAX)),
        );
    }

    #[test]
    fn policy_json_rejects_out_of_range_numbers_with_a_typed_source() {
        for json in [
            "1e999",
            "-1e999",
            r#"{"Statement":[{"Condition":{"NumericLessThan":{"example:Limit":1e999}}}]}"#,
        ] {
            let error = iam_policy_json_to_value(json).expect_err("out-of-range JSON number");
            assert!(error.is_json());
            let source = error.source().expect("JSON parse error must be retained");
            assert!(source.is::<serde_json::Error>());
        }
    }

    #[test]
    #[should_panic(expected = "unresolved enum identifier must not reach IAM JSON serialization")]
    fn scalar_to_json_rejects_unresolved_enum_identifier() {
        scalar_to_json(&Value::Concrete(ConcreteValue::enum_identifier("allow")));
    }

    fn make_resource(policy: Option<Value>) -> Resource {
        let mut r = Resource::new("test.Type", "test");
        if let Some(v) = policy {
            r.set_attr("policy", v);
        }
        r
    }

    #[test]
    fn resolve_iam_policy_attr_accepts_json_string_passthrough() {
        let json = r#"{"Version":"2012-10-17","Statement":[]}"#;
        let r = make_resource(Some(Value::Concrete(ConcreteValue::String(
            json.to_string().into(),
        ))));
        let resolved = resolve_iam_policy_attr(&r, "policy").expect("string passthrough");
        assert_eq!(resolved, json);
    }

    #[test]
    fn resolve_iam_policy_attr_serializes_map_to_pascal_case_json() {
        let mut policy = IndexMap::new();
        policy.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012-10-17".into())),
        );
        let mut stmt = IndexMap::new();
        // Enum strings crossing the guest boundary are already in API
        // spelling and are serialized literally.
        stmt.insert(
            "effect".to_string(),
            Value::Concrete(ConcreteValue::String("Allow".to_string().into())),
        );
        stmt.insert(
            "action".to_string(),
            Value::Concrete(ConcreteValue::String("s3:GetObject".to_string().into())),
        );
        policy.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(stmt),
            )])),
        );

        let r = make_resource(Some(Value::Concrete(ConcreteValue::Map(policy))));
        let resolved = resolve_iam_policy_attr(&r, "policy").expect("map → JSON");

        assert!(resolved.contains("\"Version\""));
        assert!(resolved.contains("\"Statement\""));
        assert!(resolved.contains("\"Effect\""));
        assert!(resolved.contains("\"Action\""));
        assert!(!resolved.contains("\"version\""));
    }

    #[test]
    fn resolve_iam_policy_attr_serializes_canonical_enum_api_value() {
        let mut stmt = IndexMap::new();
        stmt.insert(
            "effect".to_string(),
            Value::Concrete(ConcreteValue::String("Allow".into())),
        );
        stmt.insert(
            "action".to_string(),
            Value::Concrete(ConcreteValue::String("s3:GetObject".to_string().into())),
        );
        let mut policy = IndexMap::new();
        policy.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012-10-17".into())),
        );
        policy.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(stmt),
            )])),
        );
        let schema = crate::test_rootless_type(carina_aws_types::iam_policy_document());
        let canonical = schema
            .canonicalize_state(Value::Concrete(ConcreteValue::Map(policy)))
            .into_present()
            .expect("policy fixture must remain present");
        assert!(
            matches!(canonical, Value::Concrete(ConcreteValue::Map(_))),
            "policy should canonicalize to a map"
        );

        let r = make_resource(Some(canonical));
        let resolved = resolve_iam_policy_attr(&r, "policy").expect("map -> JSON");

        assert!(
            resolved.contains(r#""Version":"2012-10-17""#),
            "version must use CanonicalEnum api_value, got: {resolved}"
        );
        assert!(
            resolved.contains(r#""Effect":"Allow""#),
            "effect must use CanonicalEnum api_value, got: {resolved}"
        );
        assert!(
            !resolved.contains("2012_10_17") && !resolved.contains(r#""allow""#),
            "non-canonical enum spelling must not reach IAM JSON, got: {resolved}"
        );
    }

    #[test]
    fn resolve_iam_policy_attr_keeps_schema_typed_strings_literal() {
        let mut policy = IndexMap::new();
        policy.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012_10_17".into())),
        );
        let mut stmt = IndexMap::new();
        stmt.insert(
            "effect".to_string(),
            Value::Concrete(ConcreteValue::String("allow".into())),
        );
        stmt.insert(
            "action".to_string(),
            Value::Concrete(ConcreteValue::String("s3:GetObject".to_string().into())),
        );
        policy.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(stmt),
            )])),
        );

        let r = make_resource(Some(Value::Concrete(ConcreteValue::Map(policy))));
        let resolved = resolve_iam_policy_attr(&r, "policy").expect("map -> JSON");

        assert!(
            resolved.contains(r#""Version":"2012_10_17""#),
            "version String must be serialized literally, got: {resolved}"
        );
        assert!(
            resolved.contains(r#""Effect":"allow""#),
            "effect String must be serialized literally, got: {resolved}"
        );
    }

    /// Provider-ready policy strings arrive in API spelling. This also pins
    /// that the schema-driven key walk keeps every modeled Principal field.
    #[test]
    fn resolve_iam_policy_attr_serializes_provider_ready_strings() {
        let mut policy = IndexMap::new();
        policy.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012-10-17".into())),
        );
        let mut stmt = IndexMap::new();
        stmt.insert(
            "sid".to_string(),
            Value::Concrete(ConcreteValue::String("AllowRead".to_string().into())),
        );
        stmt.insert(
            "effect".to_string(),
            Value::Concrete(ConcreteValue::String("Allow".to_string().into())),
        );
        stmt.insert(
            "action".to_string(),
            Value::Concrete(ConcreteValue::String("s3:GetObject".to_string().into())),
        );
        let mut principal = IndexMap::new();
        principal.insert(
            "canonical_user".to_string(),
            Value::Concrete(ConcreteValue::String("CANON123".to_string().into())),
        );
        stmt.insert(
            "principal".to_string(),
            Value::Concrete(ConcreteValue::Map(principal)),
        );
        policy.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(stmt),
            )])),
        );

        let r = make_resource(Some(Value::Concrete(ConcreteValue::Map(policy))));
        let resolved = resolve_iam_policy_attr(&r, "policy").expect("map → JSON");

        assert!(
            resolved.contains(r#""Version":"2012-10-17""#),
            "version must be AWS-canonical, got: {resolved}"
        );
        assert!(
            resolved.contains(r#""Effect":"Allow""#),
            "effect API spelling must be preserved, got: {resolved}"
        );
        // Constraint A regression: canonical_user Principal must not be
        // silently dropped by the schema-driven walk.
        assert!(
            resolved.contains(r#""CanonicalUser":"CANON123""#),
            "canonical_user Principal must round-trip, got: {resolved}"
        );
    }

    /// Pins the deliberate schema-authoritative behavior (aws#317): a
    /// map key not modeled in `iam_policy_document()` is dropped, not
    /// passed through. The IAM policy grammar has no extension keys, so
    /// an unmodeled key is a user typo AWS would reject anyway; this
    /// matches awscc's `dsl_value_to_aws`. Every *modeled* key must
    /// still round-trip.
    #[test]
    fn resolve_iam_policy_attr_drops_unmodeled_keys_keeps_modeled() {
        let mut policy = IndexMap::new();
        policy.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012-10-17".to_string().into())),
        );
        // Typo / unmodeled top-level key — must NOT reach AWS.
        policy.insert(
            "statment".to_string(),
            Value::Concrete(ConcreteValue::String("oops".to_string().into())),
        );
        let mut stmt = IndexMap::new();
        stmt.insert(
            "effect".to_string(),
            Value::Concrete(ConcreteValue::String("Allow".to_string().into())),
        );
        stmt.insert(
            "action".to_string(),
            Value::Concrete(ConcreteValue::String("s3:GetObject".to_string().into())),
        );
        stmt.insert(
            "resource".to_string(),
            Value::Concrete(ConcreteValue::String("arn:aws:s3:::b/*".to_string().into())),
        );
        // Unmodeled statement key — dropped.
        stmt.insert(
            "bogus_field".to_string(),
            Value::Concrete(ConcreteValue::String("x".to_string().into())),
        );
        policy.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(stmt),
            )])),
        );

        let r = make_resource(Some(Value::Concrete(ConcreteValue::Map(policy))));
        let resolved = resolve_iam_policy_attr(&r, "policy").expect("map → JSON");

        // Modeled keys preserved.
        assert!(resolved.contains(r#""Version":"2012-10-17""#));
        assert!(resolved.contains(r#""Effect":"Allow""#));
        assert!(resolved.contains(r#""Action":"s3:GetObject""#));
        assert!(resolved.contains(r#""Resource":"arn:aws:s3:::b/*""#));
        // Unmodeled keys dropped (schema is authoritative).
        assert!(
            !resolved.contains("statment") && !resolved.contains("bogus_field"),
            "unmodeled keys must not reach AWS, got: {resolved}"
        );
    }

    #[test]
    fn resolve_iam_policy_attr_serializes_parsed_canonicalized_iam_role_policy() {
        let src = r#"
            aws.iam.Role {
              role_name = 'carina-acceptance-test-role'
              assume_role_policy_document = {
                version = aws.iam.PolicyDocument.Version.2012_10_17
                statement {
                  effect = aws.iam.PolicyDocument.Statement.Effect.allow
                  principal = {
                    service = 'ec2.amazonaws.com'
                  }
                  action = 'sts:AssumeRole'
                }
              }
              description = 'Carina acceptance test role'
              path = '/'
              max_session_duration = 7200
              tags = { Environment = 'acceptance-test' }
            }
        "#;
        let parsed = carina_core::parser::parse_file(
            src,
            std::path::Path::new("iam-role-policy-test.crn"),
            &carina_core::parser::ProviderContext::new(carina_core::EnvironmentSnapshot::new([])),
        )
        .expect("parse fixture");
        let registry = crate::schemas::schema_registry();
        let resource = parsed.resources[0]
            .clone()
            .resolve_root_for_test()
            .into_expanded(&registry)
            .expect("fixture contains valid directives and no loop placeholders");
        let mut resources = vec![resource];
        carina_core::value::canonicalize_resources_with_schemas(&mut resources, &registry)
            .expect("host desired canonicalization");
        let resource = resources.pop().expect("canonicalized IAM role");

        let resolved =
            resolve_iam_policy_attr(&resource, "assume_role_policy_document").expect("map -> JSON");

        assert_eq!(
            resolved,
            r#"{"Statement":[{"Action":["sts:AssumeRole"],"Effect":"Allow","Principal":{"Service":["ec2.amazonaws.com"]}}],"Version":"2012-10-17"}"#
        );
    }

    #[test]
    fn resolve_iam_policy_attr_errors_when_missing() {
        let r = make_resource(None);
        let err = resolve_iam_policy_attr(&r, "policy").expect_err("missing");
        let err = carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(err);
        assert!(format!("{}", err).contains("policy is required"));
    }

    #[test]
    fn resolve_iam_policy_attr_errors_on_non_string_non_map() {
        let r = make_resource(Some(Value::Concrete(ConcreteValue::Bool(true))));
        let err = resolve_iam_policy_attr(&r, "policy").expect_err("invalid type");
        let err = carina_core::test_utils::provider_text::BindProviderText::into_host_for_test(err);
        assert!(format!("{}", err).contains("policy is required"));
    }

    /// A full deny-insecure-transport policy mirroring the acceptance fixture.
    /// Exercises principal map, list-valued action/resource, and a
    /// `bool` condition with the `aws:SecureTransport` value key.
    fn full_deny_policy_value() -> Value {
        // Canonical post-read shape (aws#326):
        //   - `effect` / `version`: raw AWS-canonical `String`
        //     (`"Deny"` / `"2012-10-17"`) — the read path no longer
        //     down-converts to a DSL-alias `EnumIdentifier`
        //   - `principal.aws`: singleton List (schema declares List<String>)
        //   - `action`: singleton List (schema declares List<String>)
        // value_to_iam_policy_json serializes both List-of-one and bare
        // scalars to the same JSON, and json_to_policy_doc normalizes
        // scalars to singleton lists, so this is the round-trip fixed
        // point.
        let mut principal = IndexMap::new();
        principal.insert(
            "aws".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::String("*".to_string().into()),
            )])),
        );

        let mut bool_inner = IndexMap::new();
        bool_inner.insert(
            "aws:SecureTransport".to_string(),
            Value::Concrete(ConcreteValue::String("false".to_string().into())),
        );
        let mut condition = IndexMap::new();
        condition.insert(
            "bool".to_string(),
            Value::Concrete(ConcreteValue::Map(bool_inner)),
        );

        let mut stmt = IndexMap::new();
        stmt.insert(
            "sid".to_string(),
            Value::Concrete(ConcreteValue::String(
                "DenyInsecureTransport".to_string().into(),
            )),
        );
        stmt.insert(
            "effect".to_string(),
            Value::Concrete(ConcreteValue::String("Deny".to_string().into())),
        );
        stmt.insert(
            "principal".to_string(),
            Value::Concrete(ConcreteValue::Map(principal)),
        );
        stmt.insert(
            "action".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::String("s3:*".to_string().into()),
            )])),
        );
        stmt.insert(
            "resource".to_string(),
            Value::Concrete(ConcreteValue::List(vec![
                Value::Concrete(ConcreteValue::String(
                    "arn:aws:s3:::my-bucket".to_string().into(),
                )),
                Value::Concrete(ConcreteValue::String(
                    "arn:aws:s3:::my-bucket/*".to_string().into(),
                )),
            ])),
        );
        stmt.insert(
            "condition".to_string(),
            Value::Concrete(ConcreteValue::Map(condition)),
        );

        let mut doc = IndexMap::new();
        doc.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012-10-17".to_string().into())),
        );
        doc.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(stmt),
            )])),
        );
        Value::Concrete(ConcreteValue::Map(doc))
    }

    #[test]
    fn value_to_iam_policy_json_preserves_condition_variable_keys() {
        let json = value_to_iam_policy_json(&full_deny_policy_value()).expect("ok");

        // Top-level + statement fields PascalCase.
        assert!(json.contains("\"Version\""));
        assert!(json.contains("\"Statement\""));
        assert!(json.contains("\"Effect\""));
        assert!(json.contains("\"Sid\""));
        assert!(json.contains("\"Principal\""));
        assert!(json.contains("\"Condition\""));

        // Principal "aws" is mapped to PascalCase "AWS" (IAM-specific).
        assert!(json.contains("\"AWS\""));

        // Condition operator "bool" is mapped to "Bool".
        assert!(json.contains("\"Bool\""));

        // CRITICAL: condition variable keys with ":" must NOT be case-converted.
        // A blanket snake_to_pascal would produce "Aws:SecureTransport", which
        // AWS treats as an unknown — and therefore unenforced — key.
        assert!(
            json.contains("\"aws:SecureTransport\""),
            "expected literal 'aws:SecureTransport' in {}",
            json
        );
        assert!(!json.contains("\"Aws:SecureTransport\""));
    }

    #[test]
    fn value_to_iam_policy_json_preserves_action_and_resource_literals() {
        let json = value_to_iam_policy_json(&full_deny_policy_value()).expect("ok");
        assert!(json.contains("\"s3:*\""));
        assert!(json.contains("\"arn:aws:s3:::my-bucket\""));
        assert!(json.contains("\"arn:aws:s3:::my-bucket/*\""));
    }

    #[test]
    fn iam_policy_json_to_value_inverts_value_to_iam_policy_json() {
        let original = full_deny_policy_value();
        let json = value_to_iam_policy_json(&original).expect("to json");
        let roundtripped = iam_policy_json_to_value(&json).expect("from json");
        carina_core::assert_differ_eq!(original, roundtripped, "round-trip must be lossless");
    }

    #[test]
    fn iam_policy_json_to_value_handles_pascal_input() {
        // Simulates AWS's GetBucketPolicy response shape.
        let aws_json = r#"{
            "Version": "2012-10-17",
            "Statement": [{
                "Sid": "DenyInsecureTransport",
                "Effect": "Deny",
                "Principal": {"AWS": "*"},
                "Action": "s3:*",
                "Resource": ["arn:aws:s3:::my-bucket", "arn:aws:s3:::my-bucket/*"],
                "Condition": {"Bool": {"aws:SecureTransport": "false"}}
            }]
        }"#;
        let value = iam_policy_json_to_value(aws_json).expect("ok");
        let Value::Concrete(ConcreteValue::Map(doc)) = &value else {
            panic!("expected map");
        };
        // Top-level snake_case.
        assert!(doc.contains_key("version"));
        assert!(doc.contains_key("statement"));

        // Drill into statement[0].condition.bool.
        let Value::Concrete(ConcreteValue::List(stmts)) = doc.get("statement").unwrap() else {
            panic!();
        };
        let Value::Concrete(ConcreteValue::Map(stmt)) = &stmts[0] else {
            panic!()
        };
        let Value::Concrete(ConcreteValue::Map(cond)) = stmt.get("condition").unwrap() else {
            panic!()
        };
        let Value::Concrete(ConcreteValue::Map(bool_inner)) = cond.get("bool").unwrap() else {
            panic!()
        };
        // CRITICAL: condition variable key preserved verbatim.
        assert!(bool_inner.contains_key("aws:SecureTransport"));
        assert!(!bool_inner.contains_key("aws:secure_transport"));

        // Principal {"AWS"} → snake "aws".
        let Value::Concrete(ConcreteValue::Map(principal)) = stmt.get("principal").unwrap() else {
            panic!()
        };
        assert!(principal.contains_key("aws"));
        // Schema declares principal sub-fields as List<String>; scalar
        // JSON (`"AWS": "*"`) is normalized to a singleton list on read
        // so post-apply plan-verify does not see a shape mismatch.
        carina_core::assert_differ_eq!(
            principal.get("aws"),
            Some(&Value::Concrete(ConcreteValue::List(vec![
                Value::Concrete(ConcreteValue::String("*".to_string().into()))
            ])))
        );

        // Effect is the raw AWS-canonical String on read (aws#326).
        carina_core::assert_differ_eq!(
            stmt.get("effect"),
            Some(&Value::Concrete(ConcreteValue::String(
                "Deny".to_string().into()
            )))
        );
        // Action scalar is wrapped to singleton list.
        carina_core::assert_differ_eq!(
            stmt.get("action"),
            Some(&Value::Concrete(ConcreteValue::List(vec![
                Value::Concrete(ConcreteValue::String("s3:*".to_string().into()))
            ])))
        );
    }

    #[test]
    fn id_field_round_trips() {
        let mut doc = IndexMap::new();
        doc.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012-10-17".to_string().into())),
        );
        doc.insert(
            "id".to_string(),
            Value::Concrete(ConcreteValue::String("MyPolicyId".to_string().into())),
        );
        doc.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![])),
        );

        let original = Value::Concrete(ConcreteValue::Map(doc));
        let json = value_to_iam_policy_json(&original).expect("ok");
        assert!(json.contains("\"Id\""));
        assert!(json.contains("\"MyPolicyId\""));

        let roundtripped = iam_policy_json_to_value(&json).expect("ok");
        carina_core::assert_differ_eq!(original, roundtripped);
    }

    #[test]
    fn statement_as_single_object_form_is_handled() {
        // Some tools emit Statement as a single object rather than a list.
        let aws_json = r#"{
            "Version": "2012-10-17",
            "Statement": {
                "Effect": "Allow",
                "Action": "s3:GetObject",
                "Resource": "*"
            }
        }"#;
        let value = iam_policy_json_to_value(aws_json).expect("ok");
        let Value::Concrete(ConcreteValue::Map(doc)) = &value else {
            panic!()
        };
        let Value::Concrete(ConcreteValue::Map(stmt)) = doc.get("statement").unwrap() else {
            panic!("statement should be a Map for single-object form")
        };
        // Effect is the raw AWS-canonical String on read (aws#326).
        carina_core::assert_differ_eq!(
            stmt.get("effect"),
            Some(&Value::Concrete(ConcreteValue::String(
                "Allow".to_string().into()
            )))
        );
    }

    #[test]
    fn principal_string_form_is_handled() {
        // Principal: "*" — wildcard as a bare string, not a map.
        let aws_json = r#"{
            "Version": "2012-10-17",
            "Statement": [{
                "Effect": "Deny",
                "Principal": "*",
                "Action": "s3:*",
                "Resource": "*"
            }]
        }"#;
        let value = iam_policy_json_to_value(aws_json).expect("ok");
        let Value::Concrete(ConcreteValue::Map(doc)) = &value else {
            panic!()
        };
        let Value::Concrete(ConcreteValue::List(stmts)) = doc.get("statement").unwrap() else {
            panic!()
        };
        let Value::Concrete(ConcreteValue::Map(stmt)) = &stmts[0] else {
            panic!()
        };
        carina_core::assert_differ_eq!(
            stmt.get("principal"),
            Some(&Value::Concrete(ConcreteValue::String(
                "*".to_string().into()
            ))),
            "principal string form should pass through verbatim"
        );
    }

    #[test]
    fn condition_qualifier_round_trips() {
        // ForAllValues:StringEquals + IfExists are handled by
        // condition_operator_to_aws/snake; verify they round-trip when used
        // through the policy converters.
        let mut inner = IndexMap::new();
        inner.insert(
            "aws:TagKeys".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::String("Environment".to_string().into()),
            )])),
        );
        let mut condition = IndexMap::new();
        condition.insert(
            "for_all_values_string_equals_if_exists".to_string(),
            Value::Concrete(ConcreteValue::Map(inner)),
        );
        let mut stmt = IndexMap::new();
        // Canonical post-read form: effect raw AWS-canonical String,
        // action singleton List (aws#326).
        stmt.insert(
            "effect".to_string(),
            Value::Concrete(ConcreteValue::String("Allow".to_string().into())),
        );
        stmt.insert(
            "action".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::String("s3:*".to_string().into()),
            )])),
        );
        stmt.insert(
            "condition".to_string(),
            Value::Concrete(ConcreteValue::Map(condition)),
        );
        let mut doc = IndexMap::new();
        doc.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012-10-17".to_string().into())),
        );
        doc.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(stmt),
            )])),
        );

        let original = Value::Concrete(ConcreteValue::Map(doc));
        let json = value_to_iam_policy_json(&original).expect("ok");
        assert!(
            json.contains("\"ForAllValues:StringEqualsIfExists\""),
            "expected qualified op in {}",
            json
        );
        assert!(json.contains("\"aws:TagKeys\""));

        let roundtripped = iam_policy_json_to_value(&json).expect("ok");
        carina_core::assert_differ_eq!(original, roundtripped);
    }

    #[test]
    fn condition_operator_is_translated_round_trip() {
        // string_equals ↔ StringEquals via condition_operator_to_aws/snake.
        let mut inner = IndexMap::new();
        inner.insert(
            "aws:PrincipalOrgID".to_string(),
            Value::Concrete(ConcreteValue::String("o-1234567890".to_string().into())),
        );
        let mut condition = IndexMap::new();
        condition.insert(
            "string_equals".to_string(),
            Value::Concrete(ConcreteValue::Map(inner)),
        );
        let mut stmt = IndexMap::new();
        // Canonical post-read form: effect raw AWS-canonical String,
        // action singleton List (aws#326).
        stmt.insert(
            "effect".to_string(),
            Value::Concrete(ConcreteValue::String("Allow".to_string().into())),
        );
        stmt.insert(
            "action".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::String("s3:GetObject".to_string().into()),
            )])),
        );
        stmt.insert(
            "condition".to_string(),
            Value::Concrete(ConcreteValue::Map(condition)),
        );
        let mut doc = IndexMap::new();
        doc.insert(
            "version".to_string(),
            Value::Concrete(ConcreteValue::String("2012-10-17".to_string().into())),
        );
        doc.insert(
            "statement".to_string(),
            Value::Concrete(ConcreteValue::List(vec![Value::Concrete(
                ConcreteValue::Map(stmt),
            )])),
        );

        let original = Value::Concrete(ConcreteValue::Map(doc));
        let json = value_to_iam_policy_json(&original).expect("ok");
        assert!(json.contains("\"StringEquals\""));
        assert!(json.contains("\"aws:PrincipalOrgID\""));

        let roundtripped = iam_policy_json_to_value(&json).expect("ok");
        carina_core::assert_differ_eq!(original, roundtripped);
    }

    /// aws#326 contract regression: the read path emits the raw
    /// AWS-canonical value as a plain `String` (no down-conversion to a
    /// DSL-alias `EnumIdentifier`). Pins (1) the new read shape and
    /// (2) that this `String` form serializes straight back to the
    /// identical AWS wire form — so the read→serialize round-trip needs
    /// no `json_*_to_enum_identifier` step. Host state canonicalization
    /// reconciles it with the already-canonical desired side.
    #[test]
    fn read_path_emits_raw_canonical_string_and_round_trips() {
        let aws_json = r#"{
            "Version": "2012-10-17",
            "Statement": [{
                "Effect": "Deny",
                "Action": "s3:*",
                "Resource": "arn:aws:s3:::b/*"
            }]
        }"#;
        let value = iam_policy_json_to_value(aws_json).expect("read ok");
        let Value::Concrete(ConcreteValue::Map(doc)) = &value else {
            panic!("expected policy map");
        };
        // (1) New read contract: raw AWS-canonical `String`, not a
        // down-converted `EnumIdentifier` alias.
        carina_core::assert_differ_eq!(
            doc.get("version"),
            Some(&Value::Concrete(ConcreteValue::String(
                "2012-10-17".to_string().into()
            ))),
            "version must be raw AWS-canonical String (aws#326)"
        );
        let Value::Concrete(ConcreteValue::List(stmts)) = doc.get("statement").unwrap() else {
            panic!("expected statement list");
        };
        let Value::Concrete(ConcreteValue::Map(s0)) = &stmts[0] else {
            panic!("expected statement[0] map");
        };
        carina_core::assert_differ_eq!(
            s0.get("effect"),
            Some(&Value::Concrete(ConcreteValue::String(
                "Deny".to_string().into()
            ))),
            "effect must be raw AWS-canonical String (aws#326)"
        );

        // (2) That String form serializes straight back to the AWS
        // wire form with no down-conversion step in between.
        let back = value_to_iam_policy_json(&value).expect("serialize ok");
        let back_json: serde_json::Value = serde_json::from_str(&back).expect("parse");
        assert_eq!(back_json["Version"], "2012-10-17");
        assert_eq!(back_json["Statement"][0]["Effect"], "Deny");
    }
}
