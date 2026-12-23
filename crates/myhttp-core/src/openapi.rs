//! Importação de documentos OpenAPI 3.0 e 3.1, em JSON ou YAML.
//!
//! O documento é entrada não confiável: nada é buscado na rede nem lido do disco, a leitura e a
//! coleção gerada têm limites de tamanho, e nenhum valor que o núcleo interpretaria como variável
//! ou como referência a um segredo é copiado.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;

use http::{HeaderName, HeaderValue};
use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Number, Value};
use thiserror::Error;
use url::{Url, form_urlencoded};

use crate::pairs::write_pair_line;
use crate::secret_refs::{SECRET_REF_PREFIX, hide_references, neutralize_collection};
use crate::workspace::{AuthType, BodyType, Collection, Folder, Request, Variables, new_id};

/// Tamanho máximo do documento de origem.
pub const MAX_OPENAPI_BYTES: usize = 8 * 1024 * 1024;

const MAX_DEPTH: usize = 100;
const MAX_NODES: usize = 500_000;
const MAX_TEXT_BYTES: usize = 16 * 1024 * 1024;
const MAX_ALIASES: usize = 1_000;
const MAX_OPERATIONS: usize = 2_000;
const MAX_REF_DEPTH: usize = 32;
const MAX_REFS: usize = 50_000;
const MAX_REF_BYTES: usize = 2_048;
const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_PARAMETERS: usize = 256;
const MAX_CHOICES: usize = 64;
const MAX_SCHEMES: usize = 256;
const MAX_URL_BYTES: usize = 2_048;
/// Nomes de parâmetro, de API key e de tipo de mídia.
const MAX_TOKEN_BYTES: usize = 256;

// Mesmo separador de `organize`.
const FOLDER_SEP: &str = " / ";
const BASE_URL: &str = "baseUrl";
const OPERATION_BASE_URL: &str = "baseUrlOperacao";
const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenApiImport {
    pub collection: Collection,
    /// Uma entrada por operação encontrada, ou por item que não pôde ser lido.
    pub report: Vec<OperationReport>,
    /// Avisos sobre o documento como um todo.
    pub notes: BTreeSet<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OperationReport {
    /// Ausente quando o item de caminho não pôde ser lido.
    pub method: Option<String>,
    pub path: String,
    pub status: OperationStatus,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OperationStatus {
    Imported,
    Incomplete(Vec<String>),
    Ignored(String),
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum OpenApiError {
    #[error("O documento excede o limite de 8 MiB.")]
    TooLarge,
    #[error("O arquivo não é um JSON ou YAML válido, ou usa aliases além do limite.")]
    Invalid,
    #[error("O documento excede o limite de profundidade, de itens ou de texto.")]
    TooComplex,
    #[error("Selecione um documento OpenAPI 3.0 ou 3.1.")]
    NotOpenApi,
    #[error("OpenAPI 2.0 (Swagger) não é suportado. Converta o documento para 3.0 ou 3.1.")]
    Swagger2,
    #[error("Versão do OpenAPI sem suporte. O campo openapi deve ser um texto 3.0.x ou 3.1.x.")]
    UnsupportedVersion,
    #[error("O documento excede o limite de 2000 operações.")]
    TooManyOperations,
    #[error("O documento excede o limite de referências $ref.")]
    TooManyReferences,
    #[error("A coleção resultante excede o limite de tamanho.")]
    OutputTooLarge,
}

/// Importa um documento OpenAPI 3.0 ou 3.1 como coleção editável.
pub fn import_openapi(bytes: &[u8]) -> Result<OpenApiImport, OpenApiError> {
    if bytes.len() > MAX_OPENAPI_BYTES {
        return Err(OpenApiError::TooLarge);
    }
    let document = parse_document(bytes)?;
    let root = document.as_object().ok_or(OpenApiError::NotOpenApi)?;
    let modern = check_version(root)?;
    Importer::new(&document, modern).run(root)
}

fn check_version(root: &Map<String, Value>) -> Result<bool, OpenApiError> {
    if root.contains_key("swagger") {
        return Err(OpenApiError::Swagger2);
    }
    let version = root.get("openapi").ok_or(OpenApiError::NotOpenApi)?;
    let mut parts = version
        .as_str()
        .ok_or(OpenApiError::UnsupportedVersion)?
        .split('.')
        .map(|part| part.parse::<u32>().ok());
    match (parts.next().flatten(), parts.next().flatten()) {
        (Some(3), Some(0)) => Ok(false),
        (Some(3), Some(1)) => Ok(true),
        _ => Err(OpenApiError::UnsupportedVersion),
    }
}

// Leitura com orçamento próprio: aliases repetidos são descontados a cada expansão.

struct ParseBudget {
    nodes: usize,
    bytes: usize,
    exceeded: bool,
}

impl ParseBudget {
    fn new() -> Self {
        Self {
            nodes: MAX_NODES,
            bytes: MAX_TEXT_BYTES,
            exceeded: false,
        }
    }

    fn take<E: serde::de::Error>(&mut self, bytes: usize) -> Result<(), E> {
        match (self.nodes.checked_sub(1), self.bytes.checked_sub(bytes)) {
            (Some(nodes), Some(left)) => {
                self.nodes = nodes;
                self.bytes = left;
                Ok(())
            }
            _ => {
                self.exceeded = true;
                Err(E::custom("limite excedido"))
            }
        }
    }
}

struct ValueSeed<'b> {
    budget: &'b mut ParseBudget,
    depth: usize,
}

impl ValueSeed<'_> {
    fn scalar<E: serde::de::Error>(self, bytes: usize, value: Value) -> Result<Value, E> {
        self.budget.take(bytes)?;
        Ok(value)
    }

    fn enter<E: serde::de::Error>(&mut self) -> Result<(), E> {
        if self.depth >= MAX_DEPTH {
            self.budget.exceeded = true;
            return Err(E::custom("limite excedido"));
        }
        self.budget.take(0)
    }
}

impl<'de> DeserializeSeed<'de> for ValueSeed<'_> {
    type Value = Value;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        deserializer.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for ValueSeed<'_> {
    type Value = Value;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("um valor JSON")
    }

    fn visit_bool<E: serde::de::Error>(self, value: bool) -> Result<Value, E> {
        self.scalar(0, Value::Bool(value))
    }

    fn visit_i64<E: serde::de::Error>(self, value: i64) -> Result<Value, E> {
        self.scalar(0, Value::Number(value.into()))
    }

    fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Value, E> {
        self.scalar(0, Value::Number(value.into()))
    }

    fn visit_f64<E: serde::de::Error>(self, value: f64) -> Result<Value, E> {
        self.scalar(
            0,
            Number::from_f64(value).map_or(Value::Null, Value::Number),
        )
    }

    fn visit_str<E: serde::de::Error>(self, value: &str) -> Result<Value, E> {
        self.budget.take(value.len())?;
        Ok(Value::String(value.to_owned()))
    }

    fn visit_unit<E: serde::de::Error>(self) -> Result<Value, E> {
        self.scalar(0, Value::Null)
    }

    fn visit_none<E: serde::de::Error>(self) -> Result<Value, E> {
        self.scalar(0, Value::Null)
    }

    fn visit_some<D: Deserializer<'de>>(self, deserializer: D) -> Result<Value, D::Error> {
        self.deserialize(deserializer)
    }

    fn visit_seq<A: SeqAccess<'de>>(mut self, mut access: A) -> Result<Value, A::Error> {
        self.enter::<A::Error>()?;
        let mut items = Vec::new();
        while let Some(item) = access.next_element_seed(ValueSeed {
            budget: &mut *self.budget,
            depth: self.depth + 1,
        })? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(mut self, mut access: A) -> Result<Value, A::Error> {
        self.enter::<A::Error>()?;
        let mut map = Map::new();
        while let Some(key) = access.next_key::<String>()? {
            self.budget.take::<A::Error>(key.len())?;
            let value = access.next_value_seed(ValueSeed {
                budget: &mut *self.budget,
                depth: self.depth + 1,
            })?;
            map.insert(key, value);
        }
        Ok(Value::Object(map))
    }
}

