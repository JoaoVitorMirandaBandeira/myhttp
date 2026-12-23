use serde::Serialize;
use serde_json::{Map, Value};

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

    /// Um redator com os segredos deste e mais os recebidos.
    pub fn with(&self, secrets: impl IntoIterator<Item = String>) -> Self {
        Self::new(self.secrets.iter().cloned().chain(secrets))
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
    let lower = name.trim().to_ascii_lowercase().replace('-', "_");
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
    let collections = document["collections"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    let secret_names = desktop_secret_names(document);
    sanitize_document(
        &mut sanitized,
        "workspace",
        &mut export,
        &mut ApiKeyNames::default(),
        collections,
        &secret_names,
    );
    export.document = sanitized;
    export
}

/// Nomes listados como secretos pela janela Rust, em `desktop_secret_variables`.
fn desktop_secret_names(document: &Value) -> Vec<String> {
    let mut names = Vec::new();
    collect_secret_names(document, &mut names);
    names
}

fn collect_secret_names(node: &Value, names: &mut Vec<String>) {
    match node {
        Value::Array(items) => {
            for item in items {
                collect_secret_names(item, names);
            }
        }
        Value::Object(fields) => {
            if let Some(list) = fields
                .get("desktop_secret_variables")
                .and_then(Value::as_array)
            {
                names.extend(list.iter().filter_map(Value::as_str).map(str::to_owned));
            }
            for value in fields.values() {
                collect_secret_names(value, names);
            }
        }
        _ => {}
    }
}

pub(crate) const API_HEADER_RULE: &str = "API key no header";
const API_QUERY_RULE: &str = "API key na URL";

/// Nomes definidos pelas regras de API key em vigor no ponto visitado.
#[derive(Default)]
struct ApiKeyNames {
    headers: Vec<String>,
    query: Vec<String>,
}

/// Nomes definidos por regras do tipo `rule` no próprio escopo e nas pastas dele. Com a pasta de
/// uma requisição, das pastas contam só as ancestrais; sem ela, todas.
pub(crate) fn rule_names(
    fields: &Map<String, Value>,
    rule: &str,
    request_folder: Option<&str>,
) -> impl Iterator<Item = String> {
    let folders = fields
        .get("folders")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .filter(move |folder| {
            request_folder.is_none_or(|request| {
                let path = folder.get("path").and_then(Value::as_str);
                path.is_some_and(|path| is_ancestor_folder(path, request))
            })
        });
    std::iter::once(fields)
        .chain(folders)
        .filter(move |scope| scope.get("auth_type").and_then(Value::as_str) == Some(rule))
        .filter_map(|scope| scope.get("auth_name")?.as_str())
        .map(|name| name.trim().to_owned())
}

/// Mesma comparação de caminho que o envio faz em `myhttp-core` (`request.rs`).
fn is_ancestor_folder(path: &str, request_folder: &str) -> bool {
    !path.is_empty()
        && request_folder
            .strip_prefix(path)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(" / "))
}

/// Nomes que um rascunho pode herdar: os da coleção dele ou, sem vínculo confiável, os de todas.
/// Se a requisição citada saiu da coleção original, valem também as regras da coleção atual.
pub(crate) fn draft_rule_names(
    draft: &Map<String, Value>,
    collections: &[Value],
    rule: &str,
) -> Vec<String> {
    let id = draft.get("collection_id").and_then(Value::as_str);
    let known = id.is_some() && collections.iter().any(|c| c["id"].as_str() == id);
    let request_id = draft
        .get("request")
        .and_then(|request| request.get("id"))
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty());
    let moved = known
        && request_id.is_some_and(|request_id| {
            collections
                .iter()
                .find(|c| c["id"].as_str() == id)
                .is_none_or(|c| !collection_holds_request(c, request_id))
        });
    collections
        .iter()
        .filter(|c| {
            !known
                || c["id"].as_str() == id
                || (moved
                    && request_id.is_some_and(|request_id| collection_holds_request(c, request_id)))
        })
        .filter_map(Value::as_object)
        .flat_map(|fields| rule_names(fields, rule, None))
        .collect()
}

