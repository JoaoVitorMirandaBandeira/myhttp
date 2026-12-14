use std::time::Duration;

use tokio_util::sync::CancellationToken;

/// Timeout padrão para estabelecer a conexão TCP/TLS.
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Timeout padrão para toda a troca HTTP (incluindo redirecionamentos e leitura do corpo).
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// Limite máximo padrão para o corpo da resposta (16 MiB).
pub const DEFAULT_MAX_BODY_BYTES: usize = 16 * 1024 * 1024;
/// Limite padrão de bytes considerado na prévia textual da resposta (512 KiB).
pub const DEFAULT_PREVIEW_BYTES: usize = 512 * 1024;
/// Limite padrão de redirecionamentos quando o seguimento automático estiver ativado.
pub const DEFAULT_MAX_REDIRECTS: usize = 10;

/// Política de redirecionamento HTTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RedirectPolicy {
    /// Retorna respostas 3xx diretamente sem segui-las (padrão compatível com o protótipo).
    #[default]
    None,
    /// Segue redirecionamentos até o limite especificado.
    Follow { max_redirects: usize },
}

/// Opções de verificação TLS para o cliente HTTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsOptions {
    /// Carrega os certificados raiz do sistema operacional.
    pub use_native_roots: bool,
    /// Certificados raiz adicionais codificados em DER (úteis para CAs corporativas ou testes).
    pub additional_root_certs: Vec<Vec<u8>>,
}

impl Default for TlsOptions {
    fn default() -> Self {
        Self {
            use_native_roots: true,
            additional_root_certs: Vec::new(),
        }
    }
}

/// Configuração de execução para o motor HTTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransportOptions {
    pub connect_timeout: Duration,
    pub timeout: Duration,
    pub max_body_bytes: usize,
    pub redirect_policy: RedirectPolicy,
    pub tls: TlsOptions,
}

impl Default for TransportOptions {
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            timeout: DEFAULT_TIMEOUT,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            redirect_policy: RedirectPolicy::None,
            tls: TlsOptions::default(),
        }
    }
}

/// Identificador cooperativo para cancelar um envio em andamento.
#[derive(Debug, Clone, Default)]
pub struct CancelHandle {
    token: CancellationToken,
}

impl CancelHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.token.cancel();
    }

    pub fn is_cancelled(&self) -> bool {
        self.token.is_cancelled()
    }

    pub(crate) async fn cancelled(&self) {
        self.token.cancelled().await;
    }
}
