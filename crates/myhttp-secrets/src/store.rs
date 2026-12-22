use std::collections::BTreeMap;
use std::sync::RwLock;

use serde::Serialize;

use crate::error::SecretError;
use crate::reference::{SecretRef, SecretValue};

const APP_ID: &str = "myhttp";
const SCHEMA_ID: &str = "io.github.myhttp.secret.v1";
const LOCKED_HINT: &str = "Desbloqueie o cofre do sistema (GNOME Keyring/KWallet) ou informe credenciais temporárias para esta sessão.";
const UNAVAILABLE_HINT: &str = "Cofre do sistema indisponível nesta sessão. Você pode usar credenciais temporárias em memória ou referências myhttp-secret://env/<VAR>.";

/// Estado atual do cofre do sistema para exibição acionável na interface e CLI.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum VaultStatus {
    Available {
        backend: String,
    },
    Locked {
        message: String,
        action_hint: String,
    },
    Unavailable {
        reason: String,
        action_hint: String,
    },
}

/// Onde o segredo foi persistido após a tentativa de gravação.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum StoredIn {
    Keyring,
    Session,
}

/// Interface comum para armazenamento seguro de segredos.
pub trait SecretStore: Send + Sync {
    fn status(&self) -> VaultStatus;
    fn get(&self, id: &str) -> Result<Option<SecretValue>, SecretError>;
    fn set(&self, id: &str, label: &str, value: &SecretValue) -> Result<(), SecretError>;
    fn delete(&self, id: &str) -> Result<(), SecretError>;
}

/// Armazenamento em memória para credenciais temporárias de sessão e testes determinísticos.
#[derive(Default)]
pub struct MemorySecretStore {
    entries: RwLock<BTreeMap<String, SecretValue>>,
}

impl MemorySecretStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn clear(&self) {
        self.entries
            .write()
            .expect("lock do store em memória")
            .clear();
    }
}

impl SecretStore for MemorySecretStore {
    fn status(&self) -> VaultStatus {
        VaultStatus::Available {
            backend: "memory".to_owned(),
        }
    }

    fn get(&self, id: &str) -> Result<Option<SecretValue>, SecretError> {
        Ok(self
            .entries
            .read()
            .expect("lock do store em memória")
            .get(id)
            .cloned())
    }

    fn set(&self, id: &str, _label: &str, value: &SecretValue) -> Result<(), SecretError> {
        self.entries
            .write()
            .expect("lock do store em memória")
            .insert(id.to_owned(), value.clone());
        Ok(())
    }

    fn delete(&self, id: &str) -> Result<(), SecretError> {
        self.entries
            .write()
            .expect("lock do store em memória")
            .remove(id);
        Ok(())
    }
}

/// Store simulado para exercitar sessões com cofre bloqueado ou indisponível.
pub struct UnavailableStore {
    status: VaultStatus,
}

impl UnavailableStore {
    pub fn locked() -> Self {
        Self {
            status: VaultStatus::Locked {
                message: "O cofre do sistema está bloqueado.".to_owned(),
                action_hint: LOCKED_HINT.to_owned(),
            },
        }
    }

    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            status: VaultStatus::Unavailable {
                reason: reason.into(),
                action_hint: UNAVAILABLE_HINT.to_owned(),
            },
        }
    }

    fn error(&self) -> SecretError {
        match &self.status {
            VaultStatus::Locked {
                message,
                action_hint,
            } => SecretError::VaultLocked {
                message: message.clone(),
                action_hint: action_hint.clone(),
            },
            VaultStatus::Unavailable {
                reason,
                action_hint,
            } => SecretError::VaultUnavailable {
                reason: reason.clone(),
                action_hint: action_hint.clone(),
            },
            VaultStatus::Available { .. } => unreachable!(),
        }
    }
}

impl SecretStore for UnavailableStore {
    fn status(&self) -> VaultStatus {
        self.status.clone()
    }

    fn get(&self, _id: &str) -> Result<Option<SecretValue>, SecretError> {
        Err(self.error())
    }

    fn set(&self, _id: &str, _label: &str, _value: &SecretValue) -> Result<(), SecretError> {
        Err(self.error())
    }

    fn delete(&self, _id: &str) -> Result<(), SecretError> {
        Err(self.error())
    }
}

/// Provedor de cofre do sistema Linux usando Freedesktop Secret Service / Portal via `oo7`.
pub struct LinuxKeyringStore {
    runtime: tokio::runtime::Runtime,
}