fn collection_holds_request(collection: &Value, request_id: &str) -> bool {
    collection["requests"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|request| request["id"].as_str() == Some(request_id))
}

fn sanitize_document(
    node: &mut Value,
    location: &str,
    export: &mut SanitizedExport,
    names: &mut ApiKeyNames,
    collections: &[Value],
    secret_names: &[String],
) {
    match node {
        Value::Array(items) => {
            for (index, item) in items.iter_mut().enumerate() {
                sanitize_document(
                    item,
                    &format!("{location}[{index}]"),
                    export,
                    names,
                    collections,
                    secret_names,
                );
            }
        }
        Value::Object(fields) => {
            let (inherited_headers, inherited_query) = (names.headers.len(), names.query.len());
            // Cada requisição da coleção herda só das pastas ancestrais dela.
            let mut request_names: Vec<ApiKeyNames> = fields
                .get("requests")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|request| {
                    let folder = request["folder"].as_str().unwrap_or_default();
                    let inherit = |inherited: &[String], rule: &str| -> Vec<String> {
                        let own = rule_names(fields, rule, Some(folder));
                        inherited.iter().cloned().chain(own).collect()
                    };
                    ApiKeyNames {
                        headers: inherit(&names.headers, API_HEADER_RULE),
                        query: inherit(&names.query, API_QUERY_RULE),
                    }
                })
                .collect();
            names
                .headers
                .extend(rule_names(fields, API_HEADER_RULE, None));
            names.query.extend(rule_names(fields, API_QUERY_RULE, None));
            if fields.contains_key("request") {
                names
                    .headers
                    .extend(draft_rule_names(fields, collections, API_HEADER_RULE));
                names
                    .query
                    .extend(draft_rule_names(fields, collections, API_QUERY_RULE));
            }
            sanitize_query_fields(fields, &names.query, location, export);
            for (key, value) in fields {
                let location = format!("{location}.{key}");
                match key.as_str() {
                    "variables" => {
                        if let Some(variables) = value.as_object_mut() {
                            for (name, variable) in variables {
                                let location = format!("{location}.{name}");
                                let sensitive = is_sensitive_variable_name(name)
                                    || secret_names.iter().any(|secret| secret == name);
                                sanitize_variable(
                                    variable,
                                    sensitive,
                                    &names.query,
                                    &location,
                                    export,
                                );
                            }
                        }
                    }
                    "desktop_disabled_variables" => sanitize_disabled_variables(
                        value,
                        &names.query,
                        &location,
                        export,
                        secret_names,
                    ),
                    "requests" if !request_names.is_empty() => {
                        let requests = value.as_array_mut().into_iter().flatten();
                        for (index, (request, names)) in
                            requests.zip(&mut request_names).enumerate()
                        {
                            let location = format!("{location}[{index}]");
                            sanitize_document(
                                request,
                                &location,
                                export,
                                names,
                                collections,
                                secret_names,
                            );
                        }
                    }
                    "headers" => sanitize_headers(value, &names.headers, &location, export),
                    // Consulta e variáveis GraphQL são texto, como o corpo: não há o que percorrer.
                    "body" | "graphql" => {}
                    "upload" => sanitize_upload(value, &names.query, &location, export),
                    "auth_value" => sanitize_auth_value(value, &location, export),
                    "token" | "password" | "api_key" => {
                        sanitize_value(value, true, &location, export);
                    }
                    _ => sanitize_document(
                        value,
                        &location,
                        export,
                        names,
                        collections,
                        secret_names,
                    ),
                }
            }
            names.headers.truncate(inherited_headers);
            names.query.truncate(inherited_query);
        }
        _ => {}
    }
}

