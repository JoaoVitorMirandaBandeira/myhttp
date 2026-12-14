use std::fmt;
use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderName, HeaderValue, Method};
use regex::Regex;
use thiserror::Error;
use url::{Url, form_urlencoded};

use crate::workspace::{AuthType, BodyType, Request, Variables, Workspace};

static VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([^{}]+?)\s*\}\}").expect("expressão de variável válida"));
const MAX_FIELD_BYTES: usize = 16 * 1024 * 1024;
const MAX_SUBSTITUTIONS: usize = 4096;

#[derive(Clone, PartialEq, Eq)]
pub struct PreparedRequest {
    pub method: Method,
    pub url: Url,
    pub headers: Vec<(HeaderName, HeaderValue)>,
    pub body: Option<Vec<u8>>,
}

impl fmt::Debug for PreparedRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PreparedRequest")
            .field("method", &self.method)
            .field("header_count", &self.headers.len())
            .field("body_bytes", &self.body.as_ref().map_or(0, Vec::len))
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Error)]
pub enum PrepareError {
    #[error("Requisição não encontrada.")]
    RequestNotFound,
    #[error("O ID identifica mais de uma requisição.")]
    AmbiguousRequest,
    #[error("O ambiente ativo não foi encontrado.")]
    EnvironmentNotFound,
    #[error("Variável indefinida: {0}.")]
    Undefined(String),
    #[error("Referência circular ou profunda demais: {0}.")]
    VariableCycle(String),
    #[error("O campo excedeu o limite de tamanho ou de substituições de variáveis.")]
    ExpansionLimit,
    #[error("Falha ao resolver uma credencial: {0}")]
    Secret(String),
    #[error("Método HTTP inválido.")]
    Method,
    #[error("Use uma URL HTTP ou HTTPS válida, sem usuário ou senha na URL.")]
    Url,
    #[error("A linha {line} em {field} deve usar nome{separator}valor.")]
    Pair {
        field: &'static str,
        line: usize,
        separator: char,
    },
    #[error("Há um cabeçalho com nome ou valor inválido.")]
    Header,
    #[error("Informe o nome do parâmetro da API key.")]
    ApiKey,
    #[error("Selecione Nenhum no corpo para enviar HEAD.")]
    HeadBody,
}

impl Workspace {
    pub fn prepare(&self, request_id: &str) -> Result<PreparedRequest, PrepareError> {
        self.prepare_with_secrets(request_id, |_| Ok(None))
    }

    /// Resolves complete field values and referenced variables before encoding a request.
    pub fn prepare_with_secrets(
        &self,
        request_id: &str,
        mut secret: impl FnMut(&str) -> Result<Option<String>, PrepareError>,
    ) -> Result<PreparedRequest, PrepareError> {
        let mut matches = self.collections.iter().flat_map(|collection| {
            collection
                .requests
                .iter()
                .filter(|request| request.id == request_id)
                .map(move |request| (collection, request))
        });
        let (collection, request) = matches.next().ok_or(PrepareError::RequestNotFound)?;
        if matches.next().is_some() {
            return Err(PrepareError::AmbiguousRequest);
        }
        let mut variables = collection.variables.clone();
        if !self.active_environment.is_empty() {
            let environment = self
                .environments
                .iter()
                .find(|item| item.id == self.active_environment)
                .ok_or(PrepareError::EnvironmentNotFound)?;
            variables.extend(environment.variables.clone());
        }
        prepare(request, |text| resolve(text, &variables, &mut secret))
    }
}

fn resolve(
    text: &str,
    variables: &Variables,
    secret: &mut impl FnMut(&str) -> Result<Option<String>, PrepareError>,
) -> Result<String, PrepareError> {
    let mut output = String::new();
    let mut remaining = MAX_SUBSTITUTIONS;
    expand(
        text,
        variables,
        &mut output,
        &mut Vec::new(),
        &mut remaining,
        secret,
    )?;
    Ok(output)
}

fn append(output: &mut String, text: &str) -> Result<(), PrepareError> {
    if text.len() > MAX_FIELD_BYTES - output.len() {
        return Err(PrepareError::ExpansionLimit);
    }
    output.push_str(text);
    Ok(())
}

fn expand<'a>(
    text: &'a str,
    variables: &'a Variables,
    output: &mut String,
    stack: &mut Vec<&'a str>,
    remaining: &mut usize,
    secret: &mut impl FnMut(&str) -> Result<Option<String>, PrepareError>,
) -> Result<(), PrepareError> {
    if let Some(value) = secret(text)? {
        return append(output, &value);
    }
    let mut end = 0;
    for captures in VARIABLE.captures_iter(text) {
        *remaining = remaining
            .checked_sub(1)
            .ok_or(PrepareError::ExpansionLimit)?;
        let key = captures.get(1).expect("nome da variável").as_str().trim();
        let found = captures.get(0).expect("captura completa");
        append(output, &text[end..found.start()])?;
        end = found.end();
        let value = variables
            .get(key)
            .ok_or_else(|| PrepareError::Undefined(key.into()))?;
        if stack.len() >= 32 || stack.contains(&key) {
            return Err(PrepareError::VariableCycle(key.into()));
        }
        stack.push(key);
        expand(value, variables, output, stack, remaining, secret)?;
        stack.pop();
    }
    append(output, &text[end..])
}

