use std::error::Error as StdError;
use std::io;
use std::path::{Path, PathBuf};

use serde::Serialize;
use thiserror::Error;

use crate::alert::{OpenedConnection, received_alert};
use crate::proxy::ProxyConnectError;

/// Categoria estruturada de falha no transporte HTTP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    InvalidRequest,
    Dns,
    Connect,
    Proxy,
    Tls,
    Timeout,
    Cancelled,
    RedirectLimit,
    BodyTooLarge,
    Protocol,
}

impl ErrorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::Dns => "dns",
            Self::Connect => "connect",
            Self::Proxy => "proxy",
            Self::Tls => "tls",
            Self::Timeout => "timeout",
            Self::Cancelled => "cancelled",
            Self::RedirectLimit => "redirect_limit",
            Self::BodyTooLarge => "body_too_large",
            Self::Protocol => "protocol",
        }
    }
}

impl std::fmt::Display for ErrorKind {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Motivo de um arquivo do corpo não poder ser enviado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileErrorReason {
    NotFound,
    PermissionDenied,
    /// Pasta, FIFO, dispositivo ou outro tipo que não é um arquivo regular.
    NotRegularFile,
    /// Encolheu ou cresceu depois de medido.
    SizeChanged,
    Unreadable,
}

/// Falha em um arquivo do corpo, identificando qual. Não contém o conteúdo dele.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{}: {}", self.description(), path.display())]
pub struct FileError {
    path: PathBuf,
    reason: FileErrorReason,
}

impl FileError {
    pub(crate) fn new(path: &Path, reason: FileErrorReason) -> Self {
        Self {
            path: path.to_path_buf(),
            reason,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn reason(&self) -> FileErrorReason {
        self.reason
    }

    fn description(&self) -> &'static str {
        match self.reason {
            FileErrorReason::NotFound => "Arquivo não encontrado",
            FileErrorReason::PermissionDenied => "Sem permissão para ler o arquivo",
            FileErrorReason::NotRegularFile => "O caminho não é um arquivo regular",
            FileErrorReason::SizeChanged => "O arquivo mudou de tamanho durante o envio",
            FileErrorReason::Unreadable => "Não foi possível ler o arquivo",
        }
    }
}

/// Erro seguro para UI e CLI, preservando a categoria da falha sem expor credenciais.
#[derive(Debug, Error)]
#[error("{message}")]
pub struct TransportError {
    kind: ErrorKind,
    message: String,
    file: Option<FileError>,
}

impl TransportError {
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            file: None,
        }
    }

    /// Arquivo do corpo que causou a falha; a categoria é [`ErrorKind::InvalidRequest`].
    pub fn file_error(&self) -> Option<&FileError> {
        self.file.as_ref()
    }

    pub(crate) fn file(error: FileError) -> Self {
        Self {
            file: Some(error.clone()),
            ..Self::new(ErrorKind::InvalidRequest, error.to_string())
        }
    }

    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::InvalidRequest, message)
    }

    pub fn dns(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Dns, message)
    }

    pub fn connect(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Connect, message)
    }

    pub fn proxy(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Proxy, message)
    }

    pub(crate) fn proxy_auth_refused() -> Self {
        Self::proxy("Autenticação recusada pelo proxy HTTP (status 407).")
    }

    pub fn tls(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Tls, message)
    }

    pub fn timeout() -> Self {
        Self::new(
            ErrorKind::Timeout,
            "Tempo limite da requisição excedido antes de concluir a resposta.",
        )
    }

    pub fn cancelled() -> Self {
        Self::new(ErrorKind::Cancelled, "Requisição cancelada pelo usuário.")
    }

    pub fn redirect_limit(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::RedirectLimit, message)
    }

    pub fn body_too_large(max_bytes: usize) -> Self {
        Self::new(
            ErrorKind::BodyTooLarge,
            format!("A resposta ultrapassou o limite configurado de {max_bytes} bytes."),
        )
    }

    pub fn protocol(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Protocol, message)
    }
}