/// Esvazia valores sensíveis e limpa URLs de uma variável.
fn sanitize_variable(
    variable: &mut Value,
    sensitive: bool,
    auth_names: &[String],
    location: &str,
    export: &mut SanitizedExport,
) {
    sanitize_value(variable, sensitive, location, export);
    // Uma URL guardada em variável também pode levar credenciais.
    if let Value::String(text) = variable
        && SecretRef::parse(text).is_err()
        && is_url_value(text)
    {
        *text = sanitize_url(text.as_str(), auth_names, location, export);
    }
}

/// Esvazia o valor de variáveis desativadas marcadas como secretas ou com nome sensível.
fn sanitize_disabled_variables(
    value: &mut Value,
    auth_names: &[String],
    location: &str,
    export: &mut SanitizedExport,
    secret_names: &[String],
) {
    let Some(entries) = value.as_array_mut() else {
        return;
    };
    for (index, entry) in entries.iter_mut().enumerate() {
        let Some(fields) = entry.as_object_mut() else {
            continue;
        };
        let sensitive = fields.get("secret").and_then(Value::as_bool) == Some(true)
            || fields
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| {
                    is_sensitive_variable_name(name)
                        || secret_names.iter().any(|secret| secret == name)
                });
        if let Some(value) = fields.get_mut("value") {
            let location = format!("{location}[{index}].value");
            sanitize_variable(value, sensitive, auth_names, &location, export);
        }
    }
}

/// Esvazia parâmetros sensíveis de `params`, do corpo de formulário, de `url` e do `name` que for
/// uma URL, e tira a credencial da autoridade dessas URLs, sem recodificar o restante.
fn sanitize_query_fields(
    fields: &mut Map<String, Value>,
    auth_names: &[String],
    location: &str,
    export: &mut SanitizedExport,
) {
    // O corpo JSON e o de texto não têm campos nomeados e ficam como estão.
    let is_form = fields.get("body_type").and_then(Value::as_str) == Some("Formulário");
    for key in ["params"].into_iter().chain(is_form.then_some("body")) {
        if let Some(Value::String(text)) = fields.get_mut(key) {
            let location = format!("{location}.{key}");
            let lines: Vec<String> = text
                .split('\n')
                .map(|line| sanitize_pair(line, false, auth_names, &location, export))
                .collect();
            *text = lines.join("\n");
        }
    }

    if let Some(Value::String(url)) = fields.get_mut("url") {
        let location = format!("{location}.url");
        *url = sanitize_url(url.as_str(), auth_names, &location, export);
    }

    // Sem nome, o aplicativo copia a URL inteira para `name`. Só requisições têm `url`.
    if fields.contains_key("url")
        && let Some(Value::String(name)) = fields.get_mut("name")
        && is_url_value(name)
    {
        let location = format!("{location}.name");
        *name = sanitize_url(name.as_str(), auth_names, &location, export);
    }
}

/// Esvazia parâmetros sensíveis da URL e tira a credencial da autoridade, sem recodificar o restante.
fn sanitize_url(
    url: &str,
    auth_names: &[String],
    location: &str,
    export: &mut SanitizedExport,
) -> String {
    let mut query_part = |query: &str, in_fragment: bool| {
        let pairs: Vec<String> = query
            .split('&')
            .map(|pair| sanitize_pair(pair, in_fragment, auth_names, location, export))
            .collect();
        pairs.join("&")
    };
    let (address, fragment) = match url.split_once('#') {
        Some((address, fragment)) => (address, Some(fragment)),
        None => (url, None),
    };
    let mut sanitized = match address.split_once('?') {
        Some((base, query)) => format!("{base}?{}", query_part(query, false)),
        None => address.to_owned(),
    };
    // O fragmento também pode levar credenciais, como em `#access_token=...`.
    if let Some(fragment) = fragment {
        sanitized.push('#');
        sanitized.push_str(&query_part(fragment, true));
    }
    if let Some(stripped) = strip_userinfo(&sanitized) {
        sanitized = stripped;
        record_removal(location, export);
    }
    sanitized
}

