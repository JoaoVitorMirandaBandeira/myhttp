//! Conversão entre o `Workspace` salvo em arquivo e o estado editável da janela.
//!
//! Nada aqui depende do GPUI. Um campo que não mudou na janela mantém no arquivo o texto
//! original; o que o núcleo não representa é recusado em vez de descartado.

use std::{collections::BTreeMap, ffi::OsString, io, path::PathBuf};

use myhttp_core::{
    AuthType, BodyType, Collection, Environment, Request, Workspace, WorkspaceError,
};
use serde_json::{Value, json};

use crate::{HttpMethod, body::BodyKind, demo::EXAMPLES};

mod drafts;
mod history;
mod import;
mod preview;
mod scopes;
mod structure;
mod upload;
mod vault;

pub use drafts::{DraftState, Edit, new_id};
pub use history::{
    Dispatch, Listing, Recording, Snapshot, environment_warning, load_history, prune_history,
};
pub use import::{Import, Summary, read_import};
pub use preview::{EffectiveAuth, Inspected, Screen, sensitive_header, sensitive_name};
pub use scopes::{
    AUTH_KINDS, AuthFields, ScopeForm, apply_scope, auth_label, collect_variables, recall_auth,
    scope_target, uses_name,
};
pub use structure::{Change, Destination, Direction, MovedFolder, NodeRef};
pub use upload::{MultipartKind, MultipartRow, UploadPreview, UploadPreviewField, inspect_path};
pub use vault::{FROM_VAULT, Prepared, from_vault, simulated_vault, system_vault};

/// Chaves deste programa nos campos `extra` do formato v2.
const DESCRIPTIONS: &str = "desktop_descriptions";
const DISABLED: &str = "desktop_disabled_variables";
const SECRETS: &str = "desktop_secret_variables";
const REDACTED_DRAFT: &str = "desktop_redacted_draft";
const FOLDER_SEP: &str = " / ";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub key: String,
    pub value: String,
    pub description: String,
    pub enabled: bool,
    /// Chave ou valor digitados na tabela, e não na URL. Não é gravado.
    pub from_table: bool,
}

/// A tabela é refeita quando o texto de origem muda. Um par que continua igual mantém a
/// origem que tinha; os outros ficam com `default`.
pub fn keep_origins(previous: &[Row], next: &mut [Row], default: bool) {
    let mut left: Vec<&Row> = previous.iter().collect();
    for row in next {
        row.from_table = left
            .iter()
            .position(|old| old.key == row.key && old.value == row.value)
            .map_or(default, |at| left.remove(at).from_table);
    }
}

impl Row {
    fn new(key: &str, value: &str) -> Self {
        Self {
            key: key.to_owned(),
            value: value.to_owned(),
            description: String::new(),
            enabled: true,
            from_table: false,
        }
    }

    fn is_blank(&self) -> bool {
        self.key.is_empty() && self.value.is_empty() && self.description.is_empty()
    }
}

/// O que a janela mostra de uma requisição.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Form {
    pub name: String,
    pub method: String,
    pub url: String,
    pub params: Vec<Row>,
    pub headers: Vec<Row>,
    pub body_kind: BodyKind,
    /// Índice do formato raw na janela: 0 é JSON e 1 é Texto.
    pub raw_format: usize,
    pub raw: String,
    pub urlencoded: Vec<Row>,
    pub file_path: String,
    pub multipart: Vec<MultipartRow>,
    pub auth: AuthType,
    pub token: String,
    /// Usuário do Basic ou nome da API key.
    pub auth_name: String,
    /// Senha do Basic ou valor da API key.
    pub auth_value: String,
}

impl Form {
    pub fn auth_fields(&self) -> AuthFields {
        AuthFields {
            token: self.token.clone(),
            name: self.auth_name.clone(),
            value: self.auth_value.clone(),
        }
    }
}

/// Parâmetros da query como a janela os lê: texto cru, sem decodificar. O fragmento,
/// que não é enviado, fica de fora.
pub fn query_pairs(url: &str) -> impl Iterator<Item = (&str, &str)> {
    let url = url.split_once('#').map_or(url, |(url, _)| url);
    url.split_once('?')
        .into_iter()
        .flat_map(|(_, query)| query.split('&'))
        .filter(|part| !part.is_empty())
        .map(|part| part.split_once('=').unwrap_or((part, "")))
}

