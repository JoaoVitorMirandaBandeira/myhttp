//! Conversão entre o `Workspace` salvo em arquivo e o estado editável da janela.
//!
//! Nada aqui depende do GPUI. Um campo que não mudou na janela mantém no arquivo o texto
//! original; o que o núcleo não representa é recusado em vez de descartado.

use std::{collections::BTreeMap, ffi::OsString, io, path::PathBuf};

use myhttp_core::{
    AuthType, BodyType, Collection, Environment, GraphQl, Request, Workspace, WorkspaceError,
    is_variable_name, read_pair_lines, write_pair_line,
};
use serde_json::{Value, json};

use crate::{HttpMethod, body::BodyKind, demo::EXAMPLES};

mod curl;
mod drafts;
pub mod export;
mod history;
mod import;
mod oauth;
mod preview;
mod scopes;
mod scripts;
mod structure;
mod upload;
mod vault;

pub use drafts::{DraftState, Edit, new_id};
pub use history::{
    Dispatch, Listing, Recording, Snapshot, environment_warning, load_history, prune_history,
    saved_exchange,
};
pub use import::{Import, Summary, read_import, read_import_folder};
pub use oauth::{FlowKind, Profile};
pub use preview::{
    EffectiveAuth, GraphQlPreview, InheritedView, Inspected, MASK, Scopes, Screen, UsedVariable,
    fake_examples, sensitive_header, sensitive_name,
};
pub use scopes::{
    AUTH_KINDS, AuthFields, ScopeForm, apply_scope, auth_label, collect_variables, recall_auth,
    scope_target, scope_unsaved, uses_name,
};
#[cfg(test)]
pub use scripts::ScriptTest;
pub use scripts::{
    EnvChange, Phase, ScriptFailure, ScriptJob, ScriptPlan, ScriptReport, ScriptResult, ScriptRun,
    apply_script_request, has_scripts, is_blank_script, run_script, script_request,
};
pub use structure::{Change, Destination, Direction, MovedFolder, NodeRef, tree_path};
pub use upload::{
    MultipartKind, MultipartRow, UploadPathIssue, UploadPreview, UploadPreviewField, inspect_path,
};
#[cfg(test)]
pub use vault::test_vault;
pub use vault::{
    FROM_VAULT, Outgoing, Prepared, SaveError, can_save, from_session, from_vault, replace_saved,
    save_literal, save_session, shared_keyring, shared_vault, system_vault,
};

/// Chaves deste programa nos campos `extra` do formato v2.
const DESCRIPTIONS: &str = "desktop_descriptions";
const DISABLED: &str = "desktop_disabled_variables";
const SECRETS: &str = "desktop_secret_variables";
/// Marcador de rascunhos da versão anterior, que guardava sem o segredo que o arquivo ainda
/// não tinha. Só é mantido em rascunhos que já o têm, até a requisição ser salva; nunca
/// chega a ela.
const REDACTED_DRAFT: &str = "desktop_redacted_draft";
pub(crate) const FOLDER_SEP: &str = " / ";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    pub key: String,
    pub value: String,
    pub description: String,
    pub enabled: bool,
    /// Chave ou valor digitados na tabela, e não na URL. Não é gravado.
    pub from_table: bool,
    /// Escrito sem `=`, como `flag`. Vale só para parâmetros; `flag=` tem `=`, mesmo sem valor.
    pub bare: bool,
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