/// Indica que o valor inteiro é uma URL com esquema, e não texto com uma URL no meio.
fn is_url_value(value: &str) -> bool {
    let value = value.trim();
    value.split_once("://").is_some_and(|(scheme, rest)| {
        !scheme.is_empty()
            && !rest.is_empty()
            && (is_only_variables(scheme)
                || (scheme.starts_with(|character: char| character.is_ascii_alphabetic())
                    && scheme.chars().all(|character| {
                        character.is_ascii_alphanumeric() || matches!(character, '+' | '-' | '.')
                    })))
    })
}

/// Devolve a URL sem `usuario:senha@`, ou `None` quando não há o que remover. Credenciais
/// escritas como `{{variaveis}}` ficam.
fn strip_userinfo(url: &str) -> Option<String> {
    let head = &url[..url.find(['?', '#']).unwrap_or(url.len())];
    let start = head.find("://")? + 3;
    let authority = head[start..].split('/').next()?;
    let (userinfo, _) = authority.rsplit_once('@')?;
    // Sem senha, o próprio usuário costuma ser o token.
    let credential = match userinfo.split_once(':') {
        Some((_, password)) if !password.is_empty() => password,
        Some((user, _)) => user,
        None => userinfo,
    };
    if is_only_variables(credential) {
        return None;
    }
    let host = start + userinfo.len() + 1;
    Some(format!("{}{}", &url[..start], &url[host..]))
}

/// Trata um `nome=valor`, mantendo o nome como foi escrito.
fn sanitize_pair(
    pair: &str,
    in_fragment: bool,
    auth_names: &[String],
    location: &str,
    export: &mut SanitizedExport,
) -> String {
    let Some((name, value)) = pair.split_once('=') else {
        return pair.to_owned();
    };
    // Num fragmento, o que vem antes do último `?` é a rota, não parte do nome.
    let checked = match name.rsplit_once('?') {
        Some((_, after_route)) if in_fragment => after_route,
        _ => name,
    };
    if is_sensitive_query_name(checked, auth_names)
        && !keep_sensitive_value(value, location, export)
    {
        // Sem decodificar: o preparo do envio trata `%7B%7Bx%7D%7D` como texto literal.
        return format!("{name}=");
    }
    pair.to_owned()
}

/// Regra comum aos valores nomeados como sensíveis: referências ao cofre e valores feitos só de
/// `{{variáveis}}` ficam; o restante é esvaziado. Devolve `false` quando o valor deve ser apagado.
fn keep_sensitive_value(value: &str, location: &str, export: &mut SanitizedExport) -> bool {
    if is_header_reference(&percent_decode(value)) {
        export.preserved_references += 1;
        true
    } else if is_only_variables(value) {
        true
    } else {
        record_removal(location, export);
        false
    }
}

/// Esvazia valores de texto nomeados como sensíveis em um `upload` multipart, preservando nomes e
/// campos de arquivo como no corpo de formulário.
fn sanitize_upload(
    upload: &mut Value,
    auth_names: &[String],
    location: &str,
    export: &mut SanitizedExport,
) {
    let Some(fields) = upload
        .as_object_mut()
        .filter(|fields| fields.get("type").and_then(Value::as_str) == Some("multipart"))
        .and_then(|fields| fields.get_mut("fields"))
        .and_then(Value::as_array_mut)
    else {
        return;
    };
    for (index, field) in fields.iter_mut().enumerate() {
        let Some(field) = field.as_object_mut() else {
            continue;
        };
        let sensitive = field.get("type").and_then(Value::as_str) == Some("text")
            && field
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|name| is_sensitive_query_name(name, auth_names));
        if !sensitive {
            continue;
        }
        let Some(Value::String(value)) = field.get_mut("value") else {
            continue;
        };
        let location = format!("{location}.fields[{index}].value");
        if !keep_sensitive_value(value, &location, export) {
            value.clear();
        }
    }
}

