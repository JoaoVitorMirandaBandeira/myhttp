use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::PathBuf;
use std::sync::LazyLock;

use base64::{Engine, engine::general_purpose::STANDARD};
use http::{HeaderName, HeaderValue, Method};
use regex::Regex;
use serde::Serialize;
use serde_json::{Value, value::RawValue};
use thiserror::Error;
use url::{Url, form_urlencoded};

use crate::faker::{FakeKey, FakeKind, fake_key};
use crate::organize::is_same_or_descendant;
use crate::pairs::read_pair_lines;
use crate::workspace::{
    AuthType, BodyType, Collection, Environment, Folder, Request, Upload, UploadField, Variables,
    Workspace,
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

/// Dados de upload já com variáveis resolvidas, sem leitura de disco.
#[derive(Clone, PartialEq, Eq)]
pub enum PreparedUpload {
    File(PathBuf),
    Multipart(Vec<PreparedField>),
}

impl fmt::Debug for PreparedUpload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(path) => formatter.debug_tuple("File").field(path).finish(),
            Self::Multipart(fields) => formatter.debug_tuple("Multipart").field(fields).finish(),
        }
    }
}

/// Campo resolvido de um formulário `multipart/form-data`.
#[derive(Clone, PartialEq, Eq)]
pub enum PreparedField {
    Text {
        name: String,
        value: String,
    },
    File {
        name: String,
        path: PathBuf,
        file_name: Option<String>,
        content_type: Option<String>,
    },
}

impl fmt::Debug for PreparedField {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Text { name, .. } => formatter
                .debug_struct("Text")
                .field("name", name)
                .field("value", &"[REDACTED]")
                .finish(),
            Self::File {
                name,
                path,
                file_name,
                content_type,
            } => formatter
                .debug_struct("File")
                .field("name", name)
                .field("path", path)
                .field("file_name", file_name)
                .field("content_type", content_type)
                .finish(),
        }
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
    #[error("A requisição não pode combinar corpo comum e upload ao mesmo tempo.")]
    BodyAndUpload,
    #[error("A requisição envia arquivo ou multipart e requer preparação de upload.")]
    UploadRequiresStreaming,
    #[error("As variáveis GraphQL precisam ser um objeto JSON válido.")]
    GraphQlVariables,
    #[error(
        "GraphQL não pode ser enviado com GET ou HEAD: escolha um método que leve corpo, como POST."
    )]
    GraphQlMethod,
    #[error("A requisição GraphQL não pode combinar corpo comum ou upload.")]
    GraphQlWithBody,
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
    /// Cabeçalhos herdados de coleção e pastas, com o estado de cada um nesta requisição.
    pub headers: Vec<InheritedHeader<'a>>,
}

/// Situação de um cabeçalho herdado de coleção ou pasta, na requisição.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeaderState {
    /// Entra no envio.
    Active,
    /// Um nível mais perto, ou a própria requisição, define o mesmo nome.
    Replaced,
    /// A requisição o desativa em `disabled_inherited_headers`.
    Disabled,
}

/// Linha de cabeçalho de uma coleção ou pasta, sem variáveis resolvidas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InheritedHeader<'a> {
    /// A coleção ou a pasta que define a linha.
    pub scope: Scope<'a>,
    /// Posição da linha no texto dela, a partir de 1.
    pub line: usize,
    pub name: &'a str,
    pub value: &'a str,
    pub state: HeaderState,
}

/// A requisição, o ambiente ativo e os escopos que ela herda, da própria requisição à coleção.
struct Located<'a> {
    request: &'a Request,
    environment: Option<&'a Environment>,
    scopes: Vec<Scope<'a>>,
}

