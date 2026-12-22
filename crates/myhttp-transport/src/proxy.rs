//! Proxy HTTP explícito: forma absoluta para destinos `http` e túnel `CONNECT` para `https`.
//!
//! O `Tunnel` do `hyper-util` não informa o status de um `CONNECT` recusado, por isso o
//! conector é próprio.

use std::error::Error as StdError;
use std::future::Future;
use std::io;
use std::net::Ipv6Addr;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use http::{HeaderValue, Uri};
use hyper_util::client::legacy::connect::{Connected, Connection, HttpConnector};
use hyper_util::rt::TokioIo;
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tower_service::Service;
use url::{Host, Url};

use crate::config::{ProxyAuth, ProxyOptions};
use crate::error::TransportError;

const MAX_CONNECT_RESPONSE_BYTES: usize = 16 * 1024;

type BoxError = Box<dyn StdError + Send + Sync>;

enum BypassRule {
    Host(String),
    DomainSuffix(String),
}

pub(crate) struct CompiledProxy {
    proxy_uri: Uri,
    auth_header: Option<HeaderValue>,
    bypass_rules: Vec<BypassRule>,
}

impl CompiledProxy {
    pub(crate) fn from_options(options: &ProxyOptions) -> Result<Self, TransportError> {
        let invalid_url = || {
            TransportError::invalid_request(
                "Endereço de proxy inválido. Use o formato http://host:porta, sem caminho.",
            )
        };
        let parsed = Url::parse(options.url.trim()).map_err(|_| invalid_url())?;
        if parsed.scheme() != "http" {
            return Err(TransportError::invalid_request(
                "Esquema de proxy não suportado; apenas proxy HTTP explícito (http://host:porta) é aceito.",
            ));
        }
        if !parsed.username().is_empty() || parsed.password().is_some() {
            return Err(TransportError::invalid_request(
                "Não inclua credenciais na URL do proxy; configure a autenticação Basic separadamente.",
            ));
        }
        if parsed.path() != "/" || parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(invalid_url());
        }
        let (Some(host), Some(port)) = (parsed.host_str(), parsed.port_or_known_default()) else {
            return Err(invalid_url());
        };
        let proxy_uri = format!("http://{host}:{port}")
            .parse()
            .map_err(|_| invalid_url())?;

        let auth_header = options
            .auth
            .as_ref()
            .map(encode_basic_proxy_auth)
            .transpose()?;
        let bypass_rules = options
            .no_proxy
            .iter()
            .map(|entry| entry.trim())
            .filter(|entry| !entry.is_empty())
            .map(parse_bypass_rule)
            .collect::<Result<_, _>>()?;

        Ok(Self {
            proxy_uri,
            auth_header,
            bypass_rules,
        })
    }

    pub(crate) fn auth_header(&self) -> Option<&HeaderValue> {
        self.auth_header.as_ref()
    }

    /// Indica se o destino está na lista de exceções.
    ///
    /// A rota (conector) e o envio de `Proxy-Authorization` usam esta mesma função: se
    /// divergissem, a credencial poderia chegar ao destino.
    pub(crate) fn bypasses(&self, uri: &Uri) -> bool {
        let host = uri
            .host()
            .unwrap_or_default()
            .trim_end_matches('.')
            .to_ascii_lowercase();
        self.bypass_rules.iter().any(|rule| match rule {
            BypassRule::Host(exact) => host == *exact,
            BypassRule::DomainSuffix(suffix) => host.ends_with(suffix),
        })
    }
}

fn encode_basic_proxy_auth(auth: &ProxyAuth) -> Result<HeaderValue, TransportError> {
    if auth.username.contains(':') {
        return Err(TransportError::invalid_request(
            "Usuário de autenticação Basic do proxy não pode conter ':'.",
        ));
    }
    let encoded = BASE64_STANDARD.encode(format!("{}:{}", auth.username, auth.password));
    let mut header = HeaderValue::from_str(&format!("Basic {encoded}")).map_err(|_| {
        TransportError::invalid_request("Credencial do proxy contém caracteres inválidos.")
    })?;
    header.set_sensitive(true);
    Ok(header)
}

fn parse_bypass_rule(entry: &str) -> Result<BypassRule, TransportError> {
    let invalid = || {
        TransportError::invalid_request(
            "Exceção de proxy inválida: informe host exato, sufixo de domínio (.exemplo) ou IP, sem esquema, porta ou caminho.",
        )
    };
    let suffix = entry.strip_prefix("*.").or_else(|| entry.strip_prefix('.'));
    let name = suffix.unwrap_or(entry);
    if name.contains('*') {
        return Err(invalid());
    }
    // `Host::parse` normaliza como a URL do destino (caixa, IDN, IP) e recusa porta e caminho.
    let host = if name.parse::<Ipv6Addr>().is_ok() {
        Host::parse(&format!("[{name}]"))
    } else {
        Host::parse(name)
    }
    .map_err(|_| invalid())?;
    let is_domain = matches!(host, Host::Domain(_));
    let host = host.to_string().trim_end_matches('.').to_owned();
    if host.is_empty() || host.starts_with('.') {
        return Err(invalid());
    }
    match suffix {
        None => Ok(BypassRule::Host(host)),
        Some(_) if is_domain => Ok(BypassRule::DomainSuffix(format!(".{host}"))),
        Some(_) => Err(invalid()),
    }
}

