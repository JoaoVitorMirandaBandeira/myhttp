use serde::Serialize;
use serde_json::Value;

use crate::reference::SecretRef;

const REDACTED: &str = "[REDACTED]";

/// Redator para impedir que segredos resolvidos apareçam em logs, históricos, cópias ou diffs.
#[derive(Debug, Clone, Default)]
pub struct Redactor {
    secrets: Vec<String>,
}

impl Redactor {
    pub fn new(secrets: impl IntoIterator<Item = String>) -> Self {
        let mut unique: Vec<String> = secrets
            .into_iter()
            .filter(|secret| !secret.is_empty() && !SecretRef::is_reference(secret))
            .collect();
        unique.sort_by(|left, right| right.len().cmp(&left.len()).then_with(|| left.cmp(right)));
        unique.dedup();
        Self { secrets: unique }
    }

    pub fn redact_text(&self, input: &str) -> String {
        let mut output = input.to_owned();
        for secret in &self.secrets {
            if output.contains(secret.as_str()) {
                output = output.replace(secret.as_str(), REDACTED);
            }
        }
        output
    }

    /// Mascara cabeçalhos sensíveis e quaisquer segredos conhecidos em outros cabeçalhos.
    pub fn redact_headers(&self, headers: &[(String, String)]) -> Vec<(String, String)> {
        headers
            .iter()
            .map(|(name, value)| {
                let redacted = if is_sensitive_header_name(name) {
                    redact_sensitive_header_value(name, value)
                } else {
                    self.redact_text(value)
                };
                (name.clone(), redacted)
            })
            .collect()
    }
}

fn is_sensitive_header_name(name: &str) -> bool {
    matches!(
        name.trim().to_ascii_lowercase().as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "api-key"
            | "x-auth-token"
    )
}

fn redact_sensitive_header_value(name: &str, value: &str) -> String {
    if (name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("proxy-authorization"))
        && let Some((scheme, rest)) = value.trim().split_once(' ')
        && !scheme.is_empty()
        && !rest.is_empty()
    {
        return format!("{scheme} {REDACTED}");
    }
    REDACTED.to_owned()
}

/// Identifica nomes de variáveis que costumam armazenar credenciais ou tokens.
pub fn is_sensitive_variable_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    const PATTERNS: [&str; 14] = [
        "token",
        "secret",
        "segredo",
        "password",
        "senha",
        "passwd",
        "api_key",
        "apikey",
        "auth",
        "credential",
        "private_key",
        "client_secret",
        "access_key",
        "bearer",
    ];
    PATTERNS.iter().any(|pattern| lower.contains(pattern))
}

/// Resultado de uma exportação de workspace com valores sensíveis removidos por padrão.
#[derive(Debug, Clone, Serialize)]
pub struct SanitizedExport {
    pub document: Value,
    pub stripped_count: usize,
    pub preserved_references: usize,
    pub stripped_locations: Vec<String>,
}

/// Remove credenciais em texto claro antes de exportar, preservando referências `myhttp-secret://`.
pub fn sanitize_workspace_for_export(document: &Value) -> SanitizedExport {
    let mut sanitized = document.clone();
    let mut stripped_count = 0_usize;
    let mut preserved_references = 0_usize;
    let mut stripped_locations = Vec::new();

    if let Some(collections) = sanitized
        .get_mut("collections")
        .and_then(Value::as_array_mut)
    {
        for (col_idx, collection) in collections.iter_mut().enumerate() {
            let col_id = collection
                .get("id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("collection-{col_idx}"));
            if let Some(vars) = collection
                .get_mut("variables")
                .and_then(Value::as_object_mut)
            {
                sanitize_variables_map(
                    vars,
                    &format!("collection:{col_id}"),
                    &mut stripped_count,
                    &mut preserved_references,
                    &mut stripped_locations,
                );
            }
            if let Some(requests) = collection.get_mut("requests").and_then(Value::as_array_mut) {
                for (req_idx, request) in requests.iter_mut().enumerate() {
                    let req_id = request
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("request-{req_idx}"));
                    let auth_disabled = request
                        .get("auth_type")
                        .and_then(Value::as_str)
                        .is_some_and(|kind| kind == "Nenhuma");
                    if !auth_disabled
                        && let Some(auth_value) = request.get("auth_value").and_then(Value::as_str)
                        && !auth_value.is_empty()
                    {
                        if SecretRef::parse(auth_value).is_ok() {
                            preserved_references += 1;
                        } else if let Some(slot) = request.get_mut("auth_value") {
                            *slot = Value::String(String::new());
                            stripped_count += 1;
                            stripped_locations.push(format!("request:{req_id}:auth_value"));
                        }
                    }
                }
            }
        }
    }

    if let Some(environments) = sanitized
        .get_mut("environments")
        .and_then(Value::as_array_mut)
    {
        for (env_idx, environment) in environments.iter_mut().enumerate() {
            let env_id = environment
                .get("id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| format!("environment-{env_idx}"));
            if let Some(vars) = environment
                .get_mut("variables")
                .and_then(Value::as_object_mut)
            {
                sanitize_variables_map(
                    vars,
                    &format!("environment:{env_id}"),
                    &mut stripped_count,
                    &mut preserved_references,
                    &mut stripped_locations,
                );
            }
        }
    }

    SanitizedExport {
        document: sanitized,
        stripped_count,
        preserved_references,
        stripped_locations,
    }
}

fn sanitize_variables_map(
    variables: &mut serde_json::Map<String, Value>,
    scope: &str,
    stripped_count: &mut usize,
    preserved_references: &mut usize,
    stripped_locations: &mut Vec<String>,
) {
    for (key, value) in variables.iter_mut() {
        let Some(raw) = value.as_str() else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        if SecretRef::parse(raw).is_ok() {
            *preserved_references += 1;
        } else if is_sensitive_variable_name(key) {
            *value = Value::String(String::new());
            *stripped_count += 1;
            stripped_locations.push(format!("{scope}:var:{key}"));
        }
    }
}