type PreparedPair = (PreparedRequest, Option<PreparedUpload>);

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
        let (prepared, upload) = self.prepare_upload_with_secrets(request_id, secret)?;
        if upload.is_some() {
            return Err(PrepareError::UploadRequiresStreaming);
        }
        Ok(prepared)
    }

    /// Prepara a requisição e os dados resolvidos de arquivo ou multipart, sem ler o disco.
    pub fn prepare_upload(
        &self,
        request_id: &str,
    ) -> Result<(PreparedRequest, Option<PreparedUpload>), PrepareError> {
        self.prepare_upload_with_secrets(request_id, |_| Ok(None))
    }

    /// Como [`Self::prepare_upload`], resolvendo também referências de segredos.
    pub fn prepare_upload_with_secrets(
        &self,
        request_id: &str,
        secret: impl FnMut(&str) -> Result<Option<String>, PrepareError>,
    ) -> Result<(PreparedRequest, Option<PreparedUpload>), PrepareError> {
        let (prepared, _) = self.resolve_request(request_id, true, secret)?;
        Ok(prepared.expect("preparação solicitada"))
    }

    /// Localiza a requisição e monta a cadeia de escopos, sem resolver nada.
    fn locate(&self, request_id: &str) -> Result<Located<'_>, PrepareError> {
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
        Ok(Located {
            request,
            environment,
            scopes,
        })
    }

    /// Cabeçalhos que as coleções e pastas acrescentam à requisição, com o estado de cada um.
    /// Não resolve valores: serve à janela mesmo quando alguma variável falta.
    pub fn inherited_headers(
        &self,
        request_id: &str,
    ) -> Result<Vec<InheritedHeader<'_>>, PrepareError> {
        let located = self.locate(request_id)?;
        Ok(header_states(&located.scopes, located.request, |text| {
            plain_name(text, &located.scopes)
        }))
    }

    fn resolve_request(
        &self,
        request_id: &str,
        preparing: bool,
        mut secret: impl FnMut(&str) -> Result<Option<String>, PrepareError>,
    ) -> Result<(Option<PreparedPair>, Inspection<'_>), PrepareError> {
        let Located {
            request,
            environment,
            scopes,
        } = self.locate(request_id)?;
        let auth_origin = scopes
            .iter()
            .copied()
            .find(|scope| scope.auth().0 != AuthType::Inherit);
        let auth = auth_origin.map_or((AuthType::None, "", ""), Scope::auth);
        let headers = header_states(&scopes, request, |text| plain_name(text, &scopes));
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
        let prepared = resolve_fields(request, auth, &headers, preparing, |text, field, json| {
            resolve(text, field, json, &mut lookup, &mut secret)
        })?;
        Ok((
            prepared,
            Inspection {
                variables,
                environment,
                auth_type: auth.0,
                auth_origin,
                headers,
            },
        ))
    }
}