impl LinuxKeyringStore {
    pub fn new() -> Result<Self, SecretError> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| SecretError::Backend(err.to_string()))?;
        Ok(Self { runtime })
    }

    fn attributes(id: &str) -> [(&'static str, &str); 3] {
        [("app", APP_ID), ("schema", SCHEMA_ID), ("secret_id", id)]
    }
}

impl SecretStore for LinuxKeyringStore {
    fn status(&self) -> VaultStatus {
        self.runtime.block_on(async {
            match oo7::Keyring::new().await {
                Ok(keyring) => match keyring.is_locked().await {
                    Ok(true) => VaultStatus::Locked {
                        message: "O cofre do sistema está bloqueado.".to_owned(),
                        action_hint: LOCKED_HINT.to_owned(),
                    },
                    Ok(false) => VaultStatus::Available {
                        backend: "freedesktop-secret-service".to_owned(),
                    },
                    Err(error) => match map_oo7_error(error) {
                        SecretError::VaultLocked {
                            message,
                            action_hint,
                        } => VaultStatus::Locked {
                            message,
                            action_hint,
                        },
                        other => VaultStatus::Unavailable {
                            reason: other.to_string(),
                            action_hint: UNAVAILABLE_HINT.to_owned(),
                        },
                    },
                },
                Err(error) => match map_oo7_error(error) {
                    SecretError::VaultLocked {
                        message,
                        action_hint,
                    } => VaultStatus::Locked {
                        message,
                        action_hint,
                    },
                    SecretError::VaultUnavailable {
                        reason,
                        action_hint,
                    } => VaultStatus::Unavailable {
                        reason,
                        action_hint,
                    },
                    other => VaultStatus::Unavailable {
                        reason: other.to_string(),
                        action_hint: UNAVAILABLE_HINT.to_owned(),
                    },
                },
            }
        })
    }

    fn get(&self, id: &str) -> Result<Option<SecretValue>, SecretError> {
        let attrs = Self::attributes(id);
        self.runtime.block_on(async {
            let keyring = oo7::Keyring::new().await.map_err(map_oo7_error)?;
            let items = keyring.search_items(&attrs).await.map_err(map_oo7_error)?;
            let Some(item) = items.into_iter().next() else {
                return Ok(None);
            };
            let secret = item.secret().await.map_err(map_oo7_error)?;
            let text = std::str::from_utf8(secret.as_bytes()).map_err(|_| {
                SecretError::Backend("O item salvo no cofre não contém texto UTF-8 válido.".into())
            })?;
            Ok(Some(SecretValue::new(text)))
        })
    }

    fn set(&self, id: &str, label: &str, value: &SecretValue) -> Result<(), SecretError> {
        let attrs = Self::attributes(id);
        let secret = oo7::Secret::text(value.expose());
        self.runtime.block_on(async {
            let keyring = oo7::Keyring::new().await.map_err(map_oo7_error)?;
            keyring
                .create_item(label, &attrs, secret, true)
                .await
                .map_err(map_oo7_error)
        })
    }

    fn delete(&self, id: &str) -> Result<(), SecretError> {
        let attrs = Self::attributes(id);
        self.runtime.block_on(async {
            let keyring = oo7::Keyring::new().await.map_err(map_oo7_error)?;
            keyring.delete(&attrs).await.map_err(map_oo7_error)
        })
    }
}

fn map_oo7_error(error: oo7::Error) -> SecretError {
    match error {
        oo7::Error::File(oo7::file::Error::Locked)
        | oo7::Error::DBus(oo7::dbus::Error::Service(oo7::dbus::ServiceError::IsLocked(_)))
        | oo7::Error::DBus(oo7::dbus::Error::Dismissed) => SecretError::VaultLocked {
            message: "O cofre de credenciais do sistema está bloqueado.".to_owned(),
            action_hint: LOCKED_HINT.to_owned(),
        },
        oo7::Error::DBus(oo7::dbus::Error::ZBus(_))
        | oo7::Error::DBus(oo7::dbus::Error::IO(_))
        | oo7::Error::File(oo7::file::Error::Portal(_))
        | oo7::Error::File(oo7::file::Error::NoDataDir) => SecretError::VaultUnavailable {
            reason: "Não há serviço Secret Service ou portal D-Bus ativo nesta sessão.".to_owned(),
            action_hint: UNAVAILABLE_HINT.to_owned(),
        },
        other => SecretError::Backend(other.to_string()),
    }
}

