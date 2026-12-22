use std::collections::BTreeMap;
use std::fmt;
use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderName, HeaderValue, Method};
use regex::Regex;
use thiserror::Error;
use url::{Url, form_urlencoded};

use crate::organize::is_same_or_descendant;
use crate::pairs::read_pair_lines;
use crate::workspace::{
    AuthType, BodyType, Collection, Environment, Folder, Request, Variables, Workspace,
};

static VARIABLE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\{\{\s*([^{}]+?)\s*\}\}").expect("expressão de variável válida"));
const MAX_FIELD_BYTES: usize = 16 * 1024 * 1024;
const MAX_SUBSTITUTIONS: usize = 4096;

/// Diz se `{{nome}}` reconhece o nome, para o cadastro de variáveis avisar sobre os demais.
///
/// Aspas e quebras de linha são recusadas porque a janela não as reconhece, embora o envio
/// ainda resolva as que já existirem no workspace. Espaços nas pontas nunca são encontrados.
pub fn is_variable_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && !name.contains(['{', '}', '"', '\r', '\n'])
}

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
    #[error("Variável indefinida em {field}: {name}.")]
    Undefined { field: String, name: String },
    #[error("Referência circular ou profunda demais em {field}: {name}.")]
    VariableCycle { field: String, name: String },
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

/// A pasta é identificada pelo caminho completo, mesmo quando o ID se repete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope<'a> {
    Collection(&'a Collection),
    Folder(&'a Folder),
    Environment(&'a Environment),
    Request(&'a Request),
}

impl<'a> Scope<'a> {
    fn variables(self) -> &'a Variables {
        match self {
            Self::Collection(c) => &c.variables,
            Self::Folder(f) => &f.variables,
            Self::Environment(e) => &e.variables,
            Self::Request(r) => &r.variables,
        }
    }

    fn auth(self) -> (AuthType, &'a str, &'a str) {
        match self {
            Self::Collection(c) => (c.auth_type, &c.auth_name, &c.auth_value),
            Self::Folder(f) => (f.auth_type, &f.auth_name, &f.auth_value),
            Self::Request(r) => (r.auth_type, &r.auth_name, &r.auth_value),
            Self::Environment(_) => (AuthType::Inherit, "", ""),
        }
    }
}

#[derive(Debug)]
pub struct Inspection<'a> {
    /// Para cada variável usada, a definição vencedora seguida das sobrepostas.
    pub variables: BTreeMap<&'a str, Vec<Scope<'a>>>,
    pub environment: Option<&'a Environment>,
    pub auth_type: AuthType,
    /// Ausente só quando toda a cadeia herda, sem regra explícita.
    pub auth_origin: Option<Scope<'a>>,
}

impl Workspace {
    /// A interface usa `myhttp_secrets::SecretValue::masked`, pois o núcleo desconhece quais variáveis são secretas.
    pub fn inspect(&self, request_id: &str) -> Result<Inspection<'_>, PrepareError> {
        self.resolve_request(request_id, false, |_| Ok(None))
            .map(|(_, inspection)| inspection)
    }

    pub fn prepare(&self, request_id: &str) -> Result<PreparedRequest, PrepareError> {
        self.prepare_with_secrets(request_id, |_| Ok(None))
    }

    /// Resolve campos completos e variáveis referenciadas antes de codificar a requisição.
    pub fn prepare_with_secrets(
        &self,
        request_id: &str,
        secret: impl FnMut(&str) -> Result<Option<String>, PrepareError>,
    ) -> Result<PreparedRequest, PrepareError> {
        let (prepared, _) = self.resolve_request(request_id, true, secret)?;
        Ok(prepared.expect("preparação solicitada"))
    }

    fn resolve_request(
        &self,
        request_id: &str,
        preparing: bool,
        mut secret: impl FnMut(&str) -> Result<Option<String>, PrepareError>,
    ) -> Result<(Option<PreparedRequest>, Inspection<'_>), PrepareError> {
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
        let mut scopes = vec![Scope::Request(request)];
        let environment = if self.active_environment.is_empty() {
            None
        } else {
            let active = self
                .environments
                .iter()
                .find(|item| item.id == self.active_environment)
                .ok_or(PrepareError::EnvironmentNotFound)?;
            scopes.push(Scope::Environment(active));
            Some(active)
        };
        let mut folders: Vec<_> = collection
            .folders
            .iter()
            .filter(|f| !f.path.is_empty() && is_same_or_descendant(&request.folder, &f.path))
            .collect();
        folders.sort_by_key(|f| std::cmp::Reverse(f.path.len()));
        scopes.extend(folders.into_iter().map(Scope::Folder));
        scopes.push(Scope::Collection(collection));

        let auth_origin = scopes
            .iter()
            .copied()
            .find(|scope| scope.auth().0 != AuthType::Inherit);
        let auth = auth_origin.map_or((AuthType::None, "", ""), Scope::auth);
        let mut variables = BTreeMap::new();
        let mut lookup = |key: &str| {
            let mut matches = scopes.iter().filter_map(|&scope| {
                let (name, value) = scope.variables().get_key_value(key)?;
                Some((scope, name, value))
            });
            let (first, name, value) = matches.next()?;
            variables.entry(name.as_str()).or_insert_with(|| {
                std::iter::once(first)
                    .chain(matches.map(|(scope, _, _)| scope))
                    .collect()
            });
            Some((name.as_str(), value.as_str()))
        };
        let prepared = resolve_fields(request, auth, preparing, |text, field| {
            resolve(text, field, &mut lookup, &mut secret)
        })?;
        Ok((
            prepared,
            Inspection {
                variables,
                environment,
                auth_type: auth.0,
                auth_origin,
            },
        ))
    }
}