fn parse_document(bytes: &[u8]) -> Result<Value, OpenApiError> {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);

    let mut budget = ParseBudget::new();
    let mut json = serde_json::Deserializer::from_slice(bytes);
    let seed = ValueSeed {
        budget: &mut budget,
        depth: 0,
    };
    match seed
        .deserialize(&mut json)
        .and_then(|value| json.end().map(|()| value))
    {
        Ok(value) => return Ok(value),
        Err(_) if budget.exceeded => return Err(OpenApiError::TooComplex),
        // `{` também inicia YAML em fluxo, então a falha do JSON não é definitiva.
        Err(_) => {}
    }

    let text = std::str::from_utf8(bytes).map_err(|_| OpenApiError::Invalid)?;
    let options = serde_saphyr::options! {
        strict_booleans: true,
        budget: serde_saphyr::budget! {
            max_aliases: MAX_ALIASES,
            // Chaves também contam como nós na biblioteca; o limite efetivo é o de `ParseBudget`.
            max_nodes: 2 * MAX_NODES,
            max_events: 4 * MAX_NODES,
        },
    };
    let mut budget = ParseBudget::new();
    let result =
        serde_saphyr::with_deserializer_from_str_with_options(text, options, |deserializer| {
            ValueSeed {
                budget: &mut budget,
                depth: 0,
            }
            .deserialize(deserializer)
        });
    // A mensagem da biblioteca é descartada porque pode citar trechos do arquivo.
    result.map_err(|_| {
        if budget.exceeded {
            OpenApiError::TooComplex
        } else {
            OpenApiError::Invalid
        }
    })
}

/// Falha que afeta só o trecho em leitura e vira um motivo no relatório.
type Issue = &'static str;

/// Objetos visitados em uma cadeia de `$ref`, do local ao destino.
type Layers<'a> = Vec<&'a Map<String, Value>>;

const ISSUE_INVALID_REF: Issue = "Referência $ref inválida ou sem destino.";
const ISSUE_REMOTE_REF: Issue =
    "Referência remota ou para outro arquivo não foi resolvida nem acessada.";
const ISSUE_CYCLE: Issue = "Referência $ref circular.";
const ISSUE_DEEP_REF: Issue = "Cadeia de referências $ref profunda demais.";

#[derive(Default)]
struct Reasons(Vec<String>);

impl Reasons {
    fn add(&mut self, reason: impl Into<String>) {
        let reason = reason.into();
        if !self.0.contains(&reason) {
            self.0.push(reason);
        }
    }
}

#[derive(Clone)]
struct Auth {
    kind: AuthType,
    name: String,
    value: String,
    variables: Vec<String>,
    reasons: Vec<String>,
}

impl Auth {
    fn plain(kind: AuthType) -> Self {
        Self {
            kind,
            name: String::new(),
            value: String::new(),
            variables: Vec::new(),
            reasons: Vec::new(),
        }
    }

    /// Indica se o parâmetro é preenchido pela própria autenticação.
    fn supplies(&self, location: &str, name: &str) -> bool {
        match self.kind {
            AuthType::ApiHeader => location == "header" && self.name.eq_ignore_ascii_case(name),
            AuthType::ApiQuery => location == "query" && self.name == name,
            _ => false,
        }
    }
}

struct Scheme {
    /// Nome da variável, ou prefixo das duas variáveis de Basic.
    variable: String,
}

struct Server {
    url: Option<String>,
    /// Trecho conhecido de um servidor que não pôde ser resolvido.
    relative: String,
    issues: Vec<Issue>,
}

struct PathVariable {
    name: String,
    value: Option<String>,
}

struct Imported {
    request: Request,
    path_variables: Vec<PathVariable>,
}

struct Importer<'a> {
    document: &'a Value,
    modern: bool,
    refs_left: usize,
    output_left: usize,
    schemes: BTreeMap<&'a str, Scheme>,
    credentials: BTreeSet<(String, String)>,
    reserved: BTreeSet<String>,
    base_url: Option<String>,
    root_auth: Option<Auth>,
    variables: Variables,
    folders: Vec<Folder>,
    folder_paths: BTreeSet<String>,
    requests: Vec<Imported>,
    report: Vec<OperationReport>,
    notes: BTreeSet<String>,
}

impl<'a> Importer<'a> {
    fn new(document: &'a Value, modern: bool) -> Self {
        Self {
            document,
            modern,
            refs_left: MAX_REFS,
            output_left: MAX_OUTPUT_BYTES,
            schemes: BTreeMap::new(),
            credentials: BTreeSet::new(),
            reserved: BTreeSet::from([BASE_URL.to_owned(), OPERATION_BASE_URL.to_owned()]),
            base_url: None,
            root_auth: None,
            variables: Variables::new(),
            folders: Vec::new(),
            folder_paths: BTreeSet::new(),
            requests: Vec::new(),
            report: Vec::new(),
            notes: BTreeSet::new(),
        }
    }

    fn run(mut self, root: &'a Map<String, Value>) -> Result<OpenApiImport, OpenApiError> {
        let title = root
            .get("info")
            .and_then(|info| info.get("title"))
            .and_then(Value::as_str)
            .map(clean_name)
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| "API importada".to_owned());
        self.read_schemes()?;
        self.read_root_server(root)?;
        if let Some(security) = root.get("security") {
            let auth = self.read_auth(security)?;
            for variable in &auth.variables {
                self.variables.entry(variable.clone()).or_default();
            }
            self.root_auth = Some(auth);
        }

