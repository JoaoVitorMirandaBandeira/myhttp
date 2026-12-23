//! Avaliação das asserções e extrações sobre uma resposta.

use std::cell::LazyCell;
use std::time::Duration;

use myhttp_core::json_path::{self, Segment};
use myhttp_transport::HttpResponse;
use serde_json::Value;

use crate::mask::{REDACTED, hide_sensitive_keys, is_sensitive_name};
use crate::plan::{Assertion, Extraction, Source};

/// Corpo lido como JSON no máximo uma vez, e só se alguma verificação precisar.
pub(crate) type Json<'a> = LazyCell<Option<Value>, Box<dyn FnOnce() -> Option<Value> + 'a>>;

pub(crate) fn json_body(response: &HttpResponse) -> Json<'_> {
    LazyCell::new(Box::new(|| {
        let body = response.body.as_slice();
        serde_json::from_slice(body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body)).ok()
    }))
}

pub(crate) struct Outcome {
    pub(crate) passed: bool,
    pub(crate) label: String,
    pub(crate) expected: String,
    pub(crate) received: String,
}

fn outcome(passed: bool, label: impl Into<String>, expected: String, received: String) -> Outcome {
    Outcome {
        passed,
        label: label.into(),
        expected,
        received,
    }
}

fn quoted(text: &str) -> String {
    Value::from(text).to_string()
}

pub(crate) fn evaluate(assertion: &Assertion, response: &HttpResponse, json: &Json<'_>) -> Outcome {
    let status = response.status;
    match assertion {
        Assertion::Status { expected } => outcome(
            status == *expected,
            "status",
            expected.to_string(),
            status.to_string(),
        ),
        Assertion::StatusRange { min, max } => outcome(
            (*min..=*max).contains(&status),
            "status",
            format!("entre {min} e {max}"),
            status.to_string(),
        ),
        Assertion::HeaderExists { name } => header(response, name, "existe", None, |_, _| true),
        Assertion::HeaderEquals { name, value } => {
            header(response, name, "igual", Some(value), |found, value| {
                found == value
            })
        }
        Assertion::HeaderContains { name, value } => {
            header(response, name, "contém", Some(value), |found, value| {
                found.contains(value)
            })
        }
        Assertion::JsonExists { path } => at_path(json, path, "existe", None, |_, _| true),
        Assertion::JsonEquals { path, value } => {
            at_path(json, path, "igual", Some(value), |found, value| {
                found == value
            })
        }
        Assertion::JsonContains { path, value } => {
            at_path(json, path, "contém", Some(value), contains)
        }
        Assertion::MaxLatency { ms } => {
            let total = response.timing.total;
            outcome(
                total <= Duration::from_millis(*ms),
                "latência",
                format!("no máximo {ms} ms"),
                format!("{:.1} ms", total.as_secs_f64() * 1000.0),
            )
        }
    }
}

fn contains(found: &Value, part: &Value) -> bool {
    match (found, part) {
        (Value::String(found), Value::String(part)) => found.contains(part.as_str()),
        (Value::Array(items), part) => items.contains(part),
        (Value::Object(found), Value::Object(part)) => part
            .iter()
            .all(|(name, value)| found.get(name) == Some(value)),
        _ => false,
    }
}

/// Cabeçalho repetido atende se qualquer um dos valores atender.
fn header(
    response: &HttpResponse,
    name: &str,
    verb: &str,
    expected: Option<&String>,
    matches: impl Fn(&str, &str) -> bool,
) -> Outcome {
    let values = response.header_values(name);
    let passed = values
        .iter()
        .any(|found| matches(found, expected.map_or("", String::as_str)));
    let sensitive = is_sensitive_name(name);
    let show = |text: String| if sensitive { REDACTED.into() } else { text };
    let received = if values.is_empty() {
        "ausente".into()
    } else if expected.is_none() {
        // Quem só verifica a existência não precisa do conteúdo no relatório.
        "presente".into()
    } else {
        show(
            values
                .iter()
                .map(|value| quoted(value))
                .collect::<Vec<_>>()
                .join(", "),
        )
    };
    outcome(
        passed,
        format!("cabeçalho {name} {verb}"),
        expected.map_or_else(|| "presente".into(), |value| show(quoted(value))),
        received,
    )
}

