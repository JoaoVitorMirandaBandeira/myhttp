//! Scripts no motor: o que o script vê de `req` e `env`, e como o que ele muda volta para a
//! requisição. As regras são as da janela (`prototypes/desktop/src/store/scripts.rs`).

use std::cmp::Reverse;
use std::collections::BTreeMap;

use myhttp_core::{
    BodyType, Environment, Folder, Request, Workspace, decode_form_component,
    encode_form_component, is_header_name, is_variable_name, read_pair_lines, write_pair_line,
};
use myhttp_script::{Body, ScriptRequest};
use serde_json::Value;

use crate::data::Row;

/// Mesmo separador de pastas do núcleo e da janela.
const FOLDER_SEP: &str = " / ";
/// Chave, no ambiente salvo, da lista de variáveis que a janela marca como secretas.
const SECRET_VARIABLES: &str = "desktop_secret_variables";
pub(crate) const CANCELLED: &str = "O script foi cancelado.";
const NO_ENVIRONMENT: &str = "Escolha um ambiente para o script gravar variáveis.";

/// Variáveis habilitadas que o ambiente marca como secretas, como a janela as trata.
pub(crate) fn secret_names(environment: &Environment) -> Vec<String> {
    environment
        .extra
        .get(SECRET_VARIABLES)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|name| environment.variables.contains_key(*name))
        .map(str::to_owned)
        .collect()
}

/// Texto do script, ou `None` quando ele só tem espaços: não roda.
pub(crate) fn script_text(text: &str) -> Option<&str> {
    (!text.trim().is_empty()).then_some(text)
}

/// `req` como o script o vê: a URL com a consulta ativa, só os cabeçalhos ativos e o corpo como
/// o arquivo o guarda. Upload e GraphQL não têm corpo para o script.
pub(crate) fn script_request(request: &Request) -> ScriptRequest {
    ScriptRequest {
        method: request.method.clone(),
        url: merged_url(&request.url, &request.params),
        headers: read_pair_lines(&request.headers, ':')
            .filter(|pair| pair.enabled && !pair.name.is_empty())
            .map(|pair| (pair.name.to_owned(), pair.value.to_owned()))
            .collect(),
        body: script_body(request),
    }
}

fn script_body(request: &Request) -> Body {
    if request.upload.is_some() {
        return Body::Unavailable("arquivo ou multipart".to_owned());
    }
    // Como na janela: a consulta e as variáveis GraphQL não são corpo para o script.
    if request.graphql.is_some() {
        return Body::Unavailable("GraphQL".to_owned());
    }
    match request.body_type {
        BodyType::None => Body::Absent,
        BodyType::Json => Body::Json(request.body.clone()),
        BodyType::Text | BodyType::Form => Body::Text(request.body.clone()),
    }
}

/// Parâmetros ativos, com o par codificado como a URL o mostra ao script e a linha do arquivo.
/// Os valores são literais: a codificação é a mesma que o núcleo aplica no envio.
fn active_params(params: &str) -> Vec<(String, String)> {
    read_pair_lines(params, '=')
        .filter(|pair| pair.enabled && !pair.name.is_empty())
        .map(|pair| {
            let encoded = format!(
                "{}={}",
                encode_form_component(pair.name),
                encode_form_component(pair.value)
            );
            (encoded, format!("{}={}", pair.name, pair.value))
        })
        .collect()
}

/// A URL com os parâmetros ativos na consulta, codificados, do jeito que o script lê.
fn merged_url(url: &str, params: &str) -> String {
    let active: Vec<String> = active_params(params)
        .into_iter()
        .map(|(encoded, _)| encoded)
        .collect();
    if active.is_empty() {
        return url.to_owned();
    }
    let (base, query, fragment) = split_url(url);
    let mut parts: Vec<String> = query
        .filter(|query| !query.is_empty())
        .map(str::to_owned)
        .into_iter()
        .collect();
    parts.extend(active);
    format!("{base}?{}{fragment}", parts.join("&"))
}

/// Base, consulta (sem `?`) e fragmento (com `#`).
fn split_url(url: &str) -> (&str, Option<&str>, &str) {
    let (rest, fragment) = match url.find('#') {
        Some(at) => url.split_at(at),
        None => (url, ""),
    };
    match rest.split_once('?') {
        Some((base, query)) => (base, Some(query), fragment),
        None => (rest, None, fragment),
    }
}

/// Aplica à requisição o que o script mudou em `req`. O que ficou igual não é tocado. Um erro
/// aqui impede o envio e as gravações de `env` do mesmo script.
pub(crate) fn apply_request(
    request: &mut Request,
    input: &ScriptRequest,
    output: &ScriptRequest,
) -> Result<(), String> {
    if output.method != input.method {
        // Mesma gramática de token do núcleo, sem variáveis: o núcleo não expande `{{ }}` no método,
        // e `is_header_name` as ignora, então recusa aqui antes de gravar o `env`.
        if !is_header_name(&output.method) || output.method.contains("{{") {
            return Err("O script definiu um método inválido.".into());
        }
        request.method.clone_from(&output.method);
    }
    if output.url != input.url {
        apply_url(request, &input.url, &output.url)?;
    }
    if output.headers != input.headers {
        request.headers = headers_text(&output.headers, &request.headers)?;
    }
    if output.body != input.body {
        apply_body(request, &output.body);
    }
    Ok(())
}