fn parse_pairs(
    text: &str,
    separator: char,
    field: &'static str,
    resolve_field: &mut impl FnMut(&str) -> Result<String, PrepareError>,
) -> Result<Vec<(String, String)>, PrepareError> {
    text.lines()
        .enumerate()
        .filter(|(_, line)| !line.trim().is_empty())
        .map(|(index, line)| {
            let (name, value) = line
                .split_once(separator)
                .map(|(name, value)| (name.trim(), value))
                .filter(|(name, _)| !name.is_empty())
                .ok_or(PrepareError::Pair {
                    field,
                    line: index + 1,
                    separator,
                })?;
            let value = if separator == ':' {
                value.trim_start()
            } else {
                value
            };
            Ok((resolve_field(name)?, resolve_field(value)?))
        })
        .collect()
}

fn encode_pairs(pairs: Vec<(String, String)>) -> String {
    let mut encoded = form_urlencoded::Serializer::new(String::new());
    for (name, value) in pairs {
        encoded.append_pair(&name, &value);
    }
    encoded.finish()
}

fn prepare(
    request: &Request,
    mut resolve_field: impl FnMut(&str) -> Result<String, PrepareError>,
) -> Result<PreparedRequest, PrepareError> {
    let method = Method::from_bytes(request.method.trim().to_ascii_uppercase().as_bytes())
        .map_err(|_| PrepareError::Method)?;
    let address = resolve_field(request.url.trim())?;
    let (_, authority) = address.split_once("://").ok_or(PrepareError::Url)?;
    if address
        .chars()
        .any(|ch| ch.is_ascii_control() || ch == ' ' || ch == '\\')
        || authority
            .split(['/', '?', '#'])
            .next()
            .is_none_or(|host| host.is_empty() || host.contains('@'))
    {
        return Err(PrepareError::Url);
    }
    let mut url = Url::parse(&address).map_err(|_| PrepareError::Url)?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err(PrepareError::Url);
    }
    url.set_fragment(None);
    let mut headers = parse_pairs(&request.headers, ':', "cabeçalhos", &mut resolve_field)?;
    let mut query = parse_pairs(&request.params, '=', "parâmetros", &mut resolve_field)?;

    let auth = match request.auth_type {
        AuthType::None => None,
        AuthType::Bearer => Some((
            "Authorization".into(),
            format!("Bearer {}", resolve_field(&request.auth_value)?),
        )),
        AuthType::Basic => {
            let name = resolve_field(&request.auth_name)?;
            let value = resolve_field(&request.auth_value)?;
            Some((
                "Authorization".into(),
                format!("Basic {}", STANDARD.encode(format!("{name}:{value}"))),
            ))
        }
        AuthType::ApiHeader => Some((
            resolve_field(&request.auth_name)?,
            resolve_field(&request.auth_value)?,
        )),
        AuthType::ApiQuery => {
            let key = resolve_field(&request.auth_name)?;
            if key.is_empty() {
                return Err(PrepareError::ApiKey);
            }
            query.push((key, resolve_field(&request.auth_value)?));
            None
        }
    };
    if let Some((name, value)) = auth {
        headers.retain(|(key, _)| !key.eq_ignore_ascii_case(&name));
        headers.push((name, value));
    }

    let body = match request.body_type {
        BodyType::None => None,
        BodyType::Json => Some((resolve_field(&request.body)?, "application/json")),
        BodyType::Text => Some((resolve_field(&request.body)?, "text/plain; charset=utf-8")),
        BodyType::Form => Some((
            encode_pairs(parse_pairs(
                &request.body,
                '=',
                "formulário",
                &mut resolve_field,
            )?),
            "application/x-www-form-urlencoded",
        )),
    };
    let body = match body {
        Some((body, content_type)) => {
            if method == Method::HEAD {
                return Err(PrepareError::HeadBody);
            }
            if !headers
                .iter()
                .any(|(key, _)| key.eq_ignore_ascii_case("content-type"))
            {
                headers.push(("Content-Type".into(), content_type.into()));
            }
            Some(body.into_bytes())
        }
        None => None,
    };
    let headers = headers
        .into_iter()
        .map(|(name, value)| {
            Ok((
                HeaderName::from_bytes(name.as_bytes()).map_err(|_| PrepareError::Header)?,
                HeaderValue::from_bytes(value.as_bytes()).map_err(|_| PrepareError::Header)?,
            ))
        })
        .collect::<Result<_, _>>()?;

    if !query.is_empty() {
        let extra = encode_pairs(query);
        let query = match url.query().filter(|existing| !existing.is_empty()) {
            Some(existing) => format!("{existing}&{extra}"),
            None => extra,
        };
        url.set_query(Some(&query));
    }
    Ok(PreparedRequest {
        method,
        url,
        headers,
        body,
    })
}