        match root.get("paths") {
            None => {}
            Some(Value::Object(paths)) => {
                for (path, item) in paths {
                    if !path.starts_with("x-") {
                        self.read_path(root, path, item)?;
                    }
                }
            }
            Some(_) => return Err(OpenApiError::NotOpenApi),
        }
        if self.modern
            && let Some(webhooks) = root.get("webhooks").and_then(Value::as_object)
        {
            for (name, item) in webhooks {
                self.ignore_webhook(name, item)?;
            }
        }
        self.finish(title)
    }

    fn finish(mut self, title: String) -> Result<OpenApiImport, OpenApiError> {
        for imported in &mut self.requests {
            for variable in &imported.path_variables {
                let Some(value) = &variable.value else {
                    continue;
                };
                match self.variables.get(&variable.name) {
                    None => {
                        self.variables.insert(variable.name.clone(), value.clone());
                    }
                    Some(shared) if shared != value => {
                        imported
                            .request
                            .variables
                            .insert(variable.name.clone(), value.clone());
                    }
                    Some(_) => {}
                }
            }
        }
        // Sem exemplo próprio, a operação não pode herdar o valor de outra.
        for imported in &mut self.requests {
            for variable in &imported.path_variables {
                if variable.value.is_some() || !self.variables.contains_key(&variable.name) {
                    continue;
                }
                let mut alternative = format!("{}_semExemplo", variable.name);
                while self.variables.contains_key(&alternative)
                    || self.reserved.contains(&alternative)
                {
                    alternative.push('_');
                }
                imported.request.url = imported
                    .request
                    .url
                    .replace(&placeholder(&variable.name), &placeholder(&alternative));
            }
        }

        let root_auth = self
            .root_auth
            .unwrap_or_else(|| Auth::plain(AuthType::Inherit));
        let mut collection = Collection {
            headers: String::new(),
            id: new_id(),
            name: title,
            folders: self.folders,
            requests: self.requests.into_iter().map(|item| item.request).collect(),
            variables: self.variables,
            auth_type: root_auth.kind,
            auth_name: root_auth.name,
            auth_value: root_auth.value,
            extra: Default::default(),
        };
        let mut removed = Vec::new();
        neutralize_collection(&mut collection, &mut removed);
        self.notes
            .extend(removed.iter().map(|note| note.to_string()));
        // O relatório cita caminhos e nomes de parâmetro do documento.
        for entry in &mut self.report {
            entry.path = hide_references(&entry.path);
            match &mut entry.status {
                OperationStatus::Imported => {}
                OperationStatus::Incomplete(reasons) => {
                    for reason in reasons {
                        *reason = hide_references(reason);
                    }
                }
                OperationStatus::Ignored(reason) => *reason = hide_references(reason),
            }
        }
        Ok(OpenApiImport {
            collection,
            report: self.report,
            notes: self.notes,
        })
    }

    fn charge(&mut self, bytes: usize) -> Result<(), OpenApiError> {
        self.output_left = self
            .output_left
            .checked_sub(bytes)
            .ok_or(OpenApiError::OutputTooLarge)?;
        Ok(())
    }

    /// Converte um valor em texto sem ultrapassar o orçamento da coleção.
    fn text(&mut self, value: &Value, pretty: bool) -> Result<String, OpenApiError> {
        if let Value::String(text) = value {
            self.charge(text.len())?;
            return Ok(text.clone());
        }
        let mut writer = Limited {
            output: Vec::new(),
            left: &mut self.output_left,
        };
        let result = if pretty {
            serde_json::to_writer_pretty(&mut writer, value)
        } else {
            serde_json::to_writer(&mut writer, value)
        };
        result.map_err(|_| OpenApiError::OutputTooLarge)?;
        String::from_utf8(writer.output).map_err(|_| OpenApiError::Invalid)
    }

    fn follow(&mut self, reference: &Value) -> Result<Result<&'a Value, Issue>, OpenApiError> {
        self.refs_left = self
            .refs_left
            .checked_sub(1)
            .ok_or(OpenApiError::TooManyReferences)?;
        let Some(reference) = reference.as_str() else {
            return Ok(Err(ISSUE_INVALID_REF));
        };
        let Some(fragment) = reference.strip_prefix('#') else {
            return Ok(Err(ISSUE_REMOTE_REF));
        };
        if fragment.len() > MAX_REF_BYTES {
            return Ok(Err(ISSUE_INVALID_REF));
        }
        Ok(pointer(self.document, fragment).ok_or(ISSUE_INVALID_REF))
    }

    /// Segue a cadeia de `$ref` e devolve todos os objetos visitados, do local ao destino.
    fn chain(&mut self, value: &'a Value) -> Result<(Layers<'a>, Option<Issue>), OpenApiError> {
        let mut layers = Layers::new();
        let mut current = value;
        loop {
            let Some(map) = current.as_object() else {
                return Ok((layers, Some(ISSUE_INVALID_REF)));
            };
            if layers.iter().any(|seen| std::ptr::eq(*seen, map)) {
                return Ok((layers, Some(ISSUE_CYCLE)));
            }
            layers.push(map);
            let Some(reference) = map.get("$ref") else {
                return Ok((layers, None));
            };
            if layers.len() > MAX_REF_DEPTH {
                return Ok((layers, Some(ISSUE_DEEP_REF)));
            }
            match self.follow(reference)? {
                Ok(target) => current = target,
                Err(issue) => return Ok((layers, Some(issue))),
            }
        }
    }

    fn resolve(
        &mut self,
        value: &'a Value,
    ) -> Result<Result<&'a Map<String, Value>, Issue>, OpenApiError> {
        let (layers, issue) = self.chain(value)?;
        Ok(match (issue, layers.last()) {
            (None, Some(map)) => Ok(*map),
            (issue, _) => Err(issue.unwrap_or(ISSUE_INVALID_REF)),
        })
    }

    fn read_schemes(&mut self) -> Result<(), OpenApiError> {
        let Some(schemes) = self
            .document
            .pointer("/components/securitySchemes")
            .and_then(Value::as_object)
        else {
            return Ok(());
        };
        if schemes.len() > MAX_SCHEMES {
            self.notes
                .insert("Há esquemas de segurança além do limite de 256.".to_owned());
        }
        for (name, value) in schemes.iter().take(MAX_SCHEMES) {
            let base = variable_name(name);
            let mut variable = base.clone();
            let mut index = 2;
            while [
                variable.clone(),
                format!("{variable}Usuario"),
                format!("{variable}Senha"),
            ]
            .iter()
            .any(|candidate| self.reserved.contains(candidate))
            {
                variable = format!("{base}_{index}");
                index += 1;
            }
            self.reserved.insert(variable.clone());
            self.reserved.insert(format!("{variable}Usuario"));
            self.reserved.insert(format!("{variable}Senha"));
            self.schemes.insert(name, Scheme { variable });

            if let Ok(scheme) = self.resolve(value)?
                && scheme.get("type").and_then(Value::as_str) == Some("apiKey")
                && let Some(location) = scheme.get("in").and_then(Value::as_str)
                && let Some(key) = scheme.get("name").and_then(Value::as_str)
            {
                self.credentials.insert(parameter_key(location, key));
            }
        }
        Ok(())
    }

    /// Interpreta uma lista `security`, usando a primeira alternativa simples com suporte.
    fn read_auth(&mut self, security: &'a Value) -> Result<Auth, OpenApiError> {
        let Some(alternatives) = security.as_array() else {
            let mut auth = Auth::plain(AuthType::None);
            auth.reasons.push("Campo security inválido.".to_owned());
            return Ok(auth);
        };
        let mut chosen = None;
        let mut optional = false;
        let mut reasons = Reasons::default();
        for requirement in alternatives.iter().take(MAX_CHOICES) {
            let Some(requirement) = requirement.as_object() else {
                reasons.add("Campo security inválido.");
                continue;
            };
            let mut names = requirement.keys();
            match (names.next(), names.next()) {
                (None, _) => optional = true,
                (Some(name), None) => match self.read_scheme(name)? {
                    Ok(auth) => {
                        chosen.get_or_insert(auth);
                    }
                    Err(issue) => reasons.add(issue),
                },
                _ => reasons.add("Combinação de autenticações sem suporte."),
            }
        }

        let mut auth = match chosen {
            Some(auth) => {
                reasons = Reasons::default();
                if alternatives.len() > 1 {
                    reasons
                        .add("Há alternativas de autenticação; foi usada a primeira com suporte.");
                }
                auth
            }
            None => {
                if optional {
                    reasons = Reasons::default();
                }
                Auth::plain(AuthType::None)
            }
        };
        auth.reasons = reasons.0;
        Ok(auth)
    }

    fn read_scheme(&mut self, name: &str) -> Result<Result<Auth, Issue>, OpenApiError> {
        let value = self
            .document
            .pointer("/components/securitySchemes")
            .and_then(|schemes| schemes.get(name));
        let (Some(value), Some(variable)) = (
            value,
            self.schemes.get(name).map(|scheme| scheme.variable.clone()),
        ) else {
            return Ok(Err("Esquema de segurança não declarado."));
        };
        let scheme = match self.resolve(value)? {
            Ok(scheme) => scheme,
            Err(issue) => return Ok(Err(issue)),
        };
        let field = |key: &str| scheme.get(key).and_then(Value::as_str).unwrap_or("");

        let mut auth = Auth::plain(AuthType::None);
        match field("type") {
            "http" if field("scheme").eq_ignore_ascii_case("bearer") => {
                auth.kind = AuthType::Bearer;
                auth.value = placeholder(&variable);
                auth.variables.push(variable);
            }
            "http" if field("scheme").eq_ignore_ascii_case("basic") => {
                let user = format!("{variable}Usuario");
                let password = format!("{variable}Senha");
                auth.kind = AuthType::Basic;
                auth.name = placeholder(&user);
                auth.value = placeholder(&password);
                auth.variables.extend([user, password]);
            }
            "http" => return Ok(Err("Esquema HTTP de autenticação sem suporte.")),
            "apiKey" => {
                let key = field("name");
                let short = key.len() <= MAX_TOKEN_BYTES;
                auth.kind = match field("in") {
                    "header" if short && HeaderName::from_bytes(key.as_bytes()).is_ok() => {
                        AuthType::ApiHeader
                    }
                    "query" if short && !key.trim().is_empty() && is_safe_value(key) => {
                        AuthType::ApiQuery
                    }
                    "cookie" => return Ok(Err("API key em cookie sem suporte.")),
                    _ => return Ok(Err("API key com nome ou local inválido.")),
                };
                self.charge(key.len())?;
                auth.name = key.to_owned();
                auth.value = placeholder(&variable);
                auth.variables.push(variable);
            }
            "oauth2" => return Ok(Err("Autenticação OAuth2 sem suporte.")),
            "openIdConnect" => return Ok(Err("Autenticação OpenID Connect sem suporte.")),
            _ => return Ok(Err("Tipo de autenticação sem suporte.")),
        }
        Ok(Ok(auth))
    }

    /// Lê o primeiro servidor de uma lista, sem copiar credenciais embutidas.
    fn read_server(&mut self, servers: &'a [Value]) -> Server {
        if servers.len() > 1 {
            self.notes.insert(
                "Servidores alternativos não foram importados; foi usado o primeiro.".to_owned(),
            );
        }
        let mut server = Server {
            url: None,
            relative: String::new(),
            issues: Vec::new(),
        };
        let Some(first) = servers.first() else {
            server.issues.push("Servidor ausente.");
            return server;
        };
        let template = first.get("url").and_then(Value::as_str).unwrap_or("");
        let address = match expand_server(template, first.get("variables")) {
            Ok(address) => address,
            Err(issue) => {
                server.issues.push(issue);
                return server;
            }
        };
        if address.contains("{{")
            || address.contains(SECRET_REF_PREFIX)
            || address
                .chars()
                .any(|ch| ch.is_control() || ch == ' ' || ch == '\\')
        {
            server.issues.push("Servidor com caracteres sem suporte.");
            return server;
        }
        let mut address = address.as_str();
        if let Some(end) = address.find(['?', '#']) {
            server
                .issues
                .push("Query e fragmento do servidor não foram copiados.");
            address = &address[..end];
        }

        let Some((scheme, rest)) = address.split_once("://") else {
            server.issues.push(if address.is_empty() {
                "Servidor ausente."
            } else {
                "Servidor relativo."
            });
            if address.starts_with('/') && !address.starts_with("//") {
                server.relative = address.trim_end_matches('/').to_owned();
            }
            return server;
        };
        if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
            server.issues.push("Servidor com esquema que não é HTTP.");
            return server;
        }
        let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let host = match authority.rsplit_once('@') {
            Some((_, host)) => {
                server
                    .issues
                    .push("Usuário e senha do servidor não foram copiados.");
                host
            }
            None => authority,
        };
        let url = format!("{scheme}://{host}{}", path.trim_end_matches('/'));
        if host.is_empty() || Url::parse(&url).is_err() {
            server.issues.push("Servidor com URL inválida.");
            return server;
        }
        server.url = Some(url);
        server
    }

    fn read_root_server(&mut self, root: &'a Map<String, Value>) -> Result<(), OpenApiError> {
        if let Some(servers) = non_empty_array(root.get("servers"))
            && let Some(url) = self.read_server(servers).url
        {
            self.charge(url.len())?;
            self.variables.insert(BASE_URL.to_owned(), url.clone());
            self.base_url = Some(url);
        }
        Ok(())
    }

    fn push_report(
        &mut self,
        method: Option<&str>,
        path: &str,
        status: OperationStatus,
    ) -> Result<(), OpenApiError> {
        if self.report.len() >= MAX_OPERATIONS {
            return Err(OpenApiError::TooManyOperations);
        }
        let path = label(path, 200);
        let reasons: usize = match &status {
            OperationStatus::Imported => 0,
            OperationStatus::Incomplete(reasons) => reasons.iter().map(String::len).sum(),
            OperationStatus::Ignored(reason) => reason.len(),
        };
        self.charge(path.len() + reasons)?;
        self.report.push(OperationReport {
            method: method.map(str::to_ascii_uppercase),
            path,
            status,
        });
        Ok(())
    }

    fn ignore(
        &mut self,
        method: Option<&str>,
        path: &str,
        reason: &str,
    ) -> Result<(), OpenApiError> {
        self.push_report(method, path, OperationStatus::Ignored(reason.to_owned()))
    }

    fn ignore_webhook(&mut self, name: &str, item: &'a Value) -> Result<(), OpenApiError> {
        const REASON: &str = "Webhooks não são importados.";
        let path = format!("webhook {}", label(name, 100));
        let (layers, _) = self.chain(item)?;
        let mut found = false;
        for method in METHODS {
            if layers.iter().any(|layer| layer.contains_key(method)) {
                found = true;
                self.ignore(Some(method), &path, REASON)?;
            }
        }
        if !found {
            self.ignore(None, &path, REASON)?;
        }
        Ok(())
    }

    fn read_path(
        &mut self,
        root: &'a Map<String, Value>,
        path: &str,
        item: &'a Value,
    ) -> Result<(), OpenApiError> {
        if !path.starts_with('/') || path.len() > MAX_URL_BYTES {
            return self.ignore(None, path, "Caminho inválido ou longo demais.");
        }
        let (layers, issue) = self.chain(item)?;
        let field = |key: &str| layers.iter().find_map(|layer| layer.get(key));
        let mut found = false;
        for method in METHODS {
            let Some(operation) = field(method) else {
                continue;
            };
            found = true;
            let Some(operation) = operation.as_object() else {
                self.ignore(Some(method), path, "Operação inválida.")?;
                continue;
            };
            let servers = non_empty_array(operation.get("servers"))
                .or_else(|| non_empty_array(field("servers")));
            self.read_operation(
                root,
                OperationSource {
                    method,
                    path,
                    operation,
                    shared_parameters: field("parameters"),
                    servers,
                    path_issue: issue,
                },
            )?;
        }
        if !found && let Some(issue) = issue {
            self.ignore(None, path, issue)?;
        }
        Ok(())
    }

    fn read_operation(
        &mut self,
        root: &'a Map<String, Value>,
        source: OperationSource<'a, '_>,
    ) -> Result<(), OpenApiError> {
        let OperationSource {
            method,
            path,
            operation,
            shared_parameters,
            servers,
            path_issue,
        } = source;
        if self.report.len() >= MAX_OPERATIONS {
            return Err(OpenApiError::TooManyOperations);
        }
        let mut reasons = Reasons::default();
        if let Some(issue) = path_issue {
            reasons.add(issue);
        }
        let method_name = method.to_ascii_uppercase();

        let auth = match operation.get("security") {
            Some(security) => Some(self.read_auth(security)?),
            None => None,
        };
        let active = auth
            .clone()
            .or_else(|| self.root_auth.clone())
            .unwrap_or_else(|| Auth::plain(AuthType::None));
        for reason in &active.reasons {
            reasons.add(reason.clone());
        }
        for variable in &active.variables {
            self.variables.entry(variable.clone()).or_default();
        }

        let parameters =
            self.read_parameters(shared_parameters, operation.get("parameters"), &mut reasons)?;

        let base = self.operation_base(root, servers, &mut reasons);
        let (address, path_variables) = self.build_path(path, &parameters, &mut reasons)?;
        let url = format!("{base}{address}");
        self.charge(url.len())?;

        let (params, headers) = self.build_pairs(&parameters, &active, &mut reasons)?;
        let mut request = Request {
            disabled_inherited_headers: Vec::new(),
            id: new_id(),
            name: String::new(),
            method: method_name,
            url,
            headers,
            params,
            body_type: BodyType::None,
            body: String::new(),
            upload: None,
            graphql: None,
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            folder: String::new(),
            variables: Default::default(),
            script_before: String::new(),
            script_after: String::new(),
            extra: Default::default(),
        };
        if let Some(auth) = auth {
            request.auth_type = auth.kind;
            request.auth_name = auth.name;
            request.auth_value = auth.value;
        }
        self.read_body(operation.get("requestBody"), &mut request, &mut reasons)?;

        request.name = ["summary", "operationId"]
            .iter()
            .filter_map(|key| operation.get(*key).and_then(Value::as_str))
            .map(clean_name)
            .find(|name| !name.is_empty())
            .unwrap_or_else(|| clean_name(&format!("{} {path}", request.method)));
        request.folder = self.folder(operation)?;
        self.charge(request.name.len() + request.folder.len())?;

        if operation.contains_key("callbacks") {
            reasons.add("Callbacks não foram importados.");
        }
        let status = if reasons.0.is_empty() {
            OperationStatus::Imported
        } else {
            OperationStatus::Incomplete(reasons.0)
        };
        self.push_report(Some(method), path, status)?;
        self.requests.push(Imported {
            request,
            path_variables,
        });
        Ok(())
    }

    fn operation_base(
        &mut self,
        root: &'a Map<String, Value>,
        servers: Option<&'a [Value]>,
        reasons: &mut Reasons,
    ) -> String {
        let own = servers.is_some();
        let servers = servers
            .or_else(|| non_empty_array(root.get("servers")))
            .unwrap_or_default();
        let server = self.read_server(servers);
        for issue in &server.issues {
            reasons.add(*issue);
        }
        match server.url {
            Some(url) if self.base_url.as_ref() == Some(&url) => placeholder(BASE_URL),
            Some(url) => url,
            // Sem endereço, a variável fica indefinida para que o usuário a preencha.
            None => {
                let variable = if own && self.base_url.is_some() {
                    OPERATION_BASE_URL
                } else {
                    BASE_URL
                };
                format!("{}{}", placeholder(variable), encode_path(&server.relative))
            }
        }
    }

    /// Junta os parâmetros do caminho e da operação; a operação sobrescreve.
    fn read_parameters(
        &mut self,
        shared: Option<&'a Value>,
        own: Option<&'a Value>,
        reasons: &mut Reasons,
    ) -> Result<Vec<Parameter<'a>>, OpenApiError> {
        let mut parameters: Vec<Parameter<'a>> = Vec::new();
        for list in [shared, own].into_iter().flatten() {
            let Some(list) = list.as_array() else {
                reasons.add("Lista de parâmetros inválida.");
                continue;
            };
            if list.len() > MAX_PARAMETERS {
                reasons.add("Há parâmetros além do limite de 256.");
            }
            for value in list.iter().take(MAX_PARAMETERS) {
                let map = match self.resolve(value)? {
                    Ok(map) => map,
                    Err(issue) => {
                        reasons.add(issue);
                        continue;
                    }
                };
                let (Some(name), Some(location)) = (
                    map.get("name").and_then(Value::as_str),
                    map.get("in").and_then(Value::as_str),
                ) else {
                    reasons.add("Parâmetro sem nome ou local.");
                    continue;
                };
                if name.len() > MAX_TOKEN_BYTES || location.len() > MAX_TOKEN_BYTES {
                    reasons.add("Parâmetro com nome longo demais.");
                    continue;
                }
                let parameter = Parameter {
                    key: parameter_key(location, name),
                    name,
                    location,
                    map,
                };
                match parameters.iter_mut().find(|old| old.key == parameter.key) {
                    Some(old) => *old = parameter,
                    None => parameters.push(parameter),
                }
            }
        }
        Ok(parameters)
    }

    /// Procura o exemplo de um parâmetro ou tipo de mídia, nesta ordem: `example`, `examples`,
    /// e `example`, `examples` ou `default` do esquema.
    fn example(
        &mut self,
        holder: &'a Map<String, Value>,
        reasons: &mut Reasons,
    ) -> Result<Option<&'a Value>, OpenApiError> {
        if let Some(value) = present(holder.get("example")) {
            return Ok(Some(value));
        }
        if let Some(examples) = holder.get("examples").and_then(Value::as_object) {
            for example in examples.values().take(MAX_CHOICES) {
                match self.resolve(example)? {
                    Ok(example) => {
                        if let Some(value) = present(example.get("value")) {
                            return Ok(Some(value));
                        }
                        if example.contains_key("externalValue") {
                            reasons.add("Exemplo externo (externalValue) não foi acessado.");
                        }
                    }
                    Err(issue) => reasons.add(issue),
                }
            }
        }
        let Some(schema) = holder.get("schema").filter(|schema| schema.is_object()) else {
            return Ok(None);
        };
        let (layers, issue) = self.chain(schema)?;
        for layer in &layers {
            // No 3.0, os campos ao lado de `$ref` são ignorados.
            if !self.modern && layer.contains_key("$ref") {
                continue;
            }
            let found = present(layer.get("example"))
                .or_else(|| {
                    present(
                        layer
                            .get("examples")
                            .and_then(Value::as_array)
                            .and_then(|examples| examples.first()),
                    )
                })
                .or_else(|| present(layer.get("default")));
            if found.is_some() {
                return Ok(found);
            }
        }
        if let Some(issue) = issue {
            reasons.add(issue);
        }
        Ok(None)
    }

    /// Texto dos itens de um parâmetro: um para escalares, vários para listas.
    fn items(
        &mut self,
        value: &Value,
        name: &str,
        reasons: &mut Reasons,
    ) -> Result<Option<Vec<String>>, OpenApiError> {
        let values = list_or_single(value);
        if values.is_empty() {
            reasons.add(format!("Parâmetro sem exemplo: {name}."));
            return Ok(None);
        }
        let mut items = Vec::new();
        for value in values {
            if value.is_object() || value.is_array() {
                reasons.add(format!("Valor composto sem suporte: {name}."));
                return Ok(None);
            }
            self.charge(1)?;
            let text = self.text(value, false)?;
            if !is_safe_value(&text) {
                reasons.add(format!(
                    "Exemplo não copiado por segurança ou formato: {name}."
                ));
                return Ok(None);
            }
            items.push(text);
        }
        Ok(Some(items))
    }

    /// Valores do exemplo de um parâmetro. `None` significa que não há o que copiar.
    fn parameter_values(
        &mut self,
        parameter: &Parameter<'a>,
        default_style: &str,
        reasons: &mut Reasons,
    ) -> Result<Option<Vec<String>>, OpenApiError> {
        let name = label(parameter.name, 64);
        if parameter.map.contains_key("content") {
            reasons.add(format!("Parâmetro com content sem suporte: {name}."));
            return Ok(None);
        }
        let style = parameter
            .map
            .get("style")
            .and_then(Value::as_str)
            .unwrap_or(default_style);
        if style != default_style {
            reasons.add(format!("Estilo de serialização sem suporte: {name}."));
            return Ok(None);
        }
        match self.example(parameter.map, reasons)? {
            Some(value) => self.items(value, &name, reasons),
            None => {
                reasons.add(format!("Parâmetro sem exemplo: {name}."));
                Ok(None)
            }
        }
    }

    fn build_path(
        &mut self,
        path: &str,
        parameters: &[Parameter<'a>],
        reasons: &mut Reasons,
    ) -> Result<(String, Vec<PathVariable>), OpenApiError> {
        let mut address = String::new();
        let mut variables: Vec<PathVariable> = Vec::new();
        let mut used = BTreeSet::new();
        let mut rest = path;
        while let Some(start) = rest.find('{') {
            let Some(length) = rest[start + 1..].find('}') else {
                break;
            };
            let name = &rest[start + 1..start + 1 + length];
            address.push_str(&encode_path(&rest[..start]));
            rest = &rest[start + length + 2..];

            let mut variable = variable_name(name);
            while self.reserved.contains(&variable) {
                variable.push_str("_path");
            }
            address.push_str(&placeholder(&variable));
            if !used.insert(name) {
                continue;
            }
            let parameter = parameters
                .iter()
                .find(|item| item.location == "path" && item.name == name);
            let value = match parameter {
                Some(parameter) => self
                    .parameter_values(parameter, "simple", reasons)?
                    .map(|items| {
                        items
                            .iter()
                            .map(|item| encode_segment(item))
                            .collect::<Vec<_>>()
                            .join(",")
                    })
                    // Vazio, `.` e `..` mudariam o caminho da requisição.
                    .filter(|value| {
                        let valid = !matches!(value.as_str(), "" | "." | "..");
                        if !valid {
                            reasons.add(format!(
                                "Exemplo inválido para o caminho: {}.",
                                label(name, 64)
                            ));
                        }
                        valid
                    }),
                None => {
                    reasons.add(format!(
                        "Parâmetro de caminho não declarado: {}.",
                        label(name, 64)
                    ));
                    None
                }
            };
            if let Some(value) = &value {
                self.charge(value.len())?;
            }
            variables.push(PathVariable {
                name: variable,
                value,
            });
        }
        address.push_str(&encode_path(rest));
        for parameter in parameters {
            if parameter.location == "path" && !used.contains(parameter.name) {
                reasons.add(format!(
                    "Parâmetro de caminho fora do caminho: {}.",
                    label(parameter.name, 64)
                ));
            }
        }
        Ok((address, variables))
    }

    /// Monta as linhas de query e de cabeçalhos. Sem valor para copiar, só os parâmetros
    /// obrigatórios ganham uma linha vazia; os opcionais ficam apenas no relatório.
    fn build_pairs(
        &mut self,
        parameters: &[Parameter<'a>],
        auth: &Auth,
        reasons: &mut Reasons,
    ) -> Result<(String, String), OpenApiError> {
        let mut params = Vec::new();
        let mut headers = Vec::new();
        for parameter in parameters {
            let name = parameter.name;
            let shown = label(name, 64);
            let (joiner, style) = match parameter.location {
                "path" => continue,
                "query" => ("=", "form"),
                "header" => (": ", "simple"),
                "cookie" => {
                    reasons.add(format!("Parâmetro cookie sem suporte: {shown}."));
                    continue;
                }
                _ => {
                    reasons.add(format!("Local de parâmetro sem suporte: {shown}."));
                    continue;
                }
            };
            let header = parameter.location == "header";
            // A especificação manda ignorar estes três cabeçalhos.
            if header
                && ["accept", "content-type", "authorization"]
                    .iter()
                    .any(|reserved| name.eq_ignore_ascii_case(reserved))
            {
                if name.eq_ignore_ascii_case("authorization") && auth.kind == AuthType::None {
                    reasons.add(
                        "Cabeçalho Authorization declarado como parâmetro não foi importado; configure a autenticação.",
                    );
                }
                continue;
            }
            if auth.supplies(parameter.location, name) {
                continue;
            }
            let valid = if header {
                HeaderName::from_bytes(name.as_bytes()).is_ok()
            } else {
                write_pair_line(name, "", '=', true).is_ok() && is_safe_value(name)
            };
            if !valid {
                reasons.add(format!("Nome de parâmetro sem suporte: {shown}."));
                continue;
            }
            self.charge(name.len() + joiner.len() + 1)?;

            let required = parameter.map.get("required") == Some(&Value::Bool(true));
            let secret = self.credentials.contains(&parameter.key)
                || header
                    && ["cookie", "proxy-authorization"]
                        .iter()
                        .any(|reserved| name.eq_ignore_ascii_case(reserved));
            if secret {
                reasons.add(format!("Valor de credencial não foi copiado: {shown}."));
                if required {
                    params_or_headers(header, &mut params, &mut headers)
                        .push(format!("{name}{joiner}"));
                }
                continue;
            }
            if parameter.map.get("allowReserved") == Some(&Value::Bool(true)) {
                reasons.add(format!("allowReserved sem suporte: {shown}."));
            }

            let values = match self.parameter_values(parameter, style, reasons)? {
                Some(values) => values,
                None if required => vec![String::new()],
                None => continue,
            };
            let explode = parameter
                .map
                .get("explode")
                .and_then(Value::as_bool)
                .unwrap_or(!header);
            let values = if header || !explode {
                vec![values.join(",")]
            } else {
                values
            };
            for value in values {
                if header && HeaderValue::from_bytes(value.as_bytes()).is_err() {
                    reasons.add(format!("Valor de cabeçalho inválido: {shown}."));
                    continue;
                }
                self.charge(name.len() + joiner.len() + 1)?;
                params_or_headers(header, &mut params, &mut headers)
                    .push(format!("{name}{joiner}{value}"));
            }
        }
        Ok((params.join("\n"), headers.join("\n")))
    }

    fn read_body(
        &mut self,
        body: Option<&'a Value>,
        request: &mut Request,
        reasons: &mut Reasons,
    ) -> Result<(), OpenApiError> {
        let Some(body) = body else {
            return Ok(());
        };
        let body = match self.resolve(body)? {
            Ok(body) => body,
            Err(issue) => {
                reasons.add(issue);
                return Ok(());
            }
        };
        let required = body.get("required") == Some(&Value::Bool(true));
        let Some(content) = body.get("content").and_then(Value::as_object) else {
            reasons.add("Corpo sem tipo de mídia.");
            return Ok(());
        };
        let chosen = content
            .iter()
            .take(MAX_CHOICES)
            .filter_map(|(media, value)| {
                let (rank, kind) = media_kind(media)?;
                Some((rank, kind, media, value.as_object()?))
            })
            .min_by_key(|(rank, ..)| *rank);
        let Some((rank, kind, media, holder)) = chosen else {
            reasons.add("Tipo de corpo sem suporte.");
            return Ok(());
        };
        if request.method == "HEAD" {
            reasons.add("O corpo foi descartado porque HEAD não envia corpo.");
            return Ok(());
        }

        let text = match self.example(holder, reasons)? {
            Some(example) => self.body_text(kind, example, reasons)?,
            None => {
                // Um corpo opcional sem exemplo não é enviado.
                if !required {
                    return Ok(());
                }
                reasons.add("Corpo obrigatório sem exemplo.");
                None
            }
        };
        if kind == BodyType::Form && holder.contains_key("encoding") {
            reasons.add("Codificação por propriedade (encoding) sem suporte.");
        }
        request.body_type = kind;
        request.body = text.unwrap_or_default();

        // `prepare` já envia o tipo padrão; os demais precisam do cabeçalho.
        let explicit = rank == 1 || rank == 3 && essence(media) != "text/plain";
        if explicit
            && !media.contains('*')
            && is_safe_value(media)
            && HeaderValue::from_bytes(media.as_bytes()).is_ok()
        {
            self.charge(media.len() + 16)?;
            if !request.headers.is_empty() {
                request.headers.push('\n');
            }
            request.headers.push_str("Content-Type: ");
            request.headers.push_str(media);
        }
        Ok(())
    }

    fn body_text(
        &mut self,
        kind: BodyType,
        example: &Value,
        reasons: &mut Reasons,
    ) -> Result<Option<String>, OpenApiError> {
        const UNSAFE: &str = "Exemplo do corpo não copiado: contém {{ ou referência a segredo.";
        let text = match kind {
            BodyType::Form => return self.form_text(example, reasons),
            BodyType::Json => match example {
                // Um texto que já é um objeto ou uma lista JSON é usado como está.
                Value::String(text)
                    if text.trim_start().starts_with(['{', '['])
                        && serde_json::from_str::<IgnoredAny>(text).is_ok() =>
                {
                    self.text(example, false)?
                }
                Value::String(_) => {
                    let text = self.text(example, false)?;
                    serde_json::to_string(&text).map_err(|_| OpenApiError::Invalid)?
                }
                _ => self.text(example, true)?,
            },
            _ => self.text(example, false)?,
        };
        if text.contains("{{") || text.contains(SECRET_REF_PREFIX) {
            reasons.add(UNSAFE);
            return Ok(None);
        }
        Ok(Some(text))
    }

    fn form_text(
        &mut self,
        example: &Value,
        reasons: &mut Reasons,
    ) -> Result<Option<String>, OpenApiError> {
        // A saída é montada direto, sem listas intermediárias de pares.
        let mut output = String::new();
        match example {
            Value::Object(fields) => {
                for (key, value) in fields {
                    self.charge(key.len() + 2)?;
                    for value in list_or_single(value) {
                        self.charge(key.len() + 2)?;
                        if value.is_object() || value.is_array() {
                            reasons.add(SKIPPED_FIELDS);
                            continue;
                        }
                        let value = match value {
                            Value::Null => String::new(),
                            value => self.text(value, false)?,
                        };
                        push_form_line(&mut output, key, &value, reasons);
                    }
                }
            }
            Value::String(text) => {
                for (key, value) in form_urlencoded::parse(text.as_bytes()) {
                    self.charge(key.len() + value.len() + 2)?;
                    push_form_line(&mut output, &key, &value, reasons);
                }
            }
            _ => reasons.add(SKIPPED_FIELDS),
        }
        Ok(Some(output))
    }

    /// Usa a primeira tag como pasta, declarando-a uma única vez.
    fn folder(&mut self, operation: &Map<String, Value>) -> Result<String, OpenApiError> {
        let Some(tag) = operation
            .get("tags")
            .and_then(Value::as_array)
            .and_then(|tags| tags.first())
            .and_then(Value::as_str)
        else {
            return Ok(String::new());
        };
        let folder = clean_name(tag).replace(FOLDER_SEP, "-");
        if !folder.is_empty() && !self.folder_paths.contains(&folder) {
            self.charge(folder.len())?;
            self.folder_paths.insert(folder.clone());
            self.folders.push(Folder {
                headers: String::new(),
                id: new_id(),
                path: folder.clone(),
                variables: Default::default(),
                auth_type: AuthType::Inherit,
                auth_name: String::new(),
                auth_value: String::new(),
                extra: Default::default(),
            });
        }
        Ok(folder)
    }
}

struct OperationSource<'a, 'p> {
    method: &'static str,
    path: &'p str,
    operation: &'a Map<String, Value>,
    shared_parameters: Option<&'a Value>,
    servers: Option<&'a [Value]>,
    path_issue: Option<Issue>,
}

struct Parameter<'a> {
    key: (String, String),
    name: &'a str,
    location: &'a str,
    map: &'a Map<String, Value>,
}

