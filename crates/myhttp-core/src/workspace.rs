use std::collections::BTreeMap;
use std::fmt::{self, Write as _};
use std::fs::File;
use std::hash::{BuildHasher, RandomState};
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use thiserror::Error;

pub(crate) type Variables = BTreeMap<String, String>;

pub(crate) const LEGACY_VERSION: u64 = 1;
pub(crate) const CURRENT_VERSION: u64 = 2;

#[derive(Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Workspace {
    pub collections: Vec<Collection>,
    pub environments: Vec<Environment>,
    #[serde(default)]
    pub active_environment: String,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Folder>,
    pub requests: Vec<Request>,
    pub variables: Variables,
    #[serde(default = "inherit", skip_serializing_if = "is_inherited")]
    pub auth_type: AuthType,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_value: String,
    /// Cabeçalhos herdados pelas requisições, no mesmo formato de `Request::headers`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub headers: String,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Folder {
    pub id: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Variables::is_empty")]
    pub variables: Variables,
    #[serde(default = "inherit", skip_serializing_if = "is_inherited")]
    pub auth_type: AuthType,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub auth_value: String,
    /// Cabeçalhos herdados pelas requisições da pasta e das pastas internas.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub headers: String,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub variables: Variables,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: String,
    pub params: String,
    pub body_type: BodyType,
    pub body: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upload: Option<Upload>,
    /// Consulta e variáveis GraphQL. Com ele, `body_type` fica `Nenhum`, como em `upload`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graphql: Option<GraphQl>,
    pub auth_type: AuthType,
    pub auth_name: String,
    pub auth_value: String,
    pub folder: String,
    #[serde(default, skip_serializing_if = "Variables::is_empty")]
    pub variables: Variables,
    /// Cabeçalhos herdados de coleção e pastas que esta requisição desativa, pelo nome, sem
    /// diferenciar maiúsculas. Não afeta os cabeçalhos da própria requisição.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub disabled_inherited_headers: Vec<String>,
    /// Script antes do envio. O núcleo só guarda o texto; quem executa é o motor de scripts.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub script_before: String,
    /// Script depois da resposta. O núcleo só guarda o texto; quem executa é o motor de scripts.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub script_after: String,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

/// Corpo enviado por streaming a partir de arquivo único ou formulário `multipart/form-data`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Upload {
    File {
        path: String,
    },
    Multipart {
        #[serde(default)]
        fields: Vec<UploadField>,
    },
}

/// Campo ordenado de um formulário multipart persistido no workspace.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum UploadField {
    Text {
        name: String,
        #[serde(default)]
        value: String,
    },
    File {
        name: String,
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        file_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content_type: Option<String>,
    },
}

impl fmt::Debug for Upload {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File { path } => formatter.debug_struct("File").field("path", path).finish(),
            Self::Multipart { fields } => formatter
                .debug_struct("Multipart")
                .field("fields", fields)
                .finish(),
        }
    }
}

impl fmt::Debug for UploadField {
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

/// Consulta e variáveis GraphQL, como texto. Enviadas como `{"query", "variables"}` em `POST`.
/// Campos desconhecidos ficam em `extra`, como na requisição.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphQl {
    #[serde(default)]
    pub query: String,
    #[serde(default)]
    pub variables: String,
    #[serde(default, flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl fmt::Debug for GraphQl {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A consulta e as variáveis podem trazer credenciais.
        formatter
            .debug_struct("GraphQl")
            .field("query", &"[REDACTED]")
            .field("variables", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BodyType {
    #[default]
    #[serde(rename = "Nenhum")]
    None,
    #[serde(rename = "JSON")]
    Json,
    #[serde(rename = "Texto")]
    Text,
    #[serde(rename = "Formulário")]
    Form,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthType {
    #[default]
    #[serde(rename = "Nenhuma")]
    None,
    #[serde(rename = "Herdar")]
    Inherit,
    Bearer,
    Basic,
    #[serde(rename = "API key no header")]
    ApiHeader,
    #[serde(rename = "API key na URL")]
    ApiQuery,
}

fn inherit() -> AuthType {
    AuthType::Inherit
}

fn is_inherited(kind: &AuthType) -> bool {
    *kind == AuthType::Inherit
}

// Até os campos extras podem conter credenciais, inclusive nos rascunhos.
macro_rules! debug_identity {
    ($ty:ident $(, $field:ident)*) => {
        impl fmt::Debug for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($ty))
                    $(.field(stringify!($field), &self.$field))*
                    .finish_non_exhaustive()
            }
        }
    };
}

