use thiserror::Error;

/// Erros seguros do cofre e da resolução de referências (nunca incluem segredos em texto claro).
#[derive(Debug, Error)]
pub enum SecretError {
    #[error("Referência de segredo inválida: {0}")]
    InvalidReference(String),
    #[error("Segredo não encontrado no cofre ou na sessão para a referência `{0}`.")]
    NotFound(String),
    #[error("Variável de ambiente ausente ou vazia para o segredo: `{0}`.")]
    EnvVarMissing(String),
    #[error("{message} {action_hint}")]
    VaultLocked {
        message: String,
        action_hint: String,
    },
    #[error("{reason} {action_hint}")]
    VaultUnavailable { reason: String, action_hint: String },
    #[error("Falha ao acessar o cofre de credenciais: {0}")]
    Backend(String),
    #[error(
        "O workspace contém JSON inválido ou estrutura incompatível para migração de segredos."
    )]
    InvalidWorkspace,
    #[error("O workspace mudou durante a migração. Revise o plano novamente.")]
    WorkspaceChanged,
    #[error("Falha de E/S ao manipular credenciais do workspace: {0}")]
    Io(#[from] std::io::Error),
}