fn resolve<'a>(
    text: &str,
    field: &str,
    lookup: &mut impl FnMut(&str) -> Option<(&'a str, &'a str)>,
    secret: &mut impl FnMut(&str) -> Result<Option<String>, PrepareError>,
) -> Result<String, PrepareError> {
    let mut output = String::new();
    let mut remaining = MAX_SUBSTITUTIONS;
    expand(
        text,
        field,
        lookup,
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
    text: &str,
    field: &str,
    lookup: &mut impl FnMut(&str) -> Option<(&'a str, &'a str)>,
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
        let (key, value) = lookup(key).ok_or_else(|| PrepareError::Undefined {
            field: field.into(),
            name: key.into(),
        })?;
        if stack.len() >= 32 || stack.contains(&key) {
            return Err(PrepareError::VariableCycle {
                field: field.into(),
                name: key.into(),
            });
        }
        stack.push(key);
        expand(value, field, lookup, output, stack, remaining, secret)?;
        stack.pop();
    }
    append(output, &text[end..])
}

fn parse_pairs(
    text: &str,
    separator: char,
    field: &'static str,
    strict: bool,
    replaced: Option<&str>,
    resolve_field: &mut impl FnMut(&str, &str) -> Result<String, PrepareError>,
) -> Result<Vec<(String, String)>, PrepareError> {
    read_pair_lines(text, separator)
        // Antes de resolver: uma linha desativada pode citar variáveis que não existem.
        .filter(|line| line.enabled)
        .map(|line| {
            if strict && line.name.is_empty() {
                return Err(PrepareError::Pair {
                    field,
                    line: line.number,
                    separator,
                });
            }
            let value = line.value;
            let location = format!("{field}, linha {}", line.number);
            let name = resolve_field(line.name, &location)?;
            // O que a autenticação vai substituir é descartado depois: o valor nem é resolvido.
            let value = if replaced
                .is_some_and(|other| !name.is_empty() && name.eq_ignore_ascii_case(other))
            {
                String::new()
            } else {
                resolve_field(value, &location)?
            };
            Ok((name, value))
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

fn parse_url(address: &str) -> Result<Url, PrepareError> {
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
    let mut url = Url::parse(address).map_err(|_| PrepareError::Url)?;
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() {
        return Err(PrepareError::Url);
    }
    url.set_fragment(None);
    Ok(url)
}

fn resolve_fields(
    request: &Request,
    (auth_type, auth_name, auth_value): (AuthType, &str, &str),
    preparing: bool,
    mut resolve_field: impl FnMut(&str, &str) -> Result<String, PrepareError>,
) -> Result<Option<PreparedRequest>, PrepareError> {
    let method = if preparing {
        Some(
            Method::from_bytes(request.method.trim().to_ascii_uppercase().as_bytes())
                .map_err(|_| PrepareError::Method)?,
        )
    } else {
        None
    };
    let address = resolve_field(request.url.trim(), "URL")?;
    let target = match method {
        Some(method) => Some((method, parse_url(&address)?)),
        None => None,
    };
    // O nome da API key no header é necessário antes de ler os cabeçalhos.
    let api_header = match auth_type {
        AuthType::ApiHeader => Some(resolve_field(auth_name, "autenticação")?),
        _ => None,
    };
    let replaced = match auth_type {
        AuthType::Bearer | AuthType::Basic => Some("Authorization"),
        _ => api_header.as_deref(),
    };
    let mut pairs = |text: &str, separator, field, replaced: Option<&str>| {
        parse_pairs(
            text,
            separator,
            field,
            preparing,
            replaced,
            &mut resolve_field,
        )
    };
    let mut headers = pairs(&request.headers, ':', "cabeçalhos", replaced)?;
    let mut query = pairs(&request.params, '=', "parâmetros", None)?;
    let auth_name = match auth_type {
        AuthType::Basic | AuthType::ApiQuery => resolve_field(auth_name, "autenticação")?,
        _ => api_header.unwrap_or_default(),
    };
    if preparing && auth_type == AuthType::ApiQuery && auth_name.is_empty() {
        return Err(PrepareError::ApiKey);
    }
    let auth_value = match auth_type {
        AuthType::None | AuthType::Inherit => String::new(),
        _ => resolve_field(auth_value, "autenticação")?,
    };
    let body = match request.body_type {
        BodyType::None => None,
        BodyType::Json => Some((resolve_field(&request.body, "corpo")?, "application/json")),
        BodyType::Text => Some((
            resolve_field(&request.body, "corpo")?,
            "text/plain; charset=utf-8",
        )),
        BodyType::Form => Some((
            encode_pairs(parse_pairs(
                &request.body,
                '=',
                "corpo do formulário",
                preparing,
                None,
                &mut resolve_field,
            )?),
            "application/x-www-form-urlencoded",
        )),
    };
    let Some((method, mut url)) = target else {
        return Ok(None);
    };

    let auth = match auth_type {
        AuthType::None | AuthType::Inherit => None,
        AuthType::Bearer => Some(("Authorization".into(), format!("Bearer {auth_value}"))),
        AuthType::Basic => Some((
            "Authorization".into(),
            format!(
                "Basic {}",
                STANDARD.encode(format!("{auth_name}:{auth_value}"))
            ),
        )),
        AuthType::ApiHeader => Some((auth_name, auth_value)),
        AuthType::ApiQuery => {
            let key = auth_name;
            query.retain(|(name, _)| name != &key);
            if let Some(existing) = url.query() {
                // Preserva a codificação original dos demais parâmetros.
                let kept = existing
                    .split('&')
                    .filter(|pair| {
                        !form_urlencoded::parse(pair.as_bytes()).any(|(name, _)| name == key)
                    })
                    .collect::<Vec<_>>()
                    .join("&");
                url.set_query(Some(&kept));
            }
            query.push((key, auth_value));
            None
        }
    };
    let mut auth_header = None;
    if let Some((name, value)) = auth {
        headers.retain(|(key, _)| !key.eq_ignore_ascii_case(&name));
        auth_header = Some(headers.len());
        headers.push((name, value));
    }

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
        .enumerate()
        .map(|(index, (name, value))| {
            let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| PrepareError::Header)?;
            let mut value =
                HeaderValue::from_bytes(value.as_bytes()).map_err(|_| PrepareError::Header)?;
            value.set_sensitive(auth_header == Some(index));
            Ok((name, value))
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
    Ok(Some(PreparedRequest {
        method,
        url,
        headers,
        body,
    }))
}
