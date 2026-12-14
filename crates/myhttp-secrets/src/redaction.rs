use serde::Serialize;
use serde_json::Value;

use crate::reference::SecretRef;

const REDACTED: &str = "[REDACTED]";

/// Redator para impedir que segredos resolvidos apareçam em logs, históricos, cópias ou diffs.
#[derive(Clone, Default)]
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
    let mut export = SanitizedExport {
        document: Value::Null,
        stripped_count: 0,
        preserved_references: 0,
        stripped_locations: Vec::new(),
    };
    let mut sanitized = document.clone();
    sanitize_document(&mut sanitized, "workspace", &mut export);
    export.document = sanitized;
    export
}

fn sanitize_document(node: &mut Value, location: &str, export: &mut SanitizedExport) {
    match node {
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                sanitize_document(item, &format!("{location}[{index}]"), export);
            }
        }
        Value::Object(fields) => {
            let custom_header = fields
                .get("auth_type")
                .and_then(Value::as_str)
                .filter(|kind| *kind == "API key no header")
                .and_then(|_| fields.get("auth_name"))
                .and_then(Value::as_str)
                .map(str::to_owned);
            for (key, value) in fields {
                let location = format!("{location}.{key}");
                match key.as_str() {
                    "variables" => {
                        if let Some(variables) = value.as_object_mut() {
                            for (name, variable) in variables {
                                sanitize_value(
                                    variable,
                                    is_sensitive_variable_name(name),
                                    &format!("{location}.{name}"),
                                    export,
                                );
                            }
                        }
                    }
                    "headers" => {
                        sanitize_headers(value, custom_header.as_deref(), &location, export)
                    }
                    "auth_value" | "token" | "password" | "api_key" => {
                        sanitize_value(value, true, &location, export);
                    }
                    _ => sanitize_document(value, &location, export),
                }
            }
        }
        _ => {}
    }
}

fn sanitize_headers(
    headers: &mut Value,
    custom_header: Option<&str>,
    location: &str,
    export: &mut SanitizedExport,
) {
    let is_sensitive = |name: &str| {
        is_sensitive_header_name(name)
            || custom_header.is_some_and(|custom| name.trim().eq_ignore_ascii_case(custom))
    };
    match headers {
        Value::String(text) => {
            let mut sanitized = Vec::new();
            for line in text.lines() {
                let header = line.trim().strip_prefix("# ").unwrap_or(line);
                let Some((name, raw)) = header.split_once(':') else {
                    if !line.trim().is_empty() {
                        record_removal(location, export);
                    }
                    continue;
                };
                if is_header_reference(raw) {
                    export.preserved_references += 1;
                    sanitized.push(line);
                } else if is_sensitive(name) {
                    record_removal(location, export);
                } else {
                    sanitized.push(line);
                }
            }
            *text = sanitized.join("\n");
        }
        Value::Object(values) => {
            for (name, value) in values {
                sanitize_header_value(value, is_sensitive(name), location, export);
            }
        }
        Value::Array(rows) => {
            for row in rows {
                match row {
                    Value::Array(pair) => {
                        if let [Value::String(name), value, ..] = pair.as_mut_slice() {
                            sanitize_header_value(value, is_sensitive(name), location, export);
                        }
                    }
                    Value::Object(fields) => {
                        let sensitive = fields
                            .get("name")
                            .or_else(|| fields.get("key"))
                            .and_then(Value::as_str)
                            .is_some_and(&is_sensitive);
                        if let Some(value) = fields.get_mut("value") {
                            sanitize_header_value(value, sensitive, location, export);
                        }
                    }
                    _ => {}
                }
            }
        }
        _ => {}
    }
}

fn is_header_reference(raw: &str) -> bool {
    let raw = raw.trim();
    SecretRef::parse(raw).is_ok()
        || raw.split_once(' ').is_some_and(|(scheme, reference)| {
            (scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic"))
                && SecretRef::parse(reference).is_ok()
        })
}

fn sanitize_header_value(
    value: &mut Value,
    sensitive: bool,
    location: &str,
    export: &mut SanitizedExport,
) {
    if value.as_str().is_some_and(is_header_reference) {
        export.preserved_references += 1;
    } else {
        sanitize_value(value, sensitive, location, export);
    }
}

fn sanitize_value(
    value: &mut Value,
    sensitive: bool,
    location: &str,
    export: &mut SanitizedExport,
) {
    if value
        .as_str()
        .is_some_and(|text| SecretRef::parse(text).is_ok())
    {
        export.preserved_references += 1;
    } else if sensitive && !value.is_null() && value.as_str() != Some("") {
        *value = Value::String(String::new());
        record_removal(location, export);
    }
}

fn record_removal(location: &str, export: &mut SanitizedExport) {
    export.stripped_count += 1;
    export.stripped_locations.push(location.to_owned());
}
