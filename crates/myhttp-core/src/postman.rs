use std::collections::BTreeSet;

use serde_json::Value;
use thiserror::Error;

use crate::workspace::{
    AuthType, BodyType, Collection, Environment, Request, Variables, Workspace,
};

pub struct PostmanImport {
    pub item: ImportedItem,
    pub warnings: BTreeSet<ImportWarning>,
}

pub enum ImportedItem {
    Collection(Collection),
    Environment(Environment),
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ImportWarning {
    Scripts,
    UnsupportedAuth,
    UnsupportedBody,
    UnsupportedItem,
    UnrepresentablePair,
}

impl std::fmt::Display for ImportWarning {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Scripts => "scripts",
            Self::UnsupportedAuth => "autenticação incompatível",
            Self::UnsupportedBody => "corpo incompatível",
            Self::UnsupportedItem => "item incompatível",
            Self::UnrepresentablePair => "campo incompatível com a edição em linhas",
        })
    }
}

#[derive(Debug, Error)]
pub enum ImportError {
    #[error("O arquivo do Postman não contém JSON válido.")]
    Json,
    #[error("Selecione uma coleção ou um ambiente exportado pelo Postman.")]
    Format,
    #[error("Não foi possível gerar identificadores para os itens importados.")]
    Identifier,
}

impl ImportedItem {
    pub fn into_workspace(self) -> Workspace {
        match self {
            Self::Collection(collection) => Workspace {
                collections: vec![collection],
                environments: Vec::new(),
                active_environment: String::new(),
            },
            Self::Environment(environment) => Workspace {
                collections: Vec::new(),
                active_environment: environment.id.clone(),
                environments: vec![environment],
            },
        }
    }
}

pub fn import_postman(bytes: &[u8]) -> Result<PostmanImport, ImportError> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let document: Value = serde_json::from_slice(bytes).map_err(|_| ImportError::Json)?;
    if !document.is_object() {
        return Err(ImportError::Format);
    }

    let mut warnings = BTreeSet::new();
    let environment = document["_postman_variable_scope"].as_str() == Some("environment")
        || document.get("item").is_none();
    if environment && document["values"].is_array() {
        return Ok(PostmanImport {
            item: ImportedItem::Environment(Environment {
                id: fresh_id()?,
                name: text_or(&document["name"], "Ambiente importado"),
                variables: variables(&document["values"]),
            }),
            warnings,
        });
    }
    let items = document["item"].as_array().ok_or(ImportError::Format)?;
    let mut requests = Vec::new();
    visit(
        items,
        &document,
        None,
        &mut Vec::new(),
        &mut requests,
        &mut warnings,
    )?;

    Ok(PostmanImport {
        item: ImportedItem::Collection(Collection {
            id: fresh_id()?,
            name: text_or(&document["info"]["name"], "Coleção importada"),
            requests,
            variables: variables(&document["variable"]),
        }),
        warnings,
    })
}

fn fresh_id() -> Result<String, ImportError> {
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| ImportError::Identifier)?;
    Ok(format!("{:032x}", u128::from_be_bytes(random)))
}

fn visit(
    items: &[Value],
    group: &Value,
    inherited_auth: Option<&Value>,
    folders: &mut Vec<String>,
    requests: &mut Vec<Request>,
    warnings: &mut BTreeSet<ImportWarning>,
) -> Result<(), ImportError> {
    note_scripts(group, warnings);
    let auth = group["auth"]
        .as_object()
        .map(|_| &group["auth"])
        .or(inherited_auth);

    for item in items {
        let name = text_or(&item["name"], "Sem nome");
        if let Some(children) = item["item"].as_array() {
            folders.push(name);
            visit(children, item, auth, folders, requests, warnings)?;
            folders.pop();
            continue;
        }
        if !item["request"].is_object() && !item["request"].is_string() {
            warnings.insert(ImportWarning::UnsupportedItem);
            continue;
        }

        note_scripts(item, warnings);
        requests.push(import_request(
            &item["request"],
            name,
            folders,
            auth,
            warnings,
        )?);
    }
    Ok(())
}

fn note_scripts(item: &Value, warnings: &mut BTreeSet<ImportWarning>) {
    if item["event"]
        .as_array()
        .is_some_and(|events| !events.is_empty())
    {
        warnings.insert(ImportWarning::Scripts);
    }
}

fn import_request(
    request: &Value,
    name: String,
    folders: &[String],
    inherited_auth: Option<&Value>,
    warnings: &mut BTreeSet<ImportWarning>,
) -> Result<Request, ImportError> {
    let url = request.as_str().map_or_else(
        || import_url(&request["url"], warnings),
        |raw| (raw.to_owned(), String::new()),
    );
    let headers = if let Some(text) = request["header"].as_str() {
        text.to_owned()
    } else {
        pair_lines(&request["header"], ": ", warnings)
    };
    let (body_type, body) = import_body(&request["body"], warnings);
    let auth = request["auth"]
        .as_object()
        .map(|_| &request["auth"])
        .or(inherited_auth);
    let (auth_type, auth_name, auth_value) = import_auth(auth, warnings);

    Ok(Request {
        id: fresh_id()?,
        name,
        method: text_or(&request["method"], "GET"),
        url: url.0,
        headers,
        params: url.1,
        body_type,
        body,
        auth_type,
        auth_name,
        auth_value,
        folder: folders.join(" / "),
    })
}