/// Nome de cabeçalho resolvido só com variáveis, sem segredos e sem registrar o uso. `None` se
/// faltar alguma: a precedência usa o texto como veio, e o envio acusa o erro depois.
fn plain_name(text: &str, scopes: &[Scope<'_>]) -> Option<String> {
    let mut lookup = |key: &str| {
        scopes.iter().find_map(|scope| {
            let (name, value) = scope.variables().get_key_value(key)?;
            Some((name.as_str(), value.as_str()))
        })
    };
    resolve(text, "cabeçalhos", false, &mut lookup, &mut |_: &str| {
        Ok(None)
    })
    .ok()
}

/// Cabeçalhos das coleções e pastas da cadeia, na ordem em que o envio os põe: coleção, pastas da
/// externa para a interna. Cada linha vale para a requisição se nenhum nível mais perto define o
/// mesmo nome; repetidos no mesmo nível continuam valendo. Os nomes são comparados sem diferenciar
/// maiúsculas, depois de resolvidos quando dá.
fn header_states<'a>(
    scopes: &[Scope<'a>],
    request: &'a Request,
    mut plain: impl FnMut(&str) -> Option<String>,
) -> Vec<InheritedHeader<'a>> {
    let mut key = |name: &str| {
        plain(name)
            .unwrap_or_else(|| name.to_owned())
            .to_ascii_lowercase()
    };
    // A requisição define os nomes das linhas ativas dela; as desativadas não mudam nada.
    let mut defined: BTreeSet<String> = read_pair_lines(&request.headers, ':')
        .filter(|line| line.enabled && !line.name.is_empty())
        .map(|line| key(line.name))
        .collect();
    let disabled: BTreeSet<String> = request
        .disabled_inherited_headers
        .iter()
        .map(|name| name.to_ascii_lowercase())
        .collect();
    // Do mais perto para o mais longe, para que cada nível veja os de dentro.
    let mut blocks = Vec::new();
    for scope in scopes.iter().copied() {
        let text = match scope {
            Scope::Collection(collection) => collection.headers.as_str(),
            Scope::Folder(folder) => folder.headers.as_str(),
            Scope::Request(_) | Scope::Environment(_) => continue,
        };
        let mut block = Vec::new();
        let mut level = Vec::new();
        for line in read_pair_lines(text, ':').filter(|line| line.enabled) {
            let resolved = (!line.name.is_empty()).then(|| key(line.name));
            let state = match &resolved {
                Some(name) if defined.contains(name) => HeaderState::Replaced,
                Some(name)
                    if disabled.contains(name)
                        || disabled.contains(&line.name.to_ascii_lowercase()) =>
                {
                    HeaderState::Disabled
                }
                _ => HeaderState::Active,
            };
            if state == HeaderState::Active {
                level.extend(resolved);
            }
            block.push(InheritedHeader {
                scope,
                line: line.number,
                name: line.name,
                value: line.value,
                state,
            });
        }
        // Só as linhas que entram no envio definem nomes para os níveis de fora.
        defined.extend(level);
        blocks.push(block);
    }
    blocks.into_iter().rev().flatten().collect()
}

/// Rótulo do escopo nas mensagens de erro.
fn scope_label(scope: Scope<'_>) -> &'static str {
    match scope {
        Scope::Folder(_) => "cabeçalhos da pasta",
        _ => "cabeçalhos da coleção",
    }
}

/// Texto montado por `expand`. No corpo JSON, acompanha se o fim do texto cai dentro de uma string,
/// para que um valor de `faker` vire string ou número conforme o lugar.
struct Output {
    text: String,
    json: Option<JsonState>,
    /// Resolução de exemplo para o aviso da janela: usa valores fixos e anota ausências.
    preview: bool,
    missing: Vec<String>,
}

#[derive(Default)]
struct JsonState {
    in_string: bool,
    escaped: bool,
}

impl JsonState {
    fn step(&mut self, ch: char) {
        if self.in_string {
            if self.escaped {
                self.escaped = false;
            } else if ch == '\\' {
                self.escaped = true;
            } else if ch == '"' {
                self.in_string = false;
            }
        } else if ch == '"' {
            self.in_string = true;
        }
    }
}

impl Output {
    fn new(json: bool) -> Self {
        Self {
            text: String::new(),
            json: json.then(JsonState::default),
            preview: false,
            missing: Vec::new(),
        }
    }

    fn preview() -> Self {
        Self {
            text: String::new(),
            json: Some(JsonState::default()),
            preview: true,
            missing: Vec::new(),
        }
    }

    fn in_string(&self) -> bool {
        self.json.as_ref().is_some_and(|state| state.in_string)
    }

    fn push(&mut self, text: &str) -> Result<(), PrepareError> {
        if text.len() > MAX_FIELD_BYTES - self.text.len() {
            return Err(PrepareError::ExpansionLimit);
        }
        if let Some(state) = &mut self.json {
            text.chars().for_each(|ch| state.step(ch));
        }
        self.text.push_str(text);
        Ok(())
    }
}

fn resolve<'a>(
    text: &str,
    field: &str,
    json: bool,
    lookup: &mut impl FnMut(&str) -> Option<(&'a str, &'a str)>,
    secret: &mut impl FnMut(&str) -> Result<Option<String>, PrepareError>,
) -> Result<String, PrepareError> {
    let mut output = Output::new(json);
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
    Ok(output.text)
}