/// Para cada linha nova, a antiga que ela continua, como índice em `previous`. Antigas sem
/// chave e sem valor ficam de fora, como ficam do texto do lote. Primeiro pareia o começo e
/// o fim iguais, por chave e valor; no meio, a primeira antiga livre com a mesma chave.
pub fn continued(previous: &[Row], next: &[Row]) -> Vec<Option<usize>> {
    let same = |old: &Row, new: &Row| old.key == new.key && old.value == new.value;
    let old: Vec<usize> = (0..previous.len())
        .filter(|&at| !(previous[at].key.is_empty() && previous[at].value.is_empty()))
        .collect();
    let mut found = vec![None; next.len()];
    let mut taken = vec![false; old.len()];
    let start = old
        .iter()
        .zip(next)
        .take_while(|&(&at, new)| same(&previous[at], new))
        .count();
    for (slot, &at) in found.iter_mut().zip(&old).take(start) {
        *slot = Some(at);
    }
    taken.iter_mut().take(start).for_each(|flag| *flag = true);
    let (mut old_end, mut next_end) = (old.len(), next.len());
    while old_end > start
        && next_end > start
        && same(&previous[old[old_end - 1]], &next[next_end - 1])
    {
        old_end -= 1;
        next_end -= 1;
        found[next_end] = Some(old[old_end]);
        taken[old_end] = true;
    }
    for (j, new) in next.iter().enumerate().take(next_end).skip(start) {
        let free = (start..old_end).find(|&k| !taken[k] && previous[old[k]].key == new.key);
        if let Some(k) = free {
            taken[k] = true;
            found[j] = Some(old[k]);
        }
    }
    found
}

/// O texto da edição em lote não tem forma para `flag` sem `=`. Uma linha que continua
/// a antiga e ainda não tem valor mantém o `bare` dela.
pub fn carry_bare(previous: &[Row], next: &mut [Row]) {
    let found = continued(previous, next);
    for (row, at) in next.iter_mut().zip(found) {
        row.bare = row.value.is_empty() && at.is_some_and(|at| previous[at].bare);
    }
}

/// Query da URL para as linhas ativas com nome, na ordem da tabela. Uma linha sem `=`
/// sai só com o nome; as outras saem `nome=`, mesmo sem valor.
pub fn query_string(rows: &[Row]) -> String {
    rows.iter()
        .filter(|row| row.enabled && !row.key.is_empty())
        .map(|row| {
            if row.bare && row.value.is_empty() {
                row.key.clone()
            } else {
                format!("{}={}", row.key, row.value)
            }
        })
        .collect::<Vec<_>>()
        .join("&")
}