fn import_url(url: &Value, warnings: &mut BTreeSet<ImportWarning>) -> (String, String) {
    if !url.is_object() {
        return (string(url).to_owned(), String::new());
    }
    let mut raw = string(&url["raw"]).to_owned();
    if raw.is_empty() {
        let protocol = string(&url["protocol"]);
        if !protocol.is_empty() {
            raw.push_str(protocol);
            raw.push_str("://");
        }
        raw.push_str(&join_parts(&url["host"], "."));
        let port = value_text(&url["port"]);
        if !port.is_empty() {
            raw.push(':');
            raw.push_str(&port);
        }
        let path = join_parts(&url["path"], "/");
        if !path.is_empty() {
            raw.push('/');
            raw.push_str(path.trim_start_matches('/'));
        }
    }

    let mut params = String::new();
    if let Some(query) = url.get("query") {
        params = pair_lines(query, "=", warnings);
        let fragment_start = raw.find('#').unwrap_or(raw.len());
        if let Some(query_start) = raw[..fragment_start].find('?') {
            raw.replace_range(query_start..fragment_start, "");
        }
    }

    let variables = variables(&url["variable"]);
    if !variables.is_empty() {
        let tail_start = raw.find(['?', '#']).unwrap_or(raw.len());
        let (address, tail) = raw.split_at(tail_start);
        let address = address
            .split('/')
            .enumerate()
            .map(|(index, segment)| {
                if index == 0 {
                    return segment;
                }
                segment
                    .strip_prefix(':')
                    .and_then(|key| variables.get(key))
                    .map_or(segment, String::as_str)
            })
            .collect::<Vec<_>>()
            .join("/");
        raw = address + tail;
    }

    (raw, params)
}

fn join_parts(parts: &Value, separator: &str) -> String {
    parts.as_array().map_or_else(
        || string(parts).to_owned(),
        |parts| {
            parts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join(separator)
        },
    )
}

fn import_body(body: &Value, warnings: &mut BTreeSet<ImportWarning>) -> (BodyType, String) {
    if body["disabled"].as_bool() == Some(true) {
        return (BodyType::None, String::new());
    }

    match body["mode"].as_str() {
        Some("raw") => {
            let kind = if body["options"]["raw"]["language"].as_str() == Some("json") {
                BodyType::Json
            } else {
                BodyType::Text
            };
            (kind, string(&body["raw"]).to_owned())
        }
        Some("urlencoded") => (
            BodyType::Form,
            pair_lines(&body["urlencoded"], "=", warnings),
        ),
        kind => {
            if kind.is_some_and(|kind| !kind.is_empty()) {
                warnings.insert(ImportWarning::UnsupportedBody);
            }
            (BodyType::None, String::new())
        }
    }
}

fn import_auth(
    auth: Option<&Value>,
    warnings: &mut BTreeSet<ImportWarning>,
) -> (AuthType, String, String) {
    let kind = auth
        .and_then(|auth| auth["type"].as_str())
        .unwrap_or_default();
    let attributes = auth.and_then(|auth| auth.get(kind));
    let get = |name| attribute(attributes, name);

    match kind {
        "bearer" => (AuthType::Bearer, String::new(), get("token")),
        "basic" => (AuthType::Basic, get("username"), get("password")),
        "apikey" => {
            let auth_type = if get("in") == "query" {
                AuthType::ApiQuery
            } else {
                AuthType::ApiHeader
            };
            (auth_type, get("key"), get("value"))
        }
        kind => {
            if !kind.is_empty() && kind != "noauth" {
                warnings.insert(ImportWarning::UnsupportedAuth);
            }
            (AuthType::None, String::new(), String::new())
        }
    }
}

fn attribute(attributes: Option<&Value>, name: &str) -> String {
    let Some(attributes) = attributes else {
        return String::new();
    };
    if let Some(value) = attributes.get(name) {
        return value_text(value);
    }
    entries(attributes)
        .find(|pair| pair["key"].as_str() == Some(name))
        .map_or_else(String::new, |pair| value_text(&pair["value"]))
}

fn pair_lines(items: &Value, separator: &str, warnings: &mut BTreeSet<ImportWarning>) -> String {
    entries(items)
        .filter_map(|pair| {
            let (name, value) = enabled_pair(pair)?;
            if name.contains(['\r', '\n', '\0', separator.as_bytes()[0] as char])
                || value.contains(['\r', '\n', '\0'])
            {
                warnings.insert(ImportWarning::UnrepresentablePair);
                return None;
            }
            Some(format!("{name}{separator}{value}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn variables(items: &Value) -> Variables {
    entries(items)
        .filter_map(enabled_pair)
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

fn entries(items: &Value) -> impl Iterator<Item = &Value> {
    items.as_array().into_iter().flatten()
}

fn enabled_pair(pair: &Value) -> Option<(&str, String)> {
    let name = pair["key"].as_str()?;
    if name.trim().is_empty()
        || pair["enabled"].as_bool() == Some(false)
        || pair["disabled"].as_bool() == Some(true)
    {
        return None;
    }
    Some((name, value_text(&pair["value"])))
}

fn value_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(text) => text.clone(),
        _ => value.to_string(),
    }
}

fn string(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn text_or(value: &Value, default: &str) -> String {
    let text = string(value);
    if text.is_empty() { default } else { text }.to_owned()
}