#[derive(Debug, Error)]
pub(crate) enum ProxyConnectError {
    #[error("tempo limite excedido ao conectar ao proxy HTTP")]
    TimedOut,
    #[error("não foi possível conectar ao servidor proxy HTTP")]
    Unreachable,
    #[error("autenticação recusada pelo proxy HTTP")]
    AuthRequired,
    #[error("o proxy HTTP recusou o túnel CONNECT (status {0})")]
    ConnectRejected(u16),
    #[error("{0}")]
    Protocol(&'static str),
}

impl ProxyConnectError {
    pub(crate) fn to_transport_error(&self) -> TransportError {
        match self {
            Self::TimedOut => TransportError::timeout(),
            Self::Unreachable => {
                TransportError::proxy("Não foi possível conectar ao servidor proxy HTTP.")
            }
            Self::AuthRequired => TransportError::proxy_auth_refused(),
            Self::ConnectRejected(status) => TransportError::proxy(format!(
                "O proxy HTTP recusou o túnel CONNECT (status {status})."
            )),
            Self::Protocol(message) => TransportError::proxy(*message),
        }
    }

    fn from_connect_error(error: impl StdError + 'static) -> Self {
        let mut current: Option<&(dyn StdError + 'static)> = Some(&error);
        while let Some(err) = current {
            if err
                .downcast_ref::<io::Error>()
                .is_some_and(|io_err| io_err.kind() == io::ErrorKind::TimedOut)
            {
                return Self::TimedOut;
            }
            current = err.source();
        }
        Self::Unreachable
    }
}

#[derive(Clone)]
pub(crate) struct TransportConnector {
    http: HttpConnector,
    proxy: Option<Arc<CompiledProxy>>,
    connect_timeout: Duration,
}

impl TransportConnector {
    pub(crate) fn new(
        http: HttpConnector,
        proxy: Option<Arc<CompiledProxy>>,
        connect_timeout: Duration,
    ) -> Self {
        Self {
            http,
            proxy,
            connect_timeout,
        }
    }
}

impl Service<Uri> for TransportConnector {
    type Response = ProxyStream;
    type Error = BoxError;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.http.poll_ready(cx).map_err(Into::into)
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let mut http = self.http.clone();
        let proxy = self.proxy.clone();
        let connect_timeout = self.connect_timeout;