impl Row {
    fn new(key: &str, value: &str) -> Self {
        Self {
            key: key.to_owned(),
            value: value.to_owned(),
            description: String::new(),
            enabled: true,
            from_table: false,
            bare: false,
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
    /// Cabeçalhos herdados de coleção e pastas que a requisição desativa, pelo nome como está
    /// no arquivo. Só os que a janela mostra como herdados são alterados por ela.
    pub inherited_off: Vec<String>,
    pub body_kind: BodyKind,
    /// Índice do formato raw na janela: 0 é JSON e 1 é Texto.
    pub raw_format: usize,
    pub raw: String,
    /// Consulta GraphQL como está na tela. Só é gravada quando o tipo é GraphQL.
    pub graphql_query: String,
    /// Variáveis GraphQL como está na tela, em JSON. Vazias valem `{}`.
    pub graphql_variables: String,
    pub urlencoded: Vec<Row>,
    pub file_path: String,
    pub multipart: Vec<MultipartRow>,
    pub auth: AuthType,
    pub token: String,
    /// Usuário do Basic ou nome da API key.
    pub auth_name: String,
    /// Senha do Basic ou valor da API key.
    pub auth_value: String,
    /// Script antes do envio, como está no arquivo. Ainda não há editor: a janela só o devolve.
    pub script_before: String,
    /// Script depois da resposta, como está no arquivo.
    pub script_after: String,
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
    query_parts(url).map(|(key, value, _)| (key, value))
}

/// Como `query_pairs`, e se a parte tinha `=`: `flag` e `flag=` leem igual, mas não são iguais.
pub fn query_parts(url: &str) -> impl Iterator<Item = (&str, &str, bool)> {
    let url = url.split_once('#').map_or(url, |(url, _)| url);
    url.split_once('?')
        .into_iter()
        .flat_map(|(_, query)| query.split('&'))
        .filter(|part| !part.is_empty())
        .map(|part| match part.split_once('=') {
            Some((key, value)) => (key, value, true),
            None => (part, "", false),
        })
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

/// As linhas como o núcleo as lê, ativas e desativadas.
fn lines_to_rows(text: &str, separator: char) -> Vec<Row> {
    read_pair_lines(text, separator)
        .map(|line| Row {
            enabled: line.enabled,
            ..Row::new(line.name, line.value)
        })
        .collect()
}

/// As linhas de `params`, ativas e desativadas. Sem `=`, a linha é só o nome, que o núcleo
/// lê sem nome; aqui ela volta a ser o nome, com `bare`.
fn param_rows(text: &str) -> Vec<Row> {
    text.lines()
        .flat_map(|line| read_pair_lines(line, '=').map(move |pair| (line, pair)))
        .map(|(line, pair)| {
            if line.contains('=') {
                Row {
                    enabled: pair.enabled,
                    ..Row::new(pair.name, pair.value)
                }
            } else {
                Row {
                    enabled: pair.enabled,
                    bare: true,
                    ..Row::new(pair.value.trim(), "")
                }
            }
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

/// Nome (`key`) ou valor de `params` como aparece na URL.
fn encode_param(text: &str, key: bool) -> String {
    encode_outside_references(text, |ch| {
        unsafe_in_url(ch) || matches!(ch, '%' | '&' | '#' | '+') || (key && ch == '=')
    })
}

/// O núcleo codifica `params` e os acrescenta à query da URL. A janela mostra tudo na URL.
fn merged_url(url: &str, params: &str) -> String {
    let mut rows = param_rows(params);
    rows.retain(|row| row.enabled);
    if rows.is_empty() {
        return url.to_owned();
    }
    let extra = rows
        .iter()
        .map(|row| {
            let key = encode_param(&row.key, true);
            if row.bare {
                key
            } else {
                format!("{key}={}", encode_param(&row.value, false))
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
    let keys: Vec<String> = param_rows(&original.params)
        .into_iter()
        .map(|row| row.key)
        .collect();
    let written = encode_outside_references(&original.url, unsafe_in_url);
    let mut written: Vec<_> = query_pairs(&written).collect();
    let mut kept = Vec::new();
    let mut params = Vec::new();
    let (mut kept_order, mut params_order) = (Vec::new(), Vec::new());
    let mut seen = 0;
    for (key, value, has_equals) in query_parts(url) {
        let at = (!key.is_empty() || !value.is_empty()).then_some(seen);
        seen += usize::from(at.is_some());
        let typed_in_table = at.is_some_and(|at| from_table.get(at) == Some(&true));
        let written_at = written.iter().position(|&pair| pair == (key, value));
        if let Some(at) = written_at {
            written.remove(at);
        }
        let reference = has_reference(key) || has_reference(value);
        // Sem `=` não vai para `params`, que só guarda linhas com `=`.
        let raw = written_at.is_some()
            || !has_equals
            || (reference
                && !(typed_in_table
                    || decode_outside_references(key).is_some_and(|key| keys.contains(&key))));
        // Antes da primeira linha de `params`, os literais também ficam na URL.
        if raw || (!reference && params.is_empty()) {
            kept.push(if has_equals {
                format!("{key}={value}")
            } else {
                key.to_owned()
            });
            kept_order.extend(at);
            continue;
        }
        let decoded = decode_outside_references(key).zip(decode_outside_references(value));
        let line = decoded
            .and_then(|(key, value)| write_pair_line(&key, &value, '=', true).ok())
            .ok_or_else(|| {
                format!("O parâmetro \"{key}\" não pode ser gravado junto dos que usam variáveis.")
            })?;
        params.push(line);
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
        graphql: None,
        auth_type: AuthType::None,
        auth_name: String::new(),
        auth_value: String::new(),
        folder: String::new(),
        variables: BTreeMap::new(),
        disabled_inherited_headers: Vec::new(),
        script_before: String::new(),
        script_after: String::new(),
        extra: BTreeMap::new(),
    }
}

pub fn form_from_request(request: &Request) -> Form {
    let url = merged_url(&request.url, &request.params);
    let mut params: Vec<_> = query_parts(&url)
        .map(|(key, value, has_equals)| Row {
            bare: !has_equals,
            ..Row::new(key, value)
        })
        .collect();
    // As desativadas não estão na URL: vêm depois, escritas como estariam nela.
    params.extend(
        param_rows(&request.params)
            .into_iter()
            .filter(|row| !row.enabled)
            .map(|row| Row {
                key: encode_param(&row.key, true),
                value: encode_param(&row.value, false),
                ..row
            }),
    );
    describe(&mut params, request, "params");
    let mut headers = lines_to_rows(&request.headers, ':');
    describe(&mut headers, request, "headers");
    let inherited_off = request.disabled_inherited_headers.clone();
    let mut urlencoded = Vec::new();
    let mut file_path = String::new();
    let mut multipart = Vec::new();
    let (graphql_query, graphql_variables) = match &request.graphql {
        Some(graphql) => (graphql.query.clone(), shown_variables(&graphql.variables)),
        None => (String::new(), "{}".to_owned()),
    };
    let (body_kind, raw_format, raw) = match request.body_type {
        BodyType::None if request.graphql.is_some() => (BodyKind::GraphQl, 0, String::new()),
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
        inherited_off,
        body_kind,
        raw_format,
        raw,
        graphql_query,
        graphql_variables,
        urlencoded,
        file_path,
        multipart,
        auth: request.auth_type,
        token: auth.token,
        auth_name: auth.name,
        auth_value: auth.value,
        script_before: request.script_before.clone(),
        script_after: request.script_after.clone(),
    }
}

/// Variáveis GraphQL como a janela as mostra: vazias viram `{}`, o mesmo texto do envio.
fn shown_variables(text: &str) -> String {
    if text.trim().is_empty() {
        "{}".to_owned()
    } else {
        text.to_owned()
    }
}

/// Parte das linhas que vai para o texto do arquivo.
fn content(rows: &[Row]) -> Vec<(&str, &str, bool, bool)> {
    rows.iter()
        .filter(|row| !row.is_blank())
        .map(|row| (row.key.as_str(), row.value.as_str(), row.enabled, row.bare))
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

fn write_line(
    name: &str,
    value: &str,
    separator: char,
    enabled: bool,
    place: &str,
) -> Result<String, String> {
    write_pair_line(name, value, separator, enabled)
        .map_err(|error| format!("A linha \"{name}\" em {place} não pode ser gravada: {error}"))
}

fn write_rows(rows: &[Row], place: &str, separator: char) -> Result<String, String> {
    check_rows(rows, place, Some(separator))?;
    let lines = rows
        .iter()
        .filter(|row| !row.is_blank())
        .map(|row| write_line(&row.key, &row.value, separator, row.enabled, place))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(lines.join("\n"))
}

/// Linhas preenchidas, ativas e desativadas, cada grupo na ordem da tabela.
fn by_state(rows: &[Row]) -> (Vec<Row>, Vec<Row>) {
    rows.iter()
        .filter(|row| !row.is_blank())
        .cloned()
        .partition(|row| row.enabled)
}

/// Linhas de `params` para as desativadas da tabela, que as mostra como na URL.
fn disabled_params(rows: &[Row]) -> Result<Vec<String>, String> {
    rows.iter()
        .map(|row| {
            let (key, value) = decode_outside_references(&row.key)
                .zip(decode_outside_references(&row.value))
                .ok_or_else(|| {
                    format!(
                        "O parâmetro desativado \"{}\" não é um texto válido e não pode ser gravado.",
                        row.key
                    )
                })?;
            let line = write_line(&key, &value, '=', false, "parâmetros")?;
            if row.bare && value.is_empty() {
                // Sem `=`, como na URL: o `=` que o núcleo acrescenta é o último da linha.
                return Ok(line.trim_end_matches('=').to_owned());
            }
            Ok(line)
        })
        .collect()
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

    // As linhas na ordem em que o arquivo as devolverá, que é a das descrições: as ativas
    // e depois as desativadas.
    let (mut params, disabled) = by_state(&form.params);
    let (loaded_active, loaded_disabled) = by_state(&loaded.params);
    let disabled_changed = content(&disabled) != content(&loaded_disabled);
    if form.url != loaded.url || content(&params) != content(&loaded_active) || disabled_changed {
        check_rows(&form.params, "parâmetros", None)?;
        let table = params
            .iter()
            .map(|row| (row.key.as_str(), row.value.as_str()));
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
            // A query não mudou: as linhas ativas de `params` continuam como no arquivo.
            if form.url != loaded.url {
                let base = form.url.split('?').next().unwrap_or_default().trim();
                let suffix = original.url.find('?').map_or("", |at| &original.url[at..]);
                request.url = encode_outside_references(base, unsafe_in_url) + suffix;
            }
            if disabled_changed {
                let mut lines: Vec<String> = original
                    .params
                    .lines()
                    .filter(|line| read_pair_lines(line, '=').all(|pair| pair.enabled))
                    .map(str::to_owned)
                    .collect();
                lines.extend(disabled_params(&disabled)?);
                request.params = lines.join("\n");
            }
        } else {
            // A query passa a ficar na URL, para não sair duplicada. Só vai para `params` o
            // que tem variável e não foi escrito na URL, para o núcleo codificar depois de
            // resolver.
            // O espaço no fim de um valor digitado na tabela faz parte dele.
            let typed = if params.last().is_some_and(|row| row.from_table) {
                form.url.trim_start()
            } else {
                form.url.trim()
            };
            let url = encode_outside_references(typed, unsafe_in_url);
            let from_table: Vec<bool> = params.iter().map(|row| row.from_table).collect();
            let (url, active, order) = split_params(&url, original, &from_table)?;
            request.url = url;
            let mut lines: Vec<String> = active.lines().map(str::to_owned).collect();
            lines.extend(disabled_params(&disabled)?);
            request.params = lines.join("\n");
            params = order.into_iter().map(|at| params[at].clone()).collect();
        }
    }
    params.extend(disabled);

    if content(&form.headers) != content(&loaded.headers) {
        request.headers = write_rows(&form.headers, "cabeçalhos", ':')?;
    }
    if form.inherited_off != loaded.inherited_off {
        request.disabled_inherited_headers = form
            .inherited_off
            .iter()
            .filter(|name| !name.trim().is_empty())
            .cloned()
            .collect();
    }

    let kind_changed = form.body_kind != loaded.body_kind || form.raw_format != loaded.raw_format;
    // O editor pode trocar o fim de linha; isso sozinho não reescreve o corpo.
    let raw_changed = form.raw.replace("\r\n", "\n") != loaded.raw.replace("\r\n", "\n");
    // Só o tipo GraphQL leva a consulta; nos outros, ela sai, como o `upload`.
    if form.body_kind != BodyKind::GraphQl {
        request.graphql = None;
    }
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
                request.body = write_rows(&form.urlencoded, "corpo urlencoded", '=')?;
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
            request.body_type = BodyType::None;
            request.body.clear();
            request.upload = None;
            // Como o corpo cru, o fim de linha que o editor troca não conta como mudança.
            let changed =
                |new: &str, old: &str| new.replace("\r\n", "\n") != old.replace("\r\n", "\n");
            if loaded.body_kind != BodyKind::GraphQl
                || changed(&form.graphql_query, &loaded.graphql_query)
                || changed(&form.graphql_variables, &loaded.graphql_variables)
            {
                // Campos desconhecidos do arquivo seguem com a requisição.
                let extra = request
                    .graphql
                    .take()
                    .map(|graphql| graphql.extra)
                    .unwrap_or_default();
                request.graphql = Some(GraphQl {
                    query: form.graphql_query.clone(),
                    variables: form.graphql_variables.clone(),
                    extra,
                });
            }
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
    // Sem a cópia da original, uma aba que não parte dela perderia os scripts da janela.
    request.script_before.clone_from(&form.script_before);
    request.script_after.clone_from(&form.script_after);
    Ok(request)
}

/// A regra é a do núcleo, que também recusa espaço nas pontas; aqui só se escolhe o motivo.
pub fn variable_name_error(name: &str) -> Option<String> {
    if is_variable_name(name) {
        return None;
    }
    let reason = if name.trim().is_empty() {
        "não pode ficar vazio"
    } else if name.trim() != name {
        "não pode começar nem terminar com espaço"
    } else {
        "não pode conter aspas duplas, chaves nem quebra de linha"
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