/// Resolve um corpo JSON para o aviso da janela: usa os exemplos fixos de `faker`, segue a mesma
/// regra de aspas do envio e devolve as referências não definidas encontradas.
pub fn resolve_json_preview<'a>(
    text: &str,
    mut lookup: impl FnMut(&str) -> Option<(&'a str, &'a str)>,
) -> Result<(String, Vec<String>), PrepareError> {
    let mut output = Output::preview();
    let mut remaining = MAX_SUBSTITUTIONS;
    let mut secret = |_: &str| Ok(None);
    expand(
        text,
        "corpo",
        &mut lookup,
        &mut output,
        &mut Vec::new(),
        &mut remaining,
        &mut secret,
    )?;
    Ok((output.text, output.missing))
}

/// Gera um valor de `faker`. Fora do JSON sai o texto puro; no JSON, a regra de `json_fake`.
fn append_fake(output: &mut Output, key: &FakeKey) -> Result<(), PrepareError> {
    let value = if output.preview {
        key.example.to_owned()
    } else {
        key.generate()
    };
    if output.json.is_none() {
        return output.push(&value);
    }
    output.push(&json_fake(key, &value, output.in_string()))
}

/// Como um valor de `faker` entra num corpo JSON: texto vira string com escape, número e
/// booleano saem crus, e dentro de aspas sai só o texto escapado.
fn json_fake(key: &FakeKey, value: &str, in_string: bool) -> String {
    let quoted = serde_json::to_string(value).expect("texto sempre serializa");
    if in_string {
        return quoted[1..quoted.len() - 1].to_owned();
    }
    match key.kind {
        FakeKind::Text => quoted,
        FakeKind::Number | FakeKind::Boolean => value.to_owned(),
    }
}