struct Limited<'a> {
    output: Vec<u8>,
    left: &'a mut usize,
}

impl io::Write for Limited<'_> {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        *self.left = self
            .left
            .checked_sub(buffer.len())
            .ok_or(io::ErrorKind::OutOfMemory)?;
        self.output.extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn params_or_headers<'v>(
    header: bool,
    params: &'v mut Vec<String>,
    headers: &'v mut Vec<String>,
) -> &'v mut Vec<String> {
    if header { headers } else { params }
}

/// Os nomes de cabeçalho não diferenciam maiúsculas.
fn parameter_key(location: &str, name: &str) -> (String, String) {
    let name = if location == "header" {
        name.to_ascii_lowercase()
    } else {
        name.to_owned()
    };
    (location.to_owned(), name)
}

/// Resolve um ponteiro JSON vindo de um fragmento de URI: `%`, depois `~1`, depois `~0`.
fn pointer<'a>(document: &'a Value, fragment: &str) -> Option<&'a Value> {
    let decoded = percent_decode(fragment)?;
    if decoded.is_empty() {
        return Some(document);
    }
    decoded
        .strip_prefix('/')?
        .split('/')
        .try_fold(document, |value, token| {
            let token = token.replace("~1", "/").replace("~0", "~");
            match value {
                Value::Object(map) => map.get(&token),
                Value::Array(items) => items.get(token.parse::<usize>().ok()?),
                _ => None,
            }
        })
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = text.bytes();
    let mut output = Vec::with_capacity(text.len());
    while let Some(byte) = bytes.next() {
        if byte != b'%' {
            output.push(byte);
            continue;
        }
        let high = char::from(bytes.next()?).to_digit(16)?;
        let low = char::from(bytes.next()?).to_digit(16)?;
        output.push(u8::try_from(high * 16 + low).ok()?);
    }
    String::from_utf8(output).ok()
}

