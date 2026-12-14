use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use thiserror::Error;

pub(crate) type Variables = BTreeMap<String, String>;

pub(crate) const LEGACY_VERSION: u64 = 1;
pub(crate) const CURRENT_VERSION: u64 = 2;

#[derive(Deserialize, Serialize)]
pub struct Workspace {
    pub collections: Vec<Collection>,
    pub environments: Vec<Environment>,
    #[serde(default)]
    pub active_environment: String,
}

#[derive(Deserialize, Serialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub requests: Vec<Request>,
    pub variables: Variables,
}

#[derive(Deserialize, Serialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub variables: Variables,
}

#[derive(Deserialize, Serialize)]
pub struct Request {
    pub id: String,
    pub name: String,
    pub method: String,
    pub url: String,
    pub headers: String,
    pub params: String,
    pub body_type: BodyType,
    pub body: String,
    pub auth_type: AuthType,
    pub auth_name: String,
    pub auth_value: String,
    pub folder: String,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum BodyType {
    #[serde(rename = "Nenhum")]
    None,
    #[serde(rename = "JSON")]
    Json,
    #[serde(rename = "Texto")]
    Text,
    #[serde(rename = "Formulário")]
    Form,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
pub enum AuthType {
    #[serde(rename = "Nenhuma")]
    None,
    Bearer,
    Basic,
    #[serde(rename = "API key no header")]
    ApiHeader,
    #[serde(rename = "API key na URL")]
    ApiQuery,
}

#[derive(Debug, Error)]
pub enum WorkspaceError {
    #[error("Não foi possível ler o workspace: {0}")]
    Read(#[from] std::io::Error),
    #[error("O workspace contém JSON inválido ou campos incompatíveis.")]
    Invalid,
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
    let workspace = serde_json::from_slice(bytes).map_err(|_| WorkspaceError::Invalid)?;
    Ok((workspace, version, document))
}