fn expand<'a>(
    text: &str,
    field: &str,
    lookup: &mut impl FnMut(&str) -> Option<(&'a str, &'a str)>,
    output: &mut Output,
    stack: &mut Vec<&'a str>,
    remaining: &mut usize,
    secret: &mut impl FnMut(&str) -> Result<Option<String>, PrepareError>,
) -> Result<(), PrepareError> {
    if let Some(value) = secret(text)? {
        return output.push(&value);
    }
    let mut end = 0;
    for captures in VARIABLE.captures_iter(text) {
        *remaining = remaining
            .checked_sub(1)
            .ok_or(PrepareError::ExpansionLimit)?;
        let key = captures.get(1).expect("nome da variável").as_str().trim();
        let found = captures.get(0).expect("captura completa");
        output.push(&text[end..found.start()])?;
        end = found.end();
        if output.preview && !is_variable_name(key) {
            output.push(found.as_str())?;
            continue;
        }
        let Some((key, value)) = lookup(key) else {
            // A variável definida pelo usuário vence; sem ela, `faker.<chave>` gera um valor.
            if output.preview {
                if let Some(fake) = fake_key(key) {
                    append_fake(output, fake)?;
                    continue;
                }
                let reference = format!("{{{{{key}}}}}");
                if !output.missing.contains(&reference) {
                    output.missing.push(reference);
                }
                output.push(found.as_str())?;
                continue;
            }
            let fake = fake_key(key).ok_or_else(|| PrepareError::Undefined {
                field: field.into(),
                name: key.into(),
            })?;
            append_fake(output, fake)?;
            continue;
        };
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
    output.push(&text[end..])
}

fn parse_pairs(
    text: &str,
    separator: char,
    field: &'static str,
    strict: bool,
    replaced: Option<&str>,
    resolve_field: &mut impl FnMut(&str, &str, bool) -> Result<String, PrepareError>,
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
            let name = resolve_field(line.name, &location, false)?;
            // O que a autenticação vai substituir é descartado depois: o valor nem é resolvido.
            let value = if replaced
                .is_some_and(|other| !name.is_empty() && name.eq_ignore_ascii_case(other))
            {
                String::new()
            } else {
                resolve_field(value, &location, false)?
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

/// Cabeçalhos herdados que entram no envio. A regra é a de `parse_pairs`: o valor que a
/// autenticação substitui não é resolvido.
fn resolve_inherited(
    inherited: &[InheritedHeader<'_>],
    preparing: bool,
    replaced: Option<&str>,
    resolve_field: &mut impl FnMut(&str, &str, bool) -> Result<String, PrepareError>,
) -> Result<Vec<(String, String)>, PrepareError> {
    inherited
        .iter()
        .filter(|header| header.state == HeaderState::Active)
        .map(|header| {
            let field = scope_label(header.scope);
            if preparing && header.name.is_empty() {
                return Err(PrepareError::Pair {
                    field,
                    line: header.line,
                    separator: ':',
                });
            }
            let location = format!("{field}, linha {}", header.line);
            let name = resolve_field(header.name, &location, false)?;
            let value = if replaced
                .is_some_and(|other| !name.is_empty() && name.eq_ignore_ascii_case(other))
            {
                String::new()
            } else {
                resolve_field(header.value, &location, false)?
            };
            Ok((name, value))
        })
        .collect()
}

fn resolve_fields(
    request: &Request,
    (auth_type, auth_name, auth_value): (AuthType, &str, &str),
    inherited: &[InheritedHeader<'_>],
    preparing: bool,
    // O terceiro argumento diz se o texto é um corpo JSON, onde `faker` precisa saber as aspas.
    mut resolve_field: impl FnMut(&str, &str, bool) -> Result<String, PrepareError>,
) -> Result<Option<PreparedPair>, PrepareError> {
    let method = if preparing {
        Some(
            Method::from_bytes(request.method.trim().to_ascii_uppercase().as_bytes())
                .map_err(|_| PrepareError::Method)?,
        )
    } else {
        None
    };
    let address = resolve_field(request.url.trim(), "URL", false)?;
    let target = match method {
        Some(method) => Some((method, parse_url(&address)?)),
        None => None,
    };
    // O nome da API key no header é necessário antes de ler os cabeçalhos.
    let api_header = match auth_type {
        AuthType::ApiHeader => Some(resolve_field(auth_name, "autenticação", false)?),
        _ => None,
    };
    let replaced = match auth_type {
        AuthType::Bearer | AuthType::Basic => Some("Authorization"),
        _ => api_header.as_deref(),
    };
    // Os herdados vêm antes: a requisição, por último, é quem vence no envio.
    let mut headers = resolve_inherited(inherited, preparing, replaced, &mut resolve_field)?;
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
    headers.extend(pairs(&request.headers, ':', "cabeçalhos", replaced)?);
    let mut query = pairs(&request.params, '=', "parâmetros", None)?;
    let auth_name = match auth_type {
        AuthType::Basic | AuthType::ApiQuery => resolve_field(auth_name, "autenticação", false)?,
        _ => api_header.unwrap_or_default(),
    };
    if preparing && auth_type == AuthType::ApiQuery && auth_name.is_empty() {
        return Err(PrepareError::ApiKey);
    }
    let auth_value = match auth_type {
        AuthType::None | AuthType::Inherit => String::new(),
        _ => resolve_field(auth_value, "autenticação", false)?,
    };
    let body = match request.body_type {
        BodyType::None => None,
        BodyType::Json => Some((
            resolve_field(&request.body, "corpo", true)?,
            "application/json",
        )),
        BodyType::Text => Some((
            resolve_field(&request.body, "corpo", false)?,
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
    let upload = resolve_upload(request.upload.as_ref(), &mut resolve_field)?;
    // A consulta é texto; as variáveis seguem a regra de JSON, dentro e fora de aspas.
    let graphql = match &request.graphql {
        Some(graphql) => Some((
            resolve_field(&graphql.query, "GraphQL, consulta", false)?,
            resolve_field(&graphql.variables, "GraphQL, variáveis", true)?,
        )),
        None => None,
    };
    let Some((method, mut url)) = target else {
        return Ok(None);
    };
    // O envelope só é montado ao preparar: a janela também resolve sem enviar.
    let body = match graphql {
        Some((query, variables)) => {
            if body.is_some() || upload.is_some() {
                return Err(PrepareError::GraphQlWithBody);
            }
            if matches!(method, Method::GET | Method::HEAD) {
                return Err(PrepareError::GraphQlMethod);
            }
            Some((graphql_envelope(&query, &variables)?, "application/json"))
        }
        None => body,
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

    if body.is_some() && upload.is_some() {
        return Err(PrepareError::BodyAndUpload);
    }
    if method == Method::HEAD && (body.is_some() || upload.is_some()) {
        return Err(PrepareError::HeadBody);
    }
    let body = match body {
        Some((body, content_type)) => {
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
    Ok(Some((
        PreparedRequest {
            method,
            url,
            headers,
            body,
        },
        upload,
    )))
}

fn resolve_upload(
    upload: Option<&Upload>,
    resolve_field: &mut impl FnMut(&str, &str, bool) -> Result<String, PrepareError>,
) -> Result<Option<PreparedUpload>, PrepareError> {
    let Some(upload) = upload else {
        return Ok(None);
    };
    Ok(Some(match upload {
        Upload::File { path } => {
            PreparedUpload::File(PathBuf::from(resolve_field(path, "upload", false)?))
        }
        Upload::Multipart { fields } => {
            let mut resolved = Vec::with_capacity(fields.len());
            for (index, field) in fields.iter().enumerate() {
                let location = format!("upload, campo {}", index + 1);
                resolved.push(match field {
                    UploadField::Text { name, value } => PreparedField::Text {
                        name: resolve_field(name, &location, false)?,
                        value: resolve_field(value, &location, false)?,
                    },
                    UploadField::File {
                        name,
                        path,
                        file_name,
                        content_type,
                    } => PreparedField::File {
                        name: resolve_field(name, &location, false)?,
                        path: PathBuf::from(resolve_field(path, &location, false)?),
                        file_name: file_name
                            .as_deref()
                            .map(|text| resolve_field(text, &location, false))
                            .transpose()?,
                        content_type: content_type
                            .as_deref()
                            .map(|text| resolve_field(text, &location, false))
                            .transpose()?,
                    },
                });
            }
            PreparedUpload::Multipart(resolved)
        }
    }))
}

/// Envelope `{"query", "variables"}` do GraphQL. A consulta entra como texto e o serializador a
/// escapa. As variáveis, já resolvidas, precisam ser um objeto JSON e vão como foram escritas,
/// para não mudar números nem a ordem das chaves. Vazias valem `{}`.
fn graphql_envelope(query: &str, variables: &str) -> Result<String, PrepareError> {
    #[derive(Serialize)]
    struct Envelope<'a> {
        query: &'a str,
        variables: &'a RawValue,
    }

    let text = if variables.trim().is_empty() {
        "{}"
    } else {
        variables
    };
    // A mensagem não cita as variáveis, que podem ter credenciais.
    if !matches!(serde_json::from_str::<Value>(text), Ok(Value::Object(_))) {
        return Err(PrepareError::GraphQlVariables);
    }
    let variables =
        RawValue::from_string(text.to_owned()).map_err(|_| PrepareError::GraphQlVariables)?;
    serde_json::to_string(&Envelope {
        query,
        variables: &variables,
    })
    .map_err(|_| PrepareError::GraphQlVariables)
}