        Box::pin(async move {
            let Some(proxy) = proxy.filter(|proxy| !proxy.bypasses(&dst)) else {
                return Ok(ProxyStream {
                    inner: http.call(dst).await?,
                    forwarding: false,
                });
            };

            if dst.scheme() != Some(&http::uri::Scheme::HTTPS) {
                let inner = http
                    .call(proxy.proxy_uri.clone())
                    .await
                    .map_err(ProxyConnectError::from_connect_error)?;
                return Ok(ProxyStream {
                    inner,
                    forwarding: true,
                });
            }

            let inner = tokio::time::timeout(
                connect_timeout,
                establish_connect_tunnel(&mut http, &proxy, &dst),
            )
            .await
            .map_err(|_| ProxyConnectError::TimedOut)??;
            Ok(ProxyStream {
                inner,
                forwarding: false,
            })
        })
    }
}

async fn establish_connect_tunnel(
    http: &mut HttpConnector,
    proxy: &CompiledProxy,
    dst: &Uri,
) -> Result<TokioIo<TcpStream>, ProxyConnectError> {
    let host = dst.host().ok_or(ProxyConnectError::Protocol(
        "Destino sem host para túnel CONNECT.",
    ))?;
    let port = dst.port_u16().unwrap_or(443);

    let mut io = http
        .call(proxy.proxy_uri.clone())
        .await
        .map_err(ProxyConnectError::from_connect_error)?;

    let mut request =
        format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n").into_bytes();
    if let Some(auth) = proxy.auth_header() {
        request.extend_from_slice(b"Proxy-Authorization: ");
        request.extend_from_slice(auth.as_bytes());
        request.extend_from_slice(b"\r\n");
    }
    request.extend_from_slice(b"\r\n");
    io.inner_mut()
        .write_all(&request)
        .await
        .map_err(ProxyConnectError::from_connect_error)?;

    let mut response = Vec::with_capacity(512);
    let mut chunk = [0_u8; 1024];
    let header_end = loop {
        if let Some(offset) = response.windows(4).position(|window| window == b"\r\n\r\n") {
            break offset + 4;
        }
        if response.len() >= MAX_CONNECT_RESPONSE_BYTES {
            return Err(ProxyConnectError::Protocol(
                "Cabeçalhos de resposta do proxy excederam o limite no túnel CONNECT.",
            ));
        }
        let read = io
            .inner_mut()
            .read(&mut chunk)
            .await
            .map_err(ProxyConnectError::from_connect_error)?;
        if read == 0 {
            return Err(ProxyConnectError::Protocol(
                "O proxy HTTP encerrou a conexão antes de concluir o túnel CONNECT.",
            ));
        }
        response.extend_from_slice(&chunk[..read]);
    };

    match parse_status_code(&response) {
        // O destino nunca fala antes do ClientHello: bytes extras indicam proxy defeituoso.
        Some(200..=299) if header_end == response.len() => Ok(io),
        Some(407) => Err(ProxyConnectError::AuthRequired),
        Some(status @ 300..=599) => Err(ProxyConnectError::ConnectRejected(status)),
        _ => Err(ProxyConnectError::Protocol(
            "Resposta HTTP inválida recebida do proxy no túnel CONNECT.",
        )),
    }
}

fn parse_status_code(response: &[u8]) -> Option<u16> {
    let line = response.split(|byte| *byte == b'\r').next()?;
    // A descrição do status pode não ser UTF-8; só a versão e o código são lidos.
    let mut parts = line
        .split(u8::is_ascii_whitespace)
        .filter(|part| !part.is_empty());
    if !parts.next()?.starts_with(b"HTTP/1.") {
        return None;
    }
    std::str::from_utf8(parts.next()?).ok()?.parse().ok()
}

pub(crate) struct ProxyStream {
    inner: TokioIo<TcpStream>,
    /// Conexão com o proxy sem túnel: o `hyper` deve enviar a forma absoluta.
    forwarding: bool,
}

impl Connection for ProxyStream {
    fn connected(&self) -> Connected {
        self.inner.connected().proxy(self.forwarding)
    }
}

impl hyper::rt::Read for ProxyStream {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: hyper::rt::ReadBufCursor<'_>,
    ) -> Poll<Result<(), io::Error>> {
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl hyper::rt::Write for ProxyStream {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<Result<usize, io::Error>> {
        Pin::new(&mut self.inner).poll_write(cx, buf)
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Result<(), io::Error>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Result<(), io::Error>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<Result<usize, io::Error>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_proxy_auth_header_sensitive_and_evaluates_bypass_rules() {
        let options = ProxyOptions::new("http://127.0.0.1:3128")
            .with_basic_auth("alice", "s3cr3t-token")
            .with_no_proxy([
                "LocalHost",
                ".interno.corp",
                "*.lab",
                "127.0.0.1",
                "::1",
                "[fe80::1]",
                " ",
            ]);
        let compiled = CompiledProxy::from_options(&options).unwrap();

        let header = compiled.auth_header().expect("cabeçalho presente");
        assert!(header.is_sensitive());

        let bypasses = |url: &str| compiled.bypasses(&url.parse().unwrap());
        assert!(bypasses("http://localhost:8080/a"));
        assert!(bypasses("http://localhost./a"));
        assert!(!bypasses("http://sub.localhost:8080/a"));
        assert!(bypasses("https://api.interno.corp:8443/v1"));
        assert!(!bypasses("https://interno.corp/v1"));
        assert!(!bypasses("https://falsointerno.corp:8443/v1"));
        assert!(bypasses("http://a.lab/"));
        assert!(bypasses("http://127.0.0.1:9000/"));
        assert!(bypasses("http://[::1]:9000/"));
        assert!(bypasses("http://[fe80::1]/"));
        assert!(!bypasses("https://externo.exemplo/"));
    }

    #[test]
    fn reads_status_code_with_non_utf8_reason_phrase() {
        let response = b"HTTP/1.1 407 Autentica\xE7\xE3o\r\n\r\n";
        assert_eq!(parse_status_code(response), Some(407));
    }

    #[test]
    fn rejects_bypass_entries_that_would_never_match() {
        for entry in [
            "*",
            "api.*.corp",
            "localhost:8080",
            "[::1]:8080",
            "http://localhost",
            "host/caminho",
            "usuario@host",
            ".",
            ".127.0.0.1",
        ] {
            let options = ProxyOptions::new("http://127.0.0.1:3128").with_no_proxy([entry]);
            assert!(
                CompiledProxy::from_options(&options).is_err(),
                "entrada aceita: {entry}"
            );
        }
    }
}