/// Abstração para leitura de variáveis de ambiente (processo real ou mapa de teste).
pub trait EnvLookup: Send + Sync {
    fn get(&self, name: &str) -> Option<String>;
}

/// Lê variáveis diretamente do ambiente do processo.
#[derive(Debug, Default, Clone, Copy)]
pub struct ProcessEnv;

impl EnvLookup for ProcessEnv {
    fn get(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// Provedor determinístico em memória para testes de CI e ambiente.
#[derive(Debug, Default, Clone)]
pub struct MapEnv(pub BTreeMap<String, String>);

impl EnvLookup for MapEnv {
    fn get(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

/// Resolve referências de segredos combinando cofre persistente, sessão temporária e ambiente.
pub struct SecretResolver {
    persistent: Box<dyn SecretStore>,
    session: MemorySecretStore,
    env: Box<dyn EnvLookup>,
}

impl SecretResolver {
    pub fn new(persistent: Box<dyn SecretStore>, env: Box<dyn EnvLookup>) -> Self {
        Self {
            persistent,
            session: MemorySecretStore::new(),
            env,
        }
    }

    pub fn system() -> Result<Self, SecretError> {
        Ok(Self::new(
            Box::new(LinuxKeyringStore::new()?),
            Box::new(ProcessEnv),
        ))
    }

    pub fn vault_status(&self) -> VaultStatus {
        self.persistent.status()
    }

    pub fn set_session_secret(&self, id: &str, value: SecretValue) {
        let _ = self.session.set(id, id, &value);
    }

    pub fn clear_session_secrets(&self) {
        self.session.clear();
    }

    /// Resolve uma referência para o valor em memória, usando override temporário de sessão quando necessário.
    pub fn resolve(&self, reference: &SecretRef) -> Result<SecretValue, SecretError> {
        match reference {
            SecretRef::Keyring { id } => match self.persistent.get(id) {
                Ok(Some(value)) => Ok(value),
                Ok(None) => self
                    .session
                    .get(id)?
                    .ok_or_else(|| SecretError::NotFound(reference.to_string())),
                Err(
                    error
                    @ (SecretError::VaultLocked { .. } | SecretError::VaultUnavailable { .. }),
                ) => {
                    if let Some(value) = self.session.get(id)? {
                        Ok(value)
                    } else {
                        Err(error)
                    }
                }
                Err(other) => Err(other),
            },
            SecretRef::Session { id } => self
                .session
                .get(id)?
                .ok_or_else(|| SecretError::NotFound(reference.to_string())),
            SecretRef::Env { name } => self
                .env
                .get(name)
                .filter(|value| !value.is_empty())
                .map(SecretValue::new)
                .ok_or_else(|| SecretError::EnvVarMissing(name.clone())),
        }
    }

    /// Apaga o item do cofre e a cópia da sessão. Se o cofre falhar, nada é apagado.
    ///
    /// Numa referência de sessão, a falta de um cofre não impede apagar a memória; um cofre
    /// bloqueado impede, porque pode guardar uma cópia anterior. `env` não é apagável.
    pub fn delete(&self, reference: &SecretRef) -> Result<(), SecretError> {
        let (id, session_only) = match reference {
            SecretRef::Keyring { id } => (id, false),
            SecretRef::Session { id } => (id, true),
            SecretRef::Env { .. } => {
                return Err(SecretError::InvalidReference(
                    "Variáveis de ambiente não são apagadas pelo myhttp.".into(),
                ));
            }
        };
        match self.persistent.delete(id) {
            Err(SecretError::VaultUnavailable { .. }) if session_only => {}
            result => result?,
        }
        self.session.delete(id)
    }

    /// Tenta gravar no cofre do sistema; se bloqueado/indisponível, armazena temporariamente na sessão.
    pub fn store_or_session(
        &self,
        id: &str,
        label: &str,
        value: SecretValue,
    ) -> Result<(SecretRef, StoredIn), SecretError> {
        match self.persistent.set(id, label, &value) {
            Ok(()) => Ok((SecretRef::keyring(id)?, StoredIn::Keyring)),
            Err(SecretError::VaultLocked { .. } | SecretError::VaultUnavailable { .. }) => {
                self.session.set(id, label, &value)?;
                Ok((SecretRef::session(id)?, StoredIn::Session))
            }
            Err(other) => Err(other),
        }
    }
}
