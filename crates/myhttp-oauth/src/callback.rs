//! Servidor de retorno do Authorization Code em `127.0.0.1`.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use myhttp_secrets::{Redactor, SecretValue};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;
use url::form_urlencoded;

use crate::error::{CallbackError, OAuthError, ProviderError};

/// Tempo padrão para o usuário concluir a autorização no navegador.
pub const DEFAULT_CALLBACK_TIMEOUT: Duration = Duration::from_secs(300);
const READ_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_HEAD_BYTES: usize = 16 * 1024;
const MAX_CONNECTIONS: usize = 32;

/// Onde e por quanto tempo esperar o retorno.
#[derive(Debug, Clone)]
pub struct CallbackOptions {
    /// `0` escolhe uma porta livre.
    pub port: u16,
    pub path: String,
    pub timeout: Duration,
}

impl Default for CallbackOptions {
    fn default() -> Self {
        Self {
            port: 0,
            path: "/callback".to_owned(),
            timeout: DEFAULT_CALLBACK_TIMEOUT,
        }
    }
}

impl CallbackOptions {
    /// O caminho precisa começar com `/`, sem query, fragmento ou espaço. Quem salva uma
    /// configuração chama isto também, para recusá-la antes de gravar.
    pub fn validate(&self) -> Result<(), OAuthError> {
        if !self.path.starts_with('/') || self.path.contains(['?', '#', ' ']) {
            return Err(OAuthError::Config(
                "o caminho de retorno precisa começar com `/`, sem query, fragmento ou espaço."
                    .into(),
            ));
        }
        Ok(())
    }
}

/// O que um retorno precisa conferir.
pub(crate) struct Expected {
    pub path: String,
    pub state: SecretValue,
    /// Valores que não podem reaparecer numa mensagem de erro.
    pub secrets: Vec<String>,
}

pub(crate) async fn bind(options: &CallbackOptions) -> Result<(TcpListener, u16), OAuthError> {
    options.validate()?;
    let failed = |_| CallbackError::Bind { port: options.port };
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, options.port))
        .await
        .map_err(failed)?;
    let port = listener.local_addr().map_err(failed)?.port();
    Ok((listener, port))
}

/// Espera o código. O `listener` é consumido: a porta fica livre em qualquer saída.
pub(crate) async fn wait_for_code(
    listener: TcpListener,
    expected: Expected,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<SecretValue, OAuthError> {
    let expected = Arc::new(expected);
    // Conexões em paralelo: navegadores abrem sockets especulativos que não enviam nada.
    let mut connections = JoinSet::new();
    let deadline = tokio::time::sleep(timeout);
    tokio::pin!(deadline);
    let mut unknown_paths = 0;

    loop {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(OAuthError::Cancelled),
            () = &mut deadline => {
                return Err(CallbackError::TimedOut { unknown_paths }.into());
            }
            Some(finished) = connections.join_next() => match finished {
                Ok(Some(Err(CallbackError::UnknownPath))) => unknown_paths += 1,
                Ok(Some(result)) => return Ok(result?),
                _ => {}
            },
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => match accepted {
                Ok((stream, _)) => {
                    connections.spawn(serve(stream, Arc::clone(&expected)));
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
        }
    }
}

/// Atende uma conexão. `None` é uma conexão que não chega a ser um retorno.
async fn serve(
    mut stream: TcpStream,
    expected: Arc<Expected>,
) -> Option<Result<SecretValue, CallbackError>> {
    let head = tokio::time::timeout(READ_TIMEOUT, read_head(&mut stream))
        .await
        .ok()??;
    let mut parts = head.lines().next()?.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    if !version.starts_with("HTTP/1.") || !target.starts_with('/') {
        respond(&mut stream, "400 Bad Request", "Requisição inválida.").await;
        return None;
    }
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    if path != expected.path {
        respond(&mut stream, "404 Not Found", "Página não encontrada.").await;
        return Some(Err(CallbackError::UnknownPath));
    }
    if method != "GET" {
        respond(&mut stream, "405 Method Not Allowed", "Método não aceito.").await;
        return None;
    }
    let result = read_query(query, &expected);
    // As páginas são fixas: nada do que veio na requisição é devolvido.
    match &result {
        Ok(_) => {
            respond(
                &mut stream,
                "200 OK",
                "Autorização recebida. Você já pode voltar ao myhttp.",
            )
            .await;
        }
        Err(_) => {
            respond(
                &mut stream,
                "400 Bad Request",
                "A autorização falhou. Volte ao myhttp para ver o motivo.",
            )
            .await;
        }
    }
    Some(result)
}

fn read_query(query: &str, expected: &Expected) -> Result<SecretValue, CallbackError> {
    let pairs: Vec<_> = form_urlencoded::parse(query.as_bytes()).collect();
    let single = |name: &str| {
        let mut values = pairs.iter().filter(|(key, _)| key == name);
        let first = values.next().map(|(_, value)| value.as_ref());
        match values.next() {
            Some(_) => Err(CallbackError::DuplicateParameter),
            None => Ok(first),
        }
    };
    // O `state` vem primeiro: sem ele, nada mais da requisição é confiável.
    if single("state")? != Some(expected.state.expose()) {
        return Err(CallbackError::StateMismatch);
    }
    let code = single("code")?;
    if let Some(error) = single("error")? {
        let secrets = Redactor::new(
            expected
                .secrets
                .iter()
                .cloned()
                .chain(code.map(str::to_owned)),
        );
        return Err(CallbackError::Provider(ProviderError::sanitized(
            error,
            single("error_description")?,
            &secrets,
        )));
    }
    code.filter(|code| !code.is_empty())
        .map(SecretValue::new)
        .ok_or(CallbackError::MissingCode)
}

async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut chunk = [0_u8; 1024];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await.ok()?;
        if read == 0 || head.len() + read > MAX_HEAD_BYTES {
            return None;
        }
        head.extend_from_slice(&chunk[..read]);
    }
    String::from_utf8(head).ok()
}

async fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let body = format!(
        "<!doctype html><html lang=\"pt-BR\"><meta charset=\"utf-8\"><title>myhttp</title><p>{message}</p></html>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    // O navegador pode ter desistido; o resultado do retorno vale mesmo assim.
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}