fn percent_encode(text: &str, allowed: &[u8]) -> String {
    let mut output = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) || allowed.contains(&byte) {
            output.push(char::from(byte));
        } else {
            output.push_str(&format!("%{byte:02X}"));
        }
    }
    output
}

fn encode_path(path: &str) -> String {
    percent_encode(path, b"/!$&'()*+,;=:@%")
}

fn encode_segment(value: &str) -> String {
    percent_encode(value, b"")
}

/// Substitui as variáveis do servidor pelos valores `default`.
fn expand_server(template: &str, variables: Option<&Value>) -> Result<String, Issue> {
    const TOO_LONG: Issue = "Servidor longo demais.";
    if template.len() > MAX_URL_BYTES {
        return Err(TOO_LONG);
    }
    let mut output = String::new();
    let mut rest = template;
    while let Some(start) = rest.find('{') {
        let Some(length) = rest[start + 1..].find('}') else {
            break;
        };
        let value = variables
            .and_then(|variables| variables.get(&rest[start + 1..start + 1 + length]))
            .and_then(|variable| variable.get("default"))
            .and_then(Value::as_str)
            .ok_or("Variável de servidor sem default.")?;
        // Confere antes de copiar: o `default` pode ser muito grande.
        if output.len() + start + value.len() > MAX_URL_BYTES {
            return Err(TOO_LONG);
        }
        output.push_str(&rest[..start]);
        output.push_str(value);
        rest = &rest[start + length + 2..];
    }
    output.push_str(rest);
    Ok(output)
}