/// Troca a query da URL pela montada na tabela, mantendo o fragmento no fim. Um `#` vindo
/// da tabela é escapado para não ser lido como fragmento na edição seguinte.
pub fn url_with_query(url: &str, query: &str) -> String {
    let (head, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let base = head.split_once('?').map_or(head, |(base, _)| base);
    if query.is_empty() {
        format!("{base}{fragment}")
    } else {
        format!("{base}?{}{fragment}", query.replace('#', "%23"))
    }
}

/// Mesma separação de linhas do núcleo: `# ` não desativa nada e uma linha sem separador
/// não tem nome.
fn lines_to_rows(text: &str, separator: char) -> Vec<Row> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let (key, value) = line.split_once(separator).unwrap_or(("", line));
            let value = if separator == ':' {
                value.trim_start()
            } else {
                value
            };
            Row::new(key.trim(), value)
        })
        .collect()
}

/// Codifica um texto para a URL, sem tocar nas referências `{{variável}}`.
fn encode_outside_references(text: &str, encode: impl Fn(char) -> bool) -> String {
    let mut output = String::new();
    let mut rest = text;
    loop {
        let reference = rest
            .find("{{")
            .and_then(|start| rest[start..].find("}}").map(|end| (start, start + end + 2)));
        let (plain, kept, next) = match reference {
            Some((start, end)) => (&rest[..start], &rest[start..end], &rest[end..]),
            None => (rest, "", ""),
        };
        for ch in plain.chars() {
            if encode(ch) {
                let mut bytes = [0; 4];
                for byte in ch.encode_utf8(&mut bytes).bytes() {
                    output.push_str(&format!("%{byte:02X}"));
                }
            } else {
                output.push(ch);
            }
        }
        output.push_str(kept);
        if next.is_empty() {
            return output;
        }
        rest = next;
    }
}

/// O núcleo recusa espaço, caractere de controle e barra invertida no endereço.
fn unsafe_in_url(ch: char) -> bool {
    ch == ' ' || ch == '\\' || ch.is_ascii_control()
}

