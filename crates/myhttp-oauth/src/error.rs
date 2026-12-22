use std::fmt;

use myhttp_secrets::Redactor;
use myhttp_transport::ErrorKind;
use thiserror::Error;

const MAX_ERROR_CHARS: usize = 64;
const MAX_DESCRIPTION_CHARS: usize = 300;

/// `error` e `error_description` do provedor, já sem segredos conhecidos e com tamanho limitado.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderError {
    pub error: String,
    pub description: Option<String>,
}

impl ProviderError {
    pub(crate) fn sanitized(error: &str, description: Option<&str>, secrets: &Redactor) -> Self {
        Self {
            error: sanitize(error, MAX_ERROR_CHARS, secrets),
            description: description.map(|text| sanitize(text, MAX_DESCRIPTION_CHARS, secrets)),
        }
    }
}

impl fmt::Display for ProviderError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.error)?;
        match &self.description {
            Some(description) => write!(formatter, " ({description})"),
            None => Ok(()),
        }
    }
}

/// Redige antes de cortar, para o corte não deixar metade de um segredo à mostra.
pub(crate) fn sanitize(text: &str, max_chars: usize, secrets: &Redactor) -> String {
    secrets
        .redact_text(text)
        .chars()
        .map(|ch| if ch.is_control() { ' ' } else { ch })
        .take(max_chars)
        .collect()
}

/// Falhas do retorno do navegador ao servidor local.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CallbackError {
    #[error("O `state` do retorno está ausente ou não confere.")]
    StateMismatch,
    #[error("O provedor recusou a autorização: {0}")]
    Provider(ProviderError),
    #[error("O retorno não trouxe o código de autorização.")]
    MissingCode,
    #[error("O retorno repetiu um parâmetro.")]
    DuplicateParameter,
    #[error("Requisição a um caminho que não é o de retorno.")]
    UnknownPath,
    #[error(
        "Tempo limite esperando o retorno da autorização ({unknown_paths} requisição(ões) a outros caminhos)."
    )]
    TimedOut { unknown_paths: usize },
    #[error("Não foi possível abrir o servidor de retorno em 127.0.0.1:{port}.")]
    Bind { port: u16 },
}

/// Erros do OAuth 2. Nenhuma variante carrega token, código ou segredo.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum OAuthError {
    #[error("Configuração OAuth inválida: {0}")]
    Config(String),
    #[error(transparent)]
    Callback(#[from] CallbackError),
    #[error("Operação OAuth cancelada.")]
    Cancelled,
    #[error("Falha ao falar com o provedor: {message}")]
    Transport { kind: ErrorKind, message: String },
    #[error("O provedor recusou o pedido de token (HTTP {status}): {details}")]
    Provider { status: u16, details: ProviderError },
    #[error("O endpoint de token respondeu com redirecionamento (HTTP {0}), que não é seguido.")]
    Redirect(u16),
    #[error("Resposta inválida do endpoint de token: {0}")]
    InvalidResponse(String),
    #[error("{0}")]
    Vault(String),
    #[error("É preciso autorizar novamente: {0}")]
    NeedsAuthorization(String),
    #[error("A tarefa OAuth foi interrompida antes de terminar.")]
    Internal,
}
