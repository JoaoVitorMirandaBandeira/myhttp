use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use zeroize::Zeroizing;

use crate::error::SecretError;

/// Prefixo padrão das referências persistidas em vez de segredos em texto claro.
pub const SECRET_REF_PREFIX: &str = "myhttp-secret://";

/// Referência simbólica para um segredo fora do arquivo do workspace.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SecretRef {
    /// Segredo armazenado no cofre do sistema (Freedesktop Secret Service / Portal).
    Keyring { id: String },
    /// Segredo lido de uma variável de ambiente do processo (ideal para CI e CLI).
    Env { name: String },
    /// Segredo temporário mantido apenas em memória durante a sessão atual.
    Session { id: String },
}

impl SecretRef {
    pub fn keyring(id: impl Into<String>) -> Result<Self, SecretError> {
        let id = id.into();
        validate_id(&id)?;
        Ok(Self::Keyring { id })
    }

    pub fn env(name: impl Into<String>) -> Result<Self, SecretError> {
        let name = name.into();
        validate_env_name(&name)?;
        Ok(Self::Env { name })
    }

    pub fn session(id: impl Into<String>) -> Result<Self, SecretError> {
        let id = id.into();
        validate_id(&id)?;
        Ok(Self::Session { id })
    }

    /// Verifica rapidamente se o texto usa o esquema de referência do myhttp.
    pub fn is_reference(raw: &str) -> bool {
        raw.trim().starts_with(SECRET_REF_PREFIX)
    }

    /// Faz o parsing estrito de uma referência `myhttp-secret://<provedor>/<identificador>`.
    pub fn parse(raw: &str) -> Result<Self, SecretError> {
        let trimmed = raw.trim();
        let rest = trimmed.strip_prefix(SECRET_REF_PREFIX).ok_or_else(|| {
            SecretError::InvalidReference(
                "A referência deve começar com `myhttp-secret://`.".into(),
            )
        })?;
        let (scheme, target) = rest.split_once('/').ok_or_else(|| {
            SecretError::InvalidReference(
                "Use o formato `myhttp-secret://<keyring|env|session>/<identificador>`.".into(),
            )
        })?;
        match scheme {
            "keyring" => Self::keyring(target),
            "env" => Self::env(target),
            "session" => Self::session(target),
            _ => Err(SecretError::InvalidReference(
                "Provedor de credenciais desconhecido.".into(),
            )),
        }
    }
}

impl fmt::Display for SecretRef {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Keyring { id } => write!(formatter, "{SECRET_REF_PREFIX}keyring/{id}"),
            Self::Env { name } => write!(formatter, "{SECRET_REF_PREFIX}env/{name}"),
            Self::Session { id } => write!(formatter, "{SECRET_REF_PREFIX}session/{id}"),
        }
    }
}

impl Serialize for SecretRef {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::parse(&raw).map_err(serde::de::Error::custom)
    }
}

fn validate_id(id: &str) -> Result<(), SecretError> {
    if id.is_empty()
        || id.len() > 128
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b':' | b'-'))
    {
        return Err(SecretError::InvalidReference(
            "Identificador deve ter entre 1 e 128 caracteres ASCII (`a-zA-Z0-9._:-`).".into(),
        ));
    }
    Ok(())
}

fn validate_env_name(name: &str) -> Result<(), SecretError> {
    let mut bytes = name.bytes();
    let Some(first) = bytes.next() else {
        return Err(SecretError::InvalidReference(
            "Nome de variável de ambiente não pode ser vazio.".into(),
        ));
    };
    let valid_first = first.is_ascii_alphabetic() || first == b'_';
    let valid_rest = bytes.all(|byte| byte.is_ascii_alphanumeric() || byte == b'_');
    if !valid_first || !valid_rest || name.len() > 128 {
        return Err(SecretError::InvalidReference(
            "Nome de variável de ambiente inválido para referência `env`.".into(),
        ));
    }
    Ok(())
}

/// Valor secreto mantido com `Zeroizing` em memória e protegido contra impressão em `Debug`.
#[derive(Clone)]
pub struct SecretValue {
    inner: Zeroizing<String>,
}

impl SecretValue {
    pub fn new(value: impl Into<String>) -> Self {
        Self {
            inner: Zeroizing::new(value.into()),
        }
    }

    pub fn expose(&self) -> &str {
        self.inner.as_str()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    /// Retorna uma prévia mascarada segura para revisão em tela ou CLI.
    pub fn masked(&self) -> String {
        mask_secret_str(&self.inner)
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("SecretValue([REDACTED])")
    }
}

impl PartialEq for SecretValue {
    fn eq(&self, other: &Self) -> bool {
        self.inner.as_bytes() == other.inner.as_bytes()
    }
}

impl Eq for SecretValue {}

/// Mascara uma string secreta sem expor valores curtos nem vazar o início do segredo.
pub(crate) fn mask_secret_str(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let char_count = raw.chars().count();
    if char_count < 12 {
        return "••••".to_owned();
    }
    let tail: String = raw
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    format!("••••{tail}")
}