fn has_sensitive_key(segments: &[Segment<'_>]) -> bool {
    segments
        .iter()
        .any(|segment| matches!(segment, Segment::Key(key) if is_sensitive_name(key)))
}

fn lookup<'a>(json: &'a Json<'_>, segments: &[Segment<'_>]) -> Result<&'a Value, &'static str> {
    let body = LazyCell::force(json)
        .as_ref()
        .ok_or("a resposta não é JSON")?;
    json_path::find(body, segments).ok_or("caminho ausente na resposta")
}

fn at_path(
    json: &Json<'_>,
    path: &str,
    verb: &str,
    expected: Option<&Value>,
    matches: impl Fn(&Value, &Value) -> bool,
) -> Outcome {
    // O plano já recusou caminhos inválidos.
    let segments = json_path::parse(path).unwrap_or_default();
    let sensitive = has_sensitive_key(&segments);
    let show = |value: &Value| {
        if sensitive {
            REDACTED.into()
        } else {
            hide_sensitive_keys(value).to_string()
        }
    };
    let (passed, received) = match lookup(json, &segments) {
        Ok(found) => (
            matches(found, expected.unwrap_or(&Value::Null)),
            expected.map_or_else(|| "presente".into(), |_| show(found)),
        ),
        Err(reason) => (false, reason.into()),
    };
    outcome(
        passed,
        format!("JSON {path} {verb}"),
        expected.map_or_else(|| "presente".into(), show),
        received,
    )
}

pub(crate) struct Extracted {
    pub(crate) value: String,
    /// Como aparece no relatório quando não é sensível.
    pub(crate) shown: String,
    pub(crate) sensitive: bool,
    /// Textos internos de um objeto, lista ou cookie, também mascarados quando sensível.
    pub(crate) parts: Vec<String>,
}

pub(crate) fn extract(
    extraction: &Extraction,
    response: &HttpResponse,
    json: &Json<'_>,
) -> Result<Extracted, &'static str> {
    let named = extraction.sensitive || is_sensitive_name(&extraction.variable);
    match &extraction.source {
        Source::Header { name } => {
            let value = response
                .header_values(name)
                .first()
                .map(|value| (*value).to_owned())
                .ok_or("cabeçalho ausente na resposta")?;
            let cookie = name
                .eq_ignore_ascii_case("set-cookie")
                .then(|| cookie_value(&value))
                .flatten();
            Ok(Extracted {
                shown: value.clone(),
                sensitive: named || is_sensitive_name(name),
                parts: cookie.into_iter().collect(),
                value,
            })
        }
        Source::Json { path } => {
            let segments = json_path::parse(path).unwrap_or_default();
            let found = lookup(json, &segments)?;
            let mut parts = Vec::new();
            let (value, shown) = match found {
                Value::Null => return Err("o valor na resposta é nulo"),
                Value::String(text) => (text.clone(), text.clone()),
                other => {
                    collect_strings(other, &mut parts);
                    (other.to_string(), hide_sensitive_keys(other).to_string())
                }
            };
            Ok(Extracted {
                value,
                shown,
                sensitive: named || has_sensitive_key(&segments),
                parts,
            })
        }
    }
}

/// Valor do cookie de um `Set-Cookie`, sem nome, atributos nem aspas.
fn cookie_value(header: &str) -> Option<String> {
    let pair = header.split(';').next()?;
    let (_, value) = pair.split_once('=')?;
    Some(value.trim().trim_matches('"').to_owned())
}

fn collect_strings(value: &Value, output: &mut Vec<String>) {
    match value {
        Value::String(text) => output.push(text.clone()),
        Value::Array(items) => items.iter().for_each(|item| collect_strings(item, output)),
        Value::Object(fields) => fields
            .values()
            .for_each(|item| collect_strings(item, output)),
        _ => {}
    }
}