fn is_sensitive_query_name(raw: &str, auth_names: &[String]) -> bool {
    // `# ` marca uma linha desativada.
    let name = raw.trim().trim_start_matches('#').trim();
    let decoded = percent_decode(name);
    [name, decoded.trim()].into_iter().any(|name| {
        is_sensitive_variable_name(name)
            || is_sensitive_header_name(name)
            || is_presigned_query_name(name)
            || auth_names
                .iter()
                .any(|custom| !custom.is_empty() && name.eq_ignore_ascii_case(custom))
    })
}

/// Nomes de parâmetros de URLs pré-assinadas que carregam assinatura ou credencial.
const PRESIGNED_QUERY_NAMES: [&str; 7] = [
    "X-Amz-Signature",
    "X-Amz-Security-Token",
    "X-Amz-Credential",
    "X-Goog-Signature",
    "X-Goog-Credential",
    "sig",
    "Signature",
];

/// Compara o nome inteiro, sem diferenciar maiúsculas, para `sig` não atingir `design`.
fn is_presigned_query_name(name: &str) -> bool {
    PRESIGNED_QUERY_NAMES
        .iter()
        .any(|presigned| name.eq_ignore_ascii_case(presigned))
}

/// Decodifica `%XX` e `+` só para comparar; o texto exportado continua como foi escrito.
fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |index: usize| {
        bytes
            .get(index)
            .and_then(|&byte| char::from(byte).to_digit(16))
    };
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match (bytes[index], hex(index + 1), hex(index + 2)) {
            (b'%', Some(high), Some(low)) => {
                decoded.push((high * 16 + low) as u8);
                index += 3;
                continue;
            }
            (b'+', ..) => decoded.push(b' '),
            (byte, ..) => decoded.push(byte),
        }
        index += 1;
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// Preserva `auth_value` formado só por `{{variáveis}}`, com ou sem o esquema Bearer/Basic.
/// Valores literais ou mistos continuam sendo esvaziados.
fn sanitize_auth_value(value: &mut Value, location: &str, export: &mut SanitizedExport) {
    if value.as_str().is_some_and(is_auth_variable_reference) {
        return;
    }
    sanitize_value(value, true, location, export);
}

fn is_auth_variable_reference(value: &str) -> bool {
    let value = value.trim();
    if is_only_variables(value) {
        return true;
    }
    value.split_once(' ').is_some_and(|(scheme, rest)| {
        (scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic"))
            && is_only_variables(rest)
    })
}

/// Indica um valor vazio ou formado só por `{{variaveis}}`, sem texto literal.
fn is_only_variables(value: &str) -> bool {
    let mut rest = value.trim();
    while let Some((name, tail)) = rest
        .strip_prefix("{{")
        .and_then(|after| after.split_once("}}"))
    {
        if name.contains(['{', '}']) {
            return false;
        }
        rest = tail.trim_start();
    }
    rest.is_empty()
}

fn sanitize_headers(
    headers: &mut Value,
    custom_headers: &[String],
    location: &str,
    export: &mut SanitizedExport,
) {
    // Em cabeçalhos o `-` faz o papel do `_` dos nomes de variáveis (`X-Access-Key`).
    let is_sensitive = |name: &str| {
        is_sensitive_header(name, custom_headers)
            || is_sensitive_variable_name(&name.replace('-', "_"))
    };
    match headers {
        Value::String(text) => {
            let mut sanitized = Vec::new();
            for line in text.lines() {
                let Some((name, raw)) = split_header_line(line) else {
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

/// Separa `Nome: valor`, inclusive em linha desativada com `#`.
pub(crate) fn split_header_line(line: &str) -> Option<(&str, &str)> {
    let (name, value) = line.split_once(':')?;
    Some((name.trim().trim_start_matches('#').trim(), value.trim()))
}

/// Cabeçalho conhecido como sensível ou nomeado por uma regra "API key no header".
pub(crate) fn is_sensitive_header(name: &str, custom_headers: &[String]) -> bool {
    is_sensitive_header_name(name)
        || custom_headers
            .iter()
            .any(|custom| name.trim().eq_ignore_ascii_case(custom))
}

pub(crate) fn is_header_reference(raw: &str) -> bool {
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
