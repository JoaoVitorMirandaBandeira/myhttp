use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};
use thiserror::Error;

use crate::workspace::{AuthType, BodyType, Collection, Environment, Request, Variables, new_id};

const MAX_FOLDER_DEPTH: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportedItem {
    Collection(Collection),
    Environment(Environment),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostmanImport {
    pub item: ImportedItem,
    pub notes: BTreeSet<String>,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ImportError {
    #[error("O arquivo não contém JSON válido.")]
    InvalidJson,
    #[error("Selecione um objeto JSON exportado pelo Postman.")]
    NotObject,
    #[error("Selecione uma coleção ou um ambiente JSON do Postman.")]
    UnsupportedFormat,
}

pub fn import_postman(bytes: &[u8]) -> Result<PostmanImport, ImportError> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let data: Value = serde_json::from_slice(bytes).map_err(|_| ImportError::InvalidJson)?;
    import_postman_value(&data)
}

pub fn import_postman_value(data: &Value) -> Result<PostmanImport, ImportError> {
    let root = data.as_object().ok_or(ImportError::NotObject)?;

    let is_env_scope =
        root.get("_postman_variable_scope").and_then(Value::as_str) == Some("environment");
    let has_values_only = root.contains_key("values") && !root.contains_key("item");
    if (is_env_scope || has_values_only)
        && let Some(values) = root.get("values").and_then(Value::as_array)
    {
        let name = non_empty_str(root.get("name"))
            .unwrap_or("Ambiente importado")
            .to_string();
        return Ok(PostmanImport {
            item: ImportedItem::Environment(Environment {
                id: new_id(),
                name,
                variables: variables_from_slice(values),
                extra: Default::default(),
            }),
            notes: BTreeSet::new(),
        });
    }

    if !root.get("item").is_some_and(Value::is_array) {
        return Err(ImportError::UnsupportedFormat);
    }

    let collection_name = root
        .get("info")
        .and_then(Value::as_object)
        .and_then(|info| non_empty_str(info.get("name")))
        .unwrap_or("Coleção importada")
        .to_string();
    let variables = root
        .get("variable")
        .and_then(Value::as_array)
        .map(|items| variables_from_slice(items))
        .unwrap_or_default();

    let mut requests = Vec::new();
    let mut notes = BTreeSet::new();
    let mut folders = Vec::new();
    visit_group(root, &mut folders, None, &mut requests, &mut notes, 0);

    Ok(PostmanImport {
        item: ImportedItem::Collection(Collection {
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: new_id(),
            name: collection_name,
            folders: Vec::new(),
            requests,
            variables,
            extra: Default::default(),
        }),
        notes,
    })
}

fn visit_group<'a>(
    group: &'a Map<String, Value>,
    folders: &mut Vec<String>,
    inherited_auth: Option<&'a Map<String, Value>>,
    requests: &mut Vec<Request>,
    notes: &mut BTreeSet<String>,
    depth: usize,
) {
    if is_truthy(group.get("event"), false) {
        notes.insert("Scripts".to_string());
    }
    let auth = non_empty_object(group.get("auth")).or(inherited_auth);
    let Some(items) = group.get("item").and_then(Value::as_array) else {
        return;
    };

    for item_value in items {
        let Some(item) = item_value.as_object() else {
            continue;
        };
        let name = non_empty_str(item.get("name"))
            .unwrap_or("Sem nome")
            .to_string();
        if item.contains_key("item") {
            if depth < MAX_FOLDER_DEPTH {
                folders.push(name);
                visit_group(item, folders, auth, requests, notes, depth + 1);
                folders.pop();
            }
            continue;
        }

        let owned_request;
        let request = match item.get("request") {
            Some(Value::String(raw_url)) => {
                let mut map = Map::new();
                map.insert("url".to_string(), Value::String(raw_url.clone()));
                owned_request = map;
                &owned_request
            }
            Some(Value::Object(map)) => map,
            _ => continue,
        };

        if is_truthy(item.get("event"), false) {
            notes.insert("Scripts".to_string());
        }

        let (url, params) = extract_url_and_params(request.get("url"), notes);
        let headers = match request.get("header") {
            Some(Value::String(raw_headers)) => raw_headers.clone(),
            other => pair_lines(other, ": ", notes),
        };
        let (body_type, body) = extract_body(request.get("body"), notes);
        let request_auth = non_empty_object(request.get("auth")).or(auth);
        let (auth_type, auth_name, auth_value) = read_auth(request_auth, notes);
        let method = non_empty_str(request.get("method"))
            .unwrap_or("GET")
            .to_string();

        requests.push(Request {
            variables: Default::default(),
            id: new_id(),
            name,
            method,
            url,
            headers,
            params,
            body_type,
            body,
            auth_type,
            auth_name,
            auth_value,
            folder: folders.join(" / "),
            extra: Default::default(),
        });
    }
}

