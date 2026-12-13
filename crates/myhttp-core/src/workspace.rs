use std::collections::BTreeMap;
use std::path::Path;

use serde::Deserialize;
use thiserror::Error;

pub(crate) type Variables = BTreeMap<String, String>;

#[derive(Deserialize)]
pub struct Workspace {
    pub collections: Vec<Collection>,
    pub environments: Vec<Environment>,
    #[serde(default)]
    pub active_environment: String,
}

#[derive(Deserialize)]
pub struct Collection {
    pub id: String,
    pub name: String,
    pub requests: Vec<Request>,
    pub variables: Variables,
}

#[derive(Deserialize)]
pub struct Environment {
    pub id: String,
    pub name: String,
    pub variables: Variables,
}

#[derive(Deserialize)]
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

#[derive(Clone, Copy, Deserialize)]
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

#[derive(Clone, Copy, Deserialize)]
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
    #[error("Versão do workspace incompatível: esperava 1, recebi {0}.")]
    Version(u64),
}

impl Workspace {
    pub fn load(path: &Path) -> Result<Self, WorkspaceError> {
        Self::from_json(&std::fs::read(path)?)
    }

    pub fn from_json(bytes: &[u8]) -> Result<Self, WorkspaceError> {
        let document: serde_json::Value =
            serde_json::from_slice(bytes).map_err(|_| WorkspaceError::Invalid)?;
        match document.get("version").and_then(serde_json::Value::as_u64) {
            Some(1) => serde_json::from_value(document).map_err(|_| WorkspaceError::Invalid),
            Some(version) => Err(WorkspaceError::Version(version)),
            None => Err(WorkspaceError::Invalid),
        }
    }
}
