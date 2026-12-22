use std::fmt;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::cookies::CookieJar;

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

/// Identidade de cliente para autenticação mTLS codificada em DER.
#[derive(Clone, PartialEq, Eq)]
pub struct ClientIdentity {
    /// Cadeia de certificados do cliente em DER (o certificado folha deve ser o primeiro).
    pub certificate_chain: Vec<Vec<u8>>,
    /// Chave privada correspondente ao certificado folha em DER (PKCS#8, PKCS#1 ou SEC1).
    pub private_key: Vec<u8>,
}

impl ClientIdentity {
    pub fn new(certificate_chain: Vec<Vec<u8>>, private_key: Vec<u8>) -> Self {
        Self {
            certificate_chain,
            private_key,
        }
    }
}

impl fmt::Debug for ClientIdentity {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ClientIdentity")
            .field("certificate_chain_len", &self.certificate_chain.len())
            .field("private_key", &"[REDACTED]")
            .finish()
    }
}

/// Opções de verificação TLS e identidade mTLS para o cliente HTTP.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsOptions {
    /// Carrega os certificados raiz do sistema operacional.
    pub use_native_roots: bool,
    /// Certificados raiz adicionais codificados em DER (úteis para CAs corporativas ou testes).
    pub additional_root_certs: Vec<Vec<u8>>,
    /// Certificado (cadeia) e chave privada do cliente em DER para mTLS opcional.
    pub client_identity: Option<ClientIdentity>,
}

impl Default for TlsOptions {
    fn default() -> Self {
        Self {
            use_native_roots: true,
            additional_root_certs: Vec::new(),
            client_identity: None,
        }
    }
}

/// Credencial Basic opcional para autenticação junto ao proxy HTTP.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyAuth {
    pub username: String,
    pub password: String,
}

impl ProxyAuth {
    pub fn basic(username: impl Into<String>, password: impl Into<String>) -> Self {
        Self {
            username: username.into(),
            password: password.into(),
        }
    }
}

impl fmt::Debug for ProxyAuth {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ProxyAuth([REDACTED])")
    }
}

/// Configuração explícita de proxy HTTP (`http://host:porta`).
///
/// Variáveis de ambiente como `HTTP_PROXY`, `HTTPS_PROXY` e `NO_PROXY` nunca são lidas.
#[derive(Clone, PartialEq, Eq)]
pub struct ProxyOptions {
    /// Endereço do proxy HTTP no formato `http://host:porta`.
    pub url: String,
    /// Credencial Basic enviada exclusivamente ao proxy (`Proxy-Authorization`).
    pub auth: Option<ProxyAuth>,
    /// Destinos que ignoram o proxy: host exato (`api.interno`), sufixo (`.interno` ou `*.interno`) ou IP.
    pub no_proxy: Vec<String>,
}

impl ProxyOptions {
    pub fn new(url: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            auth: None,
            no_proxy: Vec::new(),
        }
    }

    pub fn with_basic_auth(
        mut self,
        username: impl Into<String>,
        password: impl Into<String>,
    ) -> Self {
        self.auth = Some(ProxyAuth::basic(username, password));
        self
    }

    pub fn with_no_proxy<I, S>(mut self, entries: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.no_proxy = entries.into_iter().map(Into::into).collect();
        self
    }
}

impl fmt::Debug for ProxyOptions {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // A URL pode ainda não ter sido validada: tudo antes do último `@` é tratado como segredo.
        let safe_url = match self.url.rsplit_once('@') {
            Some((_, host)) => format!("[REDACTED]@{host}"),
            None => self.url.clone(),
        };
        formatter
            .debug_struct("ProxyOptions")
            .field("url", &safe_url)
            .field("auth", &self.auth)
            .field("no_proxy", &self.no_proxy)
            .finish()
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
    pub proxy: Option<ProxyOptions>,
    /// Jar do workspace; sem ele nenhum cookie é guardado nem acrescentado.
    pub cookie_jar: Option<CookieJar>,
}

impl Default for TransportOptions {
    fn default() -> Self {
        Self {
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            timeout: DEFAULT_TIMEOUT,
            max_body_bytes: DEFAULT_MAX_BODY_BYTES,
            redirect_policy: RedirectPolicy::None,
            tls: TlsOptions::default(),
            proxy: None,
            cookie_jar: None,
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