/// O núcleo codifica `params` e os acrescenta à query da URL. A janela mostra tudo na URL.
fn merged_url(url: &str, params: &str) -> String {
    let rows = lines_to_rows(params, '=');
    if rows.is_empty() {
        return url.to_owned();
    }
    let encode = |text: &str, key: bool| {
        encode_outside_references(text, |ch| {
            unsafe_in_url(ch) || matches!(ch, '%' | '&' | '#' | '+') || (key && ch == '=')
        })
    };
    let extra = rows
        .iter()
        .map(|row| {
            let (key, value) = (encode(&row.key, true), encode(&row.value, false));
            if value.is_empty() && !key.is_empty() {
                key
            } else {
                format!("{key}={value}")
            }
        })
        .collect::<Vec<_>>()
        .join("&");
    let (head, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let glue = if !head.contains('?') {
        "?"
    } else if head.ends_with(['?', '&']) {
        ""
    } else {
        "&"
    };
    format!("{head}{glue}{extra}{fragment}")
}

/// Desfaz a codificação da URL fora das referências, para o texto de `params`, que o
/// núcleo volta a codificar.
fn decode_outside_references(text: &str) -> Option<String> {
    let mut output = String::new();
    let mut rest = text;
    loop {
        let reference = rest
            .find("{{")
            .and_then(|start| rest[start..].find("}}").map(|end| (start, start + end + 2)));
        let (plain, kept, next) = match reference {
            Some((start, end)) => (&rest[..start], &rest[start..end], &rest[end..]),
            None => (rest, "", ""),
        };
        let mut bytes = Vec::new();
        let mut index = 0;
        while let Some(&byte) = plain.as_bytes().get(index) {
            let escaped = (byte == b'%')
                .then(|| plain.get(index + 1..index + 3))
                .flatten()
                .filter(|hex| hex.bytes().all(|digit| digit.is_ascii_hexdigit()))
                .and_then(|hex| u8::from_str_radix(hex, 16).ok());
            match escaped {
                Some(decoded) => {
                    bytes.push(decoded);
                    index += 3;
                }
                None => {
                    bytes.push(if byte == b'+' { b' ' } else { byte });
                    index += 1;
                }
            }
        }
        output.push_str(&String::from_utf8(bytes).ok()?);
        output.push_str(kept);
        if next.is_empty() {
            return Some(output);
        }
        rest = next;
    }
}

/// Divide a URL da tela em endereço e `params`. Vai para `params` a linha com variável que
/// veio da tabela ou cuja chave já estava lá, e os literais novos depois da primeira delas.
/// O que foi escrito direto na URL, agora ou no arquivo, continua cru.
///
/// `from_table` e a ordem devolvida, que é a das linhas depois de gravadas, contam só as
/// linhas não vazias da query.
fn split_params(
    url: &str,
    original: &Request,
    from_table: &[bool],
) -> Result<(String, String, Vec<usize>), String> {
    let has_reference = |text: &str| text.contains("{{");
    let keys: Vec<String> = lines_to_rows(&original.params, '=')
        .into_iter()
        .map(|row| row.key)
        .collect();
    let written = encode_outside_references(&original.url, unsafe_in_url);
    let mut written: Vec<_> = query_pairs(&written).collect();
    let mut kept = Vec::new();
    let mut params = Vec::new();
    let (mut kept_order, mut params_order) = (Vec::new(), Vec::new());
    let mut seen = 0;
    for (key, value) in query_pairs(url) {
        let at = (!key.is_empty() || !value.is_empty()).then_some(seen);
        seen += usize::from(at.is_some());
        let typed_in_table = at.is_some_and(|at| from_table.get(at) == Some(&true));
        let written_at = written.iter().position(|&pair| pair == (key, value));
        if let Some(at) = written_at {
            written.remove(at);
        }
        let reference = has_reference(key) || has_reference(value);
        let raw = written_at.is_some()
            || (reference
                && !(typed_in_table
                    || decode_outside_references(key).is_some_and(|key| keys.contains(&key))));
        // Antes da primeira linha de `params`, os literais também ficam na URL.
        if raw || (!reference && params.is_empty()) {
            kept.push(if value.is_empty() {
                key.to_owned()
            } else {
                format!("{key}={value}")
            });
            kept_order.extend(at);
            continue;
        }
        let decoded = decode_outside_references(key).zip(decode_outside_references(value));
        let (key, value) = decoded
            .filter(|(key, value)| {
                !key.is_empty()
                    && !key.contains('=')
                    && !format!("{key}{value}").contains(['\n', '\r'])
            })
            .ok_or_else(|| {
                format!("O parâmetro \"{key}\" não pode ser gravado junto dos que usam variáveis.")
            })?;
        params.push(format!("{key}={value}"));
        params_order.extend(at);
    }
    if params.is_empty() {
        return Ok((url.to_owned(), String::new(), kept_order));
    }
    kept_order.append(&mut params_order);
    let (head, fragment) = url.split_at(url.find('#').unwrap_or(url.len()));
    let base = head.split_once('?').map_or(head, |(base, _)| base);
    let kept = kept.join("&");
    let glue = if kept.is_empty() { "" } else { "?" };
    let url = format!("{base}{glue}{kept}{fragment}");
    Ok((url, params.join("\n"), kept_order))
}

fn describe(rows: &mut [Row], request: &Request, list: &str) {
    let saved = request
        .extra
        .get(DESCRIPTIONS)
        .and_then(|value| value.get(list));
    for (index, row) in rows.iter_mut().filter(|row| !row.is_blank()).enumerate() {
        if let Some(text) = saved
            .and_then(|list| list.get(index))
            .and_then(Value::as_str)
        {
            row.description = text.to_owned();
        }
    }
}

pub fn new_request() -> Request {
    Request {
        id: String::new(),
        name: "Nova requisição".to_owned(),
        method: "GET".to_owned(),
        url: "{{baseUrl}}/".to_owned(),
        headers: String::new(),
        params: String::new(),
        body_type: BodyType::None,
        body: String::new(),
        upload: None,
        auth_type: AuthType::None,
        auth_name: String::new(),
        auth_value: String::new(),
        folder: String::new(),
        variables: BTreeMap::new(),
        extra: BTreeMap::new(),
    }
}

pub fn form_from_request(request: &Request) -> Form {
    let url = merged_url(&request.url, &request.params);
    let mut params: Vec<_> = query_pairs(&url)
        .map(|(key, value)| Row::new(key, value))
        .collect();
    describe(&mut params, request, "params");
    let mut headers = lines_to_rows(&request.headers, ':');
    describe(&mut headers, request, "headers");
    let mut urlencoded = Vec::new();
    let mut file_path = String::new();
    let mut multipart = Vec::new();
    let (body_kind, raw_format, raw) = match request.body_type {
        BodyType::None => {
            let (kind, path, rows) = upload::read_upload(request);
            file_path = path;
            multipart = rows;
            let raw = if kind == BodyKind::None {
                request.body.clone()
            } else {
                String::new()
            };
            (kind, 0, raw)
        }
        BodyType::Json => (BodyKind::Raw, 0, request.body.clone()),
        BodyType::Text => (BodyKind::Raw, 1, request.body.clone()),
        BodyType::Form => {
            urlencoded = lines_to_rows(&request.body, '=');
            describe(&mut urlencoded, request, "urlencoded");
            (BodyKind::UrlEncoded, 0, String::new())
        }
    };
    let auth = scopes::read_auth(request.auth_type, &request.auth_name, &request.auth_value);
    Form {
        name: request.name.clone(),
        method: HttpMethod::parse(&request.method)
            .map_or_else(|_| "GET".to_owned(), |method| method.as_str().to_owned()),
        url,
        params,
        headers,
        body_kind,
        raw_format,
        raw,
        urlencoded,
        file_path,
        multipart,
        auth: request.auth_type,
        token: auth.token,
        auth_name: auth.name,
        auth_value: auth.value,
    }
}

/// Parte das linhas que vai para o texto do arquivo.
fn content(rows: &[Row]) -> Vec<(&str, &str, bool)> {
    rows.iter()
        .filter(|row| !row.is_blank())
        .map(|row| (row.key.as_str(), row.value.as_str(), row.enabled))
        .collect()
}

fn descriptions(rows: &[Row]) -> Vec<&str> {
    rows.iter()
        .filter(|row| !row.is_blank())
        .map(|row| row.description.as_str())
        .collect()
}

fn check_rows(rows: &[Row], place: &str, separator: Option<char>) -> Result<(), String> {
    for row in rows.iter().filter(|row| !row.is_blank()) {
        if !row.enabled {
            return Err(format!(
                "Há uma linha desativada em {place}. O formato do arquivo a enviaria mesmo assim; ative ou remova a linha."
            ));
        }
        if row.key.trim().is_empty() {
            return Err(format!(
                "Há uma linha sem nome em {place}. Preencha o nome ou remova a linha."
            ));
        }
        if let Some(separator) = separator.filter(|&separator| row.key.contains(separator)) {
            return Err(format!(
                "Um nome em {place} contém \"{separator}\" e mudaria de sentido no arquivo."
            ));
        }
    }
    Ok(())
}

fn join_rows(rows: &[Row], separator: &str) -> String {
    rows.iter()
        .filter(|row| !row.is_blank())
        .map(|row| format!("{}{separator}{}", row.key, row.value))
        .collect::<Vec<_>>()
        .join("\n")
}

fn set_descriptions(request: &mut Request, list: &str, rows: &[Row]) {
    let mut map = request
        .extra
        .get(DESCRIPTIONS)
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let values = descriptions(rows);
    if values.iter().all(|value| value.is_empty()) {
        map.remove(list);
    } else {
        map.insert(list.to_owned(), json!(values));
    }
    if map.is_empty() {
        request.extra.remove(DESCRIPTIONS);
    } else {
        request.extra.insert(DESCRIPTIONS.to_owned(), map.into());
    }
}

/// Aplica o que a janela mostra sobre a requisição salva, ou explica por que não pode.
pub fn apply_form(original: &Request, form: &Form) -> Result<Request, String> {
    let loaded = form_from_request(original);
    let mut request = original.clone();

    if form.name != loaded.name {
        if form.name.trim().is_empty() {
            return Err("Informe um nome para a requisição.".to_owned());
        }
        request.name = form.name.clone();
    }
    if form.method != loaded.method {
        request.method = form.method.clone();
    }

    // As linhas na ordem em que o arquivo as devolverá, que é a das descrições.
    let mut params = form.params.clone();
    if form.url != loaded.url || content(&form.params) != content(&loaded.params) {
        check_rows(&form.params, "parâmetros", None)?;
        let table = content(&form.params)
            .into_iter()
            .map(|(key, value, _)| (key, value));
        if !query_pairs(&form.url)
            .filter(|(key, value)| !key.is_empty() || !value.is_empty())
            .eq(table)
        {
            return Err(
                "Os parâmetros da tabela não batem com a URL. Em valores, escreva & como %26 e # como %23."
                    .to_owned(),
            );
        }
        let query = |url: &str| url.split_once('?').map(|(_, query)| query.to_owned());
        if query(&form.url) == query(&loaded.url)
            && !original.params.trim().is_empty()
            && !original.url.contains('#')
        {
            // Só o endereço mudou: `params` continua como estava no arquivo.
            let base = form.url.split('?').next().unwrap_or_default().trim();
            let suffix = original.url.find('?').map_or("", |at| &original.url[at..]);
            request.url = encode_outside_references(base, unsafe_in_url) + suffix;
        } else {
            // A query passa a ficar na URL, para não sair duplicada. Só vai para `params` o
            // que tem variável e não foi escrito na URL, para o núcleo codificar depois de
            // resolver.
            let url = encode_outside_references(form.url.trim(), unsafe_in_url);
            let rows: Vec<&Row> = form.params.iter().filter(|row| !row.is_blank()).collect();
            let from_table: Vec<bool> = rows.iter().map(|row| row.from_table).collect();
            let order;
            (request.url, request.params, order) = split_params(&url, original, &from_table)?;
            params = order.into_iter().map(|at| rows[at].clone()).collect();
        }
    }

    if content(&form.headers) != content(&loaded.headers) {
        check_rows(&form.headers, "cabeçalhos", Some(':'))?;
        request.headers = join_rows(&form.headers, ": ");
    }

    let kind_changed = form.body_kind != loaded.body_kind || form.raw_format != loaded.raw_format;
    // O editor pode trocar o fim de linha; isso sozinho não reescreve o corpo.
    let raw_changed = form.raw.replace("\r\n", "\n") != loaded.raw.replace("\r\n", "\n");
    match form.body_kind {
        BodyKind::None => {
            request.body_type = BodyType::None;
            request.upload = None;
            if raw_changed {
                request.body = form.raw.clone();
            }
        }
        BodyKind::Raw => {
            request.body_type = match form.raw_format {
                0 => BodyType::Json,
                1 => BodyType::Text,
                _ => {
                    return Err(
                        "O arquivo só representa corpo raw em JSON ou Texto. Troque o formato para salvar."
                            .to_owned(),
                    );
                }
            };
            request.upload = None;
            if kind_changed || raw_changed {
                request.body = form.raw.clone();
            }
        }
        BodyKind::UrlEncoded => {
            request.body_type = BodyType::Form;
            request.upload = None;
            if kind_changed || content(&form.urlencoded) != content(&loaded.urlencoded) {
                check_rows(&form.urlencoded, "corpo urlencoded", Some('='))?;
                request.body = join_rows(&form.urlencoded, "=");
            }
            if descriptions(&form.urlencoded) != descriptions(&loaded.urlencoded) {
                set_descriptions(&mut request, "urlencoded", &form.urlencoded);
            }
        }
        BodyKind::FormData | BodyKind::Binary => {
            request.body_type = BodyType::None;
            request.body.clear();
            if kind_changed
                || form.file_path != loaded.file_path
                || form.multipart != loaded.multipart
            {
                request.upload = upload::write_upload(form)?;
            }
        }
        BodyKind::GraphQl => {
            return Err(format!(
                "Corpo {} ainda não pode ser salvo. A requisição não foi gravada.",
                form.body_kind.label()
            ));
        }
    }

    let auth = form.auth_fields();
    if form.auth != loaded.auth || scopes::auth_differs(form.auth, &auth, &loaded.auth_fields()) {
        request.auth_type = form.auth;
        scopes::write_auth(
            form.auth,
            &auth,
            &mut request.auth_name,
            &mut request.auth_value,
        );
    }

    for (list, new, old) in [
        ("params", &params, &loaded.params),
        ("headers", &form.headers, &loaded.headers),
    ] {
        if descriptions(new) != descriptions(old) {
            set_descriptions(&mut request, list, new);
        }
    }
    Ok(request)
}

/// A mesma regra dos nomes que `{{nome}}` reconhece: não pode ficar vazio, ter espaço nas
/// pontas nem conter aspas duplas, chaves ou quebra de linha.
pub fn variable_name_error(name: &str) -> Option<String> {
    let reason = if name.trim().is_empty() {
        "não pode ficar vazio"
    } else if name.contains(['{', '}', '"', '\n', '\r']) {
        "não pode conter aspas duplas, chaves nem quebra de linha"
    } else if name.trim() != name {
        "não pode começar nem terminar com espaço"
    } else {
        return None;
    };
    Some(format!(
        "Nome de variável inválido em \"{name}\": {reason}."
    ))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Variable {
    pub name: String,
    pub value: String,
    pub enabled: bool,
    pub secret: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvForm {
    pub name: String,
    pub variables: Vec<Variable>,
}

/// O núcleo não conhece `extra`, então uma variável desativada fica fora de `variables`.
fn disabled_variables(environment: &Environment) -> Option<Vec<Variable>> {
    let Some(value) = environment.extra.get(DISABLED) else {
        return Some(Vec::new());
    };
    value
        .as_array()?
        .iter()
        .map(|item| {
            Some(Variable {
                name: item.get("name")?.as_str()?.to_owned(),
                value: item.get("value")?.as_str()?.to_owned(),
                enabled: false,
                secret: item.get("secret")?.as_bool()?,
            })
        })
        .collect()
}

pub fn env_form(environment: &Environment) -> EnvForm {
    let secrets = environment.extra.get(SECRETS).and_then(Value::as_array);
    let mut variables: Vec<_> = environment
        .variables
        .iter()
        .map(|(name, value)| Variable {
            name: name.clone(),
            value: value.clone(),
            enabled: true,
            secret: secrets.is_some_and(|list| list.iter().any(|item| item == name.as_str())),
        })
        .collect();
    variables.extend(disabled_variables(environment).unwrap_or_default());
    EnvForm {
        name: environment.name.clone(),
        variables,
    }
}

pub fn apply_env_form(original: &Environment, form: &EnvForm) -> Result<Environment, String> {
    if *form == env_form(original) {
        return Ok(original.clone());
    }
    if form.name.trim().is_empty() {
        return Err("Informe um nome para o ambiente.".to_owned());
    }
    if disabled_variables(original).is_none() {
        return Err(format!(
            "O campo {DISABLED} deste ambiente está em um formato desconhecido."
        ));
    }
    let mut environment = original.clone();
    environment.name = form.name.clone();
    environment.variables.clear();
    let mut disabled = Vec::new();
    let mut secrets = Vec::new();
    for variable in &form.variables {
        if variable.name.is_empty() {
            if variable.value.is_empty() {
                continue;
            }
            return Err("Há uma variável com valor e sem nome.".to_owned());
        }
        if let Some(error) = variable_name_error(&variable.name) {
            return Err(error);
        }
        if !variable.enabled {
            disabled.push(json!({
                "name": variable.name,
                "value": variable.value,
                "secret": variable.secret,
            }));
            continue;
        }
        if environment
            .variables
            .insert(variable.name.clone(), variable.value.clone())
            .is_some()
        {
            return Err(format!(
                "A variável \"{}\" está ativa mais de uma vez. Desative ou remova a repetida.",
                variable.name
            ));
        }
        if variable.secret {
            secrets.push(variable.name.clone());
        }
    }
    secrets.sort();
    for (key, list) in [(DISABLED, disabled), (SECRETS, json_strings(secrets))] {
        if list.is_empty() {
            environment.extra.remove(key);
        } else {
            environment.extra.insert(key.to_owned(), list.into());
        }
    }
    Ok(environment)
}

fn json_strings(values: Vec<String>) -> Vec<Value> {
    values.into_iter().map(Value::String).collect()
}

/// O núcleo não expõe o gerador de IDs; uma coleção descartável devolve um novo.
fn fresh_id() -> String {
    Workspace::default()
        .create_collection("id")
        .expect("nome de coleção não vazio")
}

pub fn new_environment() -> Environment {
    Environment {
        id: String::new(),
        name: "Novo ambiente".to_owned(),
        variables: BTreeMap::from([("baseUrl".to_owned(), String::new())]),
        extra: BTreeMap::new(),
    }
}

/// Workspace do primeiro uso, montado com os exemplos.
pub fn demo_workspace() -> Workspace {
    let mut workspace = Workspace::default();
    let collection = workspace
        .create_collection("Demo API")
        .expect("nome de coleção não vazio");
    let mut folders = Vec::new();
    for (index, example) in EXAMPLES.iter().enumerate() {
        if !folders.contains(&example.group) {
            folders.push(example.group);
            workspace
                .create_folder(&collection, example.group)
                .expect("pasta de exemplo válida");
        }
        let mut request = new_request();
        request.name = example.name.to_owned();
        request.method = example.method.to_owned();
        request.url = example.url.to_owned();
        request.headers = example.headers.to_owned();
        if !example.body.is_empty() {
            request.body_type = BodyType::Json;
            request.body = example.body.to_owned();
        }
        request.auth_type = AuthType::Bearer;
        request.auth_value = "{{token}}".to_owned();
        if index == 0 {
            request.extra.insert(
                DESCRIPTIONS.to_owned(),
                json!({ "params": ["Inclui limites da conta"] }),
            );
        }
        workspace
            .create_request(&collection, example.group, request)
            .expect("requisição de exemplo válida");
    }
    for (name, base_url, token) in [
        ("Local", "http://localhost:8080", Some("demo-token")),
        ("Produção", "https://api.exemplo.com", None),
    ] {
        let mut environment = new_environment();
        environment.id = fresh_id();
        environment.name = name.to_owned();
        environment
            .variables
            .insert("baseUrl".to_owned(), base_url.to_owned());
        if let Some(token) = token {
            environment
                .variables
                .insert("token".to_owned(), token.to_owned());
            environment
                .extra
                .insert(SECRETS.to_owned(), json!(["token"]));
        }
        workspace.environments.push(environment);
    }
    workspace.active_environment = workspace.environments[0].id.clone();
    workspace
}

/// Pasta da árvore lateral; a raiz representa a coleção.
#[derive(Debug, PartialEq, Eq)]
pub struct Node {
    pub name: String,
    pub path: String,
    pub folders: Vec<Node>,
    /// Posições em `Collection::requests`.
    pub requests: Vec<usize>,
}

impl Node {
    fn new(name: &str, path: String) -> Self {
        Self {
            name: name.to_owned(),
            path,
            folders: Vec::new(),
            requests: Vec::new(),
        }
    }

    /// Devolve a pasta do caminho, criando as que faltarem.
    fn folder(&mut self, path: &str) -> &mut Node {
        let mut node = self;
        for name in path.split(FOLDER_SEP).filter(|name| !name.is_empty()) {
            let index = match node.folders.iter().position(|folder| folder.name == name) {
                Some(index) => index,
                None => {
                    let path = if node.path.is_empty() {
                        name.to_owned()
                    } else {
                        format!("{}{FOLDER_SEP}{name}", node.path)
                    };
                    node.folders.push(Node::new(name, path));
                    node.folders.len() - 1
                }
            };
            node = &mut node.folders[index];
        }
        node
    }
}

fn tree(collection: &Collection) -> Node {
    // Isolar a coleção evita o erro de ID repetido em `list_folders`.
    let alone = Workspace {
        collections: vec![collection.clone()],
        ..Workspace::default()
    };
    let mut root = Node::new(&collection.name, String::new());
    for folder in alone.list_folders(&collection.id).unwrap_or_default() {
        root.folder(&folder.path);
    }
    for (index, request) in collection.requests.iter().enumerate() {
        root.folder(&request.folder).requests.push(index);
    }
    root
}

/// Caminho do arquivo: o argumento, ou `desktop.json` no diretório de dados do usuário.
pub fn file_path(
    argument: Option<OsString>,
    data_home: Option<OsString>,
    home: Option<OsString>,
) -> Option<PathBuf> {
    if let Some(argument) = argument {
        return Some(argument.into());
    }
    let absolute =
        |value: Option<OsString>| value.map(PathBuf::from).filter(|path| path.is_absolute());
    absolute(data_home)
        .or_else(|| absolute(home).map(|home| home.join(".local/share")))
        .map(|data| data.join("myhttp/desktop.json"))
}

/// Qual ambiente ativo gravar junto.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Active {
    Keep,
    Id(String),
    /// O ambiente que está sendo salvo.
    Saved,
}

/// O último estado lido ou gravado do arquivo. Edições não salvas ficam só na janela.
pub struct Store {
    path: Option<PathBuf>,
    workspace: Workspace,
    tree: Vec<Node>,
    on_disk: bool,
    load_error: Option<String>,
}

impl Store {
    pub fn open(path: Option<PathBuf>) -> Self {
        let (workspace, on_disk, load_error) = match path.as_deref() {
            None => (
                Workspace::default(),
                false,
                Some(
                    "Sem diretório de dados (XDG_DATA_HOME ou HOME). O salvamento está bloqueado."
                        .to_owned(),
                ),
            ),
            Some(path) => match Workspace::load(path) {
                Ok(workspace) => (workspace, true, None),
                Err(WorkspaceError::Read(error)) if error.kind() == io::ErrorKind::NotFound => {
                    (demo_workspace(), false, None)
                }
                Err(error) => (
                    Workspace::default(),
                    false,
                    Some(format!(
                        "Erro ao abrir {}: {error} O salvamento está bloqueado para não sobrescrever o arquivo.",
                        path.display()
                    )),
                ),
            },
        };
        Self {
            path,
            tree: workspace.collections.iter().map(tree).collect(),
            workspace,
            on_disk,
            load_error,
        }
    }

    pub fn workspace(&self) -> &Workspace {
        &self.workspace
    }

    pub fn tree(&self) -> &[Node] {
        &self.tree
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    /// Salva um ambiente e devolve sua posição.
    pub fn save_environment(
        &mut self,
        position: Option<usize>,
        form: &EnvForm,
        active: Active,
    ) -> Result<usize, String> {
        let mut next = self.workspace.clone();
        let position = match position {
            Some(position) => {
                let environment = next
                    .environments
                    .get_mut(position)
                    .ok_or("Ambiente não encontrado.")?;
                *environment = apply_env_form(environment, form)?;
                position
            }
            None => {
                let mut environment = apply_env_form(&new_environment(), form)?;
                environment.id = fresh_id();
                next.environments.push(environment);
                next.environments.len() - 1
            }
        };
        match active {
            Active::Keep => {}
            Active::Id(id) => next.active_environment = id,
            Active::Saved => next.active_environment = next.environments[position].id.clone(),
        }
        self.write(next)?;
        Ok(position)
    }

    pub fn save_active_environment(&mut self, id: String) -> Result<(), String> {
        let mut next = self.workspace.clone();
        next.active_environment = id;
        self.write(next)
    }

    fn write(&mut self, next: Workspace) -> Result<(), String> {
        if let Some(error) = &self.load_error {
            return Err(error.clone());
        }
        let path = self.path.as_deref().ok_or("Sem arquivo para salvar.")?;
        match Workspace::load(path) {
            Ok(disk) if self.on_disk && disk == self.workspace => next.save(path),
            Ok(_) => {
                return Err(format!(
                    "{} mudou no disco depois de aberto. Nada foi gravado; reabra o myhttp.",
                    path.display()
                ));
            }
            Err(WorkspaceError::Read(error)) if error.kind() == io::ErrorKind::NotFound => {
                next.save_new(path)
            }
            Err(error) => return Err(format!("{error} Nada foi gravado.")),
        }
        .map_err(|error| error.to_string())?;
        // A base de comparação é sempre o que o arquivo devolve.
        self.workspace = Workspace::load(path).unwrap_or(next);
        self.tree = self.workspace.collections.iter().map(tree).collect();
        self.on_disk = true;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