fn non_empty_array(value: Option<&Value>) -> Option<&[Value]> {
    value
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .filter(|items| !items.is_empty())
}

fn present(value: Option<&Value>) -> Option<&Value> {
    value.filter(|value| !value.is_null())
}

const SKIPPED_FIELDS: Issue = "Há campos do formulário que não foram copiados.";

fn push_form_line(output: &mut String, key: &str, value: &str, reasons: &mut Reasons) {
    let line = write_pair_line(key, value, '=', true)
        .ok()
        .filter(|_| is_safe_value(key) && is_safe_value(value));
    let Some(line) = line else {
        reasons.add(SKIPPED_FIELDS);
        return;
    };
    if !output.is_empty() {
        output.push('\n');
    }
    output.push_str(&line);
}

fn list_or_single(value: &Value) -> &[Value] {
    value
        .as_array()
        .map_or_else(|| std::slice::from_ref(value), Vec::as_slice)
}

fn essence(media: &str) -> String {
    media
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

/// Preferência e tipo de corpo de um tipo de mídia com suporte.
fn media_kind(media: &str) -> Option<(u8, BodyType)> {
    if media.len() > MAX_TOKEN_BYTES {
        return None;
    }
    let essence = essence(media);
    if essence == "application/json" {
        Some((0, BodyType::Json))
    } else if essence.starts_with("application/") && essence.ends_with("+json") {
        Some((1, BodyType::Json))
    } else if essence == "application/x-www-form-urlencoded" {
        Some((2, BodyType::Form))
    } else if essence.starts_with("text/") && essence != "text/xml" {
        Some((3, BodyType::Text))
    } else {
        None
    }
}

/// Cabe em uma linha e não seria interpretado como variável nem como segredo.
fn is_safe_value(text: &str) -> bool {
    !text.contains(['\r', '\n', '\0']) && !text.contains("{{") && !text.contains(SECRET_REF_PREFIX)
}

fn placeholder(variable: &str) -> String {
    format!("{{{{{variable}}}}}")
}

fn variable_name(name: &str) -> String {
    let name: String = name
        .chars()
        .take(100)
        .map(|ch| {
            if ch.is_control() || matches!(ch, '{' | '}') {
                '_'
            } else {
                ch
            }
        })
        .collect();
    let name = name.trim();
    if name.is_empty() || name.contains(SECRET_REF_PREFIX) {
        "param".to_owned()
    } else {
        name.to_owned()
    }
}

/// Texto curto e sem caracteres de controle, seguro para exibir.
fn label(text: &str, limit: usize) -> String {
    text.chars()
        .take(limit)
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .collect()
}

fn clean_name(text: &str) -> String {
    label(text.trim(), 200).trim().to_owned()
}