debug_identity!(Workspace, active_environment);
debug_identity!(Collection, id, name);
debug_identity!(Folder, id, path);
debug_identity!(Environment, id, name);
debug_identity!(Request, id, name);

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("Não foi possível ler o workspace: {0}")]
    Read(#[from] std::io::Error),
    #[error("O workspace contém JSON inválido ou campos incompatíveis.")]
    Invalid,
    #[error("Campo desconhecido em upload: {0}.")]
    UnknownUploadField(String),
    #[error("Versão do workspace incompatível: {0}. Versões aceitas: 1 e 2.")]
    Version(u64),
}

impl Workspace {
    pub fn load(path: &Path) -> Result<Self, WorkspaceError> {
        Self::from_json(&std::fs::read(path)?)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, WorkspaceError> {
        parse_workspace(bytes).map(|(workspace, _, _)| workspace)
    }
}

pub(crate) type WorkspaceDocument<'a> = BTreeMap<String, &'a RawValue>;

pub(crate) fn parse_workspace(
    bytes: &[u8],
) -> Result<(Workspace, u64, WorkspaceDocument<'_>), WorkspaceError> {
    let document: WorkspaceDocument<'_> =
        serde_json::from_slice(bytes).map_err(|_| WorkspaceError::Invalid)?;
    let version = document.get("version").ok_or(WorkspaceError::Invalid)?;
    let version = serde_json::from_str(version.get()).map_err(|_| WorkspaceError::Invalid)?;
    if !matches!(version, LEGACY_VERSION | CURRENT_VERSION) {
        return Err(WorkspaceError::Version(version));
    }
    let mut workspace: Workspace = serde_json::from_slice(bytes).map_err(parse_error)?;
    workspace.extra.remove("version");
    Ok((workspace, version, document))
}

fn parse_error(error: serde_json::Error) -> WorkspaceError {
    let message = error.to_string();
    if let Some(rest) = message.strip_prefix("unknown field `")
        && let Some((field, _)) = rest.split_once('`')
    {
        return WorkspaceError::UnknownUploadField(field.to_owned());
    }
    WorkspaceError::Invalid
}

#[derive(Serialize)]
struct SerializableWorkspace<'a> {
    version: u64,
    collections: &'a [Collection],
    environments: &'a [Environment],
    active_environment: &'a str,
    #[serde(flatten)]
    extra: BTreeMap<&'a str, &'a serde_json::Value>,
}

pub(crate) fn serialize_workspace<W: std::io::Write>(
    writer: W,
    workspace: &Workspace,
) -> Result<(), serde_json::Error> {
    let extra = workspace
        .extra
        .iter()
        .filter(|(key, _)| {
            !matches!(
                key.as_str(),
                "version" | "collections" | "environments" | "active_environment"
            )
        })
        .map(|(key, value)| (key.as_str(), value))
        .collect();
    let serializable = SerializableWorkspace {
        version: CURRENT_VERSION,
        collections: &workspace.collections,
        environments: &workspace.environments,
        active_environment: &workspace.active_environment,
        extra,
    };
    serde_json::to_writer_pretty(writer, &serializable)
}

pub(crate) fn new_id() -> String {
    static FALLBACK_COUNTER: AtomicU64 = AtomicU64::new(0);
    let mut bytes = [0u8; 16];
    let filled = File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_ok();
    if !filled {
        let counter = FALLBACK_COUNTER.fetch_add(1, Ordering::Relaxed);
        let pid = u64::from(std::process::id());
        let first = RandomState::new().hash_one((pid, counter));
        let second = RandomState::new().hash_one((counter, pid));
        bytes[..8].copy_from_slice(&first.to_le_bytes());
        bytes[8..].copy_from_slice(&second.to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let mut id = String::with_capacity(32);
    for byte in bytes {
        let _ = write!(&mut id, "{byte:02x}");
    }
    id
}