fn extract_url_and_params(value: Option<&Value>, notes: &mut BTreeSet<String>) -> (String, String) {
    match value {
        Some(Value::String(raw)) => (raw.clone(), String::new()),
        Some(Value::Object(url_map)) => {
            let mut raw_url = non_empty_str(url_map.get("raw"))
                .map(str::to_string)
                .unwrap_or_else(|| build_structured_url(url_map));
            let params = if let Some(query) = url_map.get("query") {
                let parsed = pair_lines(Some(query), "=", notes);
                let (address, fragment) = match raw_url.split_once('#') {
                    Some((address, fragment)) => (address, Some(fragment)),
                    None => (raw_url.as_str(), None),
                };
                let base = address.split_once('?').map_or(address, |(base, _)| base);
                raw_url = match fragment {
                    Some(fragment) => format!("{base}#{fragment}"),
                    None => base.to_string(),
                };
                parsed
            } else {
                String::new()
            };

            if let Some(variables) = url_map.get("variable").and_then(Value::as_array) {
                for (key, value) in variables_from_slice(variables) {
                    raw_url = replace_path_variable(&raw_url, &key, &value);
                }
            }
            (raw_url, params)
        }
        _ => (String::new(), String::new()),
    }
}

fn build_structured_url(url_map: &Map<String, Value>) -> String {
    let host = match url_map.get("host") {
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("."),
        Some(Value::String(host)) => host.clone(),
        _ => String::new(),
    };
    let path = match url_map.get("path") {
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("/"),
        Some(Value::String(path)) => path.clone(),
        _ => String::new(),
    };
    let port = match url_map.get("port") {
        Some(Value::String(port)) if !port.is_empty() => format!(":{port}"),
        Some(Value::Number(port)) => format!(":{port}"),
        _ => String::new(),
    };
    let scheme = match non_empty_str(url_map.get("protocol")) {
        Some(protocol) => format!("{protocol}://"),
        None => String::new(),
    };
    if path.is_empty() {
        format!("{scheme}{host}{port}")
    } else {
        format!("{scheme}{host}{port}/{path}")
    }
}

fn replace_path_variable(url: &str, key: &str, value: &str) -> String {
    if key.is_empty() {
        return url.to_string();
    }
    let pattern = format!("/:{key}");
    let mut result = String::with_capacity(url.len());
    let mut cursor = 0;
    while let Some(offset) = url[cursor..].find(&pattern) {
        let start = cursor + offset;
        let after = start + pattern.len();
        let boundary = url
            .as_bytes()
            .get(after)
            .is_none_or(|byte| matches!(byte, b'/' | b'?' | b'#'));
        if boundary {
            result.push_str(&url[cursor..start]);
            result.push('/');
            result.push_str(value);
            cursor = after;
        } else {
            let advance = start + 2;
            result.push_str(&url[cursor..advance]);
            cursor = advance;
        }
    }
    result.push_str(&url[cursor..]);
    result
}

fn extract_body(value: Option<&Value>, notes: &mut BTreeSet<String>) -> (BodyType, String) {
    let Some(body) = value.and_then(Value::as_object) else {
        return (BodyType::None, String::new());
    };
    if is_truthy(body.get("disabled"), false) {
        return (BodyType::None, String::new());
    }
    let Some(mode) = non_empty_str(body.get("mode")) else {
        return (BodyType::None, String::new());
    };

    match mode {
        "raw" => {
            let language = body
                .get("options")
                .and_then(Value::as_object)
                .and_then(|options| options.get("raw"))
                .and_then(Value::as_object)
                .and_then(|raw| raw.get("language"))
                .and_then(Value::as_str);
            let kind = if language == Some("json") {
                BodyType::Json
            } else {
                BodyType::Text
            };
            let raw = body
                .get("raw")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            (kind, raw)
        }
        "urlencoded" => (
            BodyType::Form,
            pair_lines(body.get("urlencoded"), "=", notes),
        ),
        _ => {
            notes.insert("Corpo incompatível".to_owned());
            (BodyType::None, String::new())
        }
    }
}