pub(crate) fn classify_client_error(
    error: &hyper_util::client::legacy::Error,
    opened: &OpenedConnection,
    via_http_proxy: bool,
) -> TransportError {
    // A requisição pode falhar só como "conexão encerrada": o motivo fica na conexão.
    let alert = match error.connect_info() {
        Some(connected) => received_alert(connected),
        // A conexão caiu antes de ficar pronta: vale a que a requisição abriu.
        None => opened.received_alert(),
    };
    if let Some(alert) = alert {
        return TransportError::tls(format!("Falha na verificação ou negociação TLS: {alert}"));
    }
    if let Some(classified) = classify_error_chain(error) {
        if via_http_proxy
            && matches!(
                classified.kind(),
                ErrorKind::Connect | ErrorKind::Dns | ErrorKind::Protocol
            )
        {
            return TransportError::proxy("Falha na comunicação com o servidor proxy HTTP.");
        }
        return classified;
    }
    if via_http_proxy {
        return TransportError::proxy("Não foi possível comunicar com o servidor proxy HTTP.");
    }
    if error.is_connect() {
        return TransportError::connect("Não foi possível conectar ao servidor de destino.");
    }
    TransportError::protocol("Falha de protocolo ao enviar a requisição HTTP.")
}

pub(crate) fn classify_hyper_error(error: &hyper::Error) -> TransportError {
    if let Some(classified) = classify_error_chain(error) {
        return classified;
    }
    if error.is_timeout() {
        return TransportError::timeout();
    }
    if error.is_canceled() {
        return TransportError::cancelled();
    }
    TransportError::protocol("Falha de protocolo ao ler a resposta HTTP.")
}

fn classify_error_chain(root: &(dyn StdError + 'static)) -> Option<TransportError> {
    let mut current: Option<&(dyn StdError + 'static)> = Some(root);
    while let Some(err) = current {
        if let Some(proxy_err) = err.downcast_ref::<ProxyConnectError>() {
            return Some(proxy_err.to_transport_error());
        }
        if let Some(tls) = err.downcast_ref::<rustls::Error>() {
            return Some(TransportError::tls(format!(
                "Falha na verificação ou negociação TLS: {tls}"
            )));
        }
        if let Some(io_err) = err.downcast_ref::<io::Error>() {
            if let Some(inner) = io_err.get_ref()
                && let Some(classified) = classify_error_chain(inner)
            {
                return Some(classified);
            }
            if let Some(classified) = classify_io_error(io_err) {
                return Some(classified);
            }
        }
        let text = err.to_string();
        // O `h2` guarda só o texto do erro de E/S, sem o `rustls::Error`; isto cobre o alerta
        // TLS em falhas sem conexão associada (handshake HTTP/2, leitura do corpo).
        if text.contains("received fatal alert:") {
            return Some(TransportError::tls(format!(
                "Falha na verificação ou negociação TLS: {text}"
            )));
        }
        if looks_like_dns_error(&text) {
            return Some(TransportError::dns(
                "Não foi possível resolver o endereço DNS do servidor.",
            ));
        }
        current = err.source();
    }
    None
}

fn classify_io_error(io_err: &io::Error) -> Option<TransportError> {
    if looks_like_dns_error(&io_err.to_string()) {
        return Some(TransportError::dns(
            "Não foi possível resolver o endereço DNS do servidor.",
        ));
    }
    match io_err.kind() {
        io::ErrorKind::TimedOut => Some(TransportError::timeout()),
        io::ErrorKind::ConnectionRefused => Some(TransportError::connect(
            "Conexão recusada pelo servidor de destino.",
        )),
        io::ErrorKind::ConnectionReset
        | io::ErrorKind::ConnectionAborted
        | io::ErrorKind::BrokenPipe
        | io::ErrorKind::UnexpectedEof
        | io::ErrorKind::NotConnected => Some(TransportError::connect(
            "A conexão com o servidor foi encerrada antes de concluir a troca HTTP.",
        )),
        io::ErrorKind::HostUnreachable
        | io::ErrorKind::NetworkUnreachable
        | io::ErrorKind::AddrNotAvailable => Some(TransportError::connect(
            "O servidor ou a rede de destino está inacessível.",
        )),
        _ => None,
    }
}

fn looks_like_dns_error(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("dns error")
        || lower.contains("failed to lookup address")
        || lower.contains("name or service not known")
        || lower.contains("temporary failure in name resolution")
        || lower.contains("nodename nor servname")
        || lower.contains("no address associated with hostname")
        || lower.contains("no such host")
}