/// Se só o caminho mudou, a consulta e os parâmetros ficam como estavam. Se a consulta mudou, um
/// par que veio de um parâmetro volta a ser a linha do arquivo; um par com variável vira
/// parâmetro, para o núcleo codificá-lo depois de resolver; os demais ficam na URL, como o script
/// escreveu.
fn apply_url(request: &mut Request, input: &str, output: &str) -> Result<(), String> {
    let (_, input_query, _) = split_url(input);
    let (base, output_query, fragment) = split_url(output);
    if output_query == input_query {
        let (_, own_query, _) = split_url(&request.url);
        let query = own_query
            .map(|query| format!("?{query}"))
            .unwrap_or_default();
        request.url = format!("{base}{query}{fragment}");
        return Ok(());
    }
    const DECODE: &str = "O script definiu um parâmetro com codificação inválida.";
    let mut from_params = active_params(&request.params);
    let mut lines = Vec::new();
    let mut url_pairs = Vec::new();
    for pair in output_query
        .unwrap_or_default()
        .split('&')
        .filter(|pair| !pair.is_empty())
    {
        if let Some(at) = from_params.iter().position(|(encoded, _)| encoded == pair) {
            lines.push(from_params.remove(at).1);
        } else if let Some((name, value)) = pair.split_once('=').filter(|_| pair.contains("{{")) {
            let name = decode_form_component(name).ok_or(DECODE)?;
            let value = decode_form_component(value).ok_or(DECODE)?;
            lines.push(
                write_pair_line(&name, &value, '=', true)
                    .map_err(|error| format!("Parâmetro inválido: {error}."))?,
            );
        } else {
            url_pairs.push(pair);
        }
    }
    // Desativados e sem nome ficam como estão; o núcleo acusa os sem nome.
    lines.extend(
        request
            .params
            .lines()
            .filter(|line| {
                !line.trim().is_empty()
                    && read_pair_lines(line, '=').all(|pair| !pair.enabled || pair.name.is_empty())
            })
            .map(str::to_owned),
    );
    let query = if url_pairs.is_empty() {
        String::new()
    } else {
        format!("?{}", url_pairs.join("&"))
    };
    request.params = lines.join("\n");
    request.url = format!("{base}{query}{fragment}");
    Ok(())
}

/// Cabeçalhos que o script devolveu, seguidos dos desativados que já estavam na requisição.
fn headers_text(output: &[(String, String)], original: &str) -> Result<String, String> {
    let mut lines = Vec::new();
    for (name, value) in output {
        lines.push(
            write_pair_line(name, value, ':', true)
                .map_err(|error| format!("Cabeçalho inválido: {error}."))?,
        );
    }
    lines.extend(
        original
            .lines()
            .filter(|line| {
                read_pair_lines(line, ':')
                    .next()
                    .is_some_and(|pair| !pair.enabled)
            })
            .map(str::to_owned),
    );
    Ok(lines.join("\n"))
}

/// Corpo devolvido pelo script. O tipo JSON ou texto do corpo fica como está; sem corpo, o texto
/// vira JSON quando for JSON válido.
fn apply_body(request: &mut Request, body: &Body) {
    match body {
        Body::Absent => {
            request.body_type = BodyType::None;
            request.body.clear();
        }
        Body::Json(text) | Body::Text(text) => {
            if request.body_type == BodyType::None {
                request.body_type = if serde_json::from_str::<Value>(text).is_ok() {
                    BodyType::Json
                } else {
                    BodyType::Text
                };
            }
            request.body.clone_from(text);
        }
        // Sem corpo para o script, ele não pode mudá-lo.
        Body::Unavailable(_) => {}
    }
}

/// Variáveis que o script lê, com a precedência do núcleo: requisição, ambiente, pastas (a mais
/// funda primeiro) e coleção. Por cima vêm as extrações da iteração, sem as que falharam, e os
/// dados da linha.
pub(crate) fn script_env(
    workspace: &Workspace,
    extracted: &BTreeMap<String, Option<String>>,
    row: &Row,
) -> Vec<(String, String)> {
    let collection = &workspace.collections[0];
    let request = &collection.requests[0];
    let mut scopes: Vec<&BTreeMap<String, String>> = vec![&request.variables];
    if let Some(environment) = workspace.environments.first() {
        scopes.push(&environment.variables);
    }
    let mut folders: Vec<&Folder> = collection
        .folders
        .iter()
        .filter(|folder| !folder.path.is_empty() && is_inside(&request.folder, &folder.path))
        .collect();
    folders.sort_by_key(|folder| Reverse(folder.path.len()));
    scopes.extend(folders.iter().map(|folder| &folder.variables));
    scopes.push(&collection.variables);

    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for scope in scopes {
        for (name, value) in scope {
            values.entry(name.clone()).or_insert_with(|| value.clone());
        }
    }
    for (name, value) in extracted {
        match value {
            Some(value) => {
                values.insert(name.clone(), value.clone());
            }
            None => {
                values.remove(name);
            }
        }
    }
    for (name, value) in row.iter() {
        values.insert(name.clone(), value.clone());
    }
    values.into_iter().collect()
}

fn is_inside(path: &str, ancestor: &str) -> bool {
    path == ancestor
        || path
            .strip_prefix(ancestor)
            .is_some_and(|rest| rest.starts_with(FOLDER_SEP))
}

/// Erro de nome de variável numa gravação de `env`, com a mesma mensagem da janela.
pub(crate) fn variable_name_error(name: &str) -> Option<String> {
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

/// Gravação de `env` sem ambiente no plano, com a mesma mensagem da janela.
pub(crate) fn no_environment(_name: &str) -> Option<String> {
    Some(NO_ENVIRONMENT.to_owned())
}