fn read_auth(
    auth: Option<&Map<String, Value>>,
    notes: &mut BTreeSet<String>,
) -> (AuthType, String, String) {
    let Some(auth) = auth else {
        return (AuthType::None, String::new(), String::new());
    };
    let kind = non_empty_str(auth.get("type")).unwrap_or("");
    let values = match kind {
        "" => BTreeMap::new(),
        kind => read_auth_attributes(auth.get(kind)),
    };

    match kind {
        "bearer" => (
            AuthType::Bearer,
            String::new(),
            values.get("token").cloned().unwrap_or_default(),
        ),
        "basic" => (
            AuthType::Basic,
            values.get("username").cloned().unwrap_or_default(),
            values.get("password").cloned().unwrap_or_default(),
        ),
        "apikey" => {
            let mode = if values.get("in").map(String::as_str) == Some("query") {
                AuthType::ApiQuery
            } else {
                AuthType::ApiHeader
            };
            (
                mode,
                values.get("key").cloned().unwrap_or_default(),
                values.get("value").cloned().unwrap_or_default(),
            )
        }
        "" | "noauth" => (AuthType::None, String::new(), String::new()),
        _ => {
            notes.insert("Autenticação incompatível".to_owned());
            (AuthType::None, String::new(), String::new())
        }
    }
}

fn read_auth_attributes(value: Option<&Value>) -> BTreeMap<String, String> {
    let mut values = BTreeMap::new();
    match value {
        Some(Value::Object(map)) => {
            for (key, item_value) in map {
                values.insert(key.clone(), value_text(Some(item_value)));
            }
        }
        Some(Value::Array(items)) => {
            for item in items {
                let Some(entry) = item.as_object() else {
                    continue;
                };
                if let Some(key) = entry.get("key").and_then(Value::as_str) {
                    values.insert(key.to_string(), value_text(entry.get("value")));
                }
            }
        }
        _ => {}
    }
    values
}

fn pair_lines(items: Option<&Value>, joiner: &str, notes: &mut BTreeSet<String>) -> String {
    let Some(items) = items.and_then(Value::as_array) else {
        return String::new();
    };
    let mut lines = Vec::new();
    for item in items {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(key) = non_empty_str(entry.get("key")) else {
            continue;
        };
        if is_truthy(entry.get("disabled"), false) || !is_truthy(entry.get("enabled"), true) {
            continue;
        }
        let text = value_text(entry.get("value"));
        if key.trim().is_empty()
            || key.contains(joiner.trim_end())
            || key.contains(['\r', '\n', '\0'])
            || text.contains(['\r', '\n', '\0'])
        {
            notes.insert("Campo incompatível com a edição em linhas".to_owned());
            continue;
        }
        lines.push(format!("{key}{joiner}{text}"));
    }
    lines.join("\n")
}

fn variables_from_slice(items: &[Value]) -> Variables {
    let mut variables = Variables::new();
    for item in items {
        let Some(entry) = item.as_object() else {
            continue;
        };
        let Some(key) = non_empty_str(entry.get("key")) else {
            continue;
        };
        if is_truthy(entry.get("disabled"), false) || !is_truthy(entry.get("enabled"), true) {
            continue;
        }
        variables.insert(key.to_string(), value_text(entry.get("value")));
    }
    variables
}

fn value_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn non_empty_str(value: Option<&Value>) -> Option<&str> {
    value
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

fn non_empty_object(value: Option<&Value>) -> Option<&Map<String, Value>> {
    value
        .and_then(Value::as_object)
        .filter(|map| !map.is_empty())
}

fn is_truthy(value: Option<&Value>, default: bool) -> bool {
    match value {
        None => default,
        Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(map)) => !map.is_empty(),
    }
}
