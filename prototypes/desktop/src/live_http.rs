use std::{sync::OnceLock, time::Duration};

use myhttp_core::{PreparedRequest, PreparedUpload};
use myhttp_history::Outcome;
use myhttp_transport::{
    CancelHandle, ErrorKind, HttpRuntime, TransportClient, TransportError, TransportOptions,
};

use crate::{
    demo::{Exchange, SendError},
    upload::to_upload_body,
};

static HTTP: OnceLock<Result<(HttpRuntime, Clients), TransportError>> = OnceLock::new();

pub(crate) struct Clients {
    /// Com o limite total do transporte.
    limited: TransportClient,
    /// Para arquivo e multipart: só o limite de conexão; o envio pode ser cancelado.
    upload: TransportClient,
}

impl Clients {
    pub(crate) fn new(options: TransportOptions) -> Result<Self, TransportError> {
        Ok(Self {
            upload: TransportClient::new(TransportOptions {
                timeout: Duration::MAX,
                ..options.clone()
            })?,
            limited: TransportClient::new(options)?,
        })
    }
}

/// O resultado para a tela e o desfecho para o histórico, que precisa da categoria da falha.
pub async fn send(
    request: PreparedRequest,
    upload: Option<PreparedUpload>,
    cancel: CancelHandle,
) -> (Outcome, Result<Exchange, SendError>) {
    let http = HTTP
        .get_or_init(|| {
            Ok((
                HttpRuntime::new()?,
                Clients::new(TransportOptions::default())?,
            ))
        })
        .as_ref();
    match http {
        Ok((runtime, clients)) => send_with(runtime, clients, request, upload, cancel).await,
        Err(error) => failure(error),
    }
}

pub(crate) async fn send_with(
    runtime: &HttpRuntime,
    clients: &Clients,
    request: PreparedRequest,
    upload: Option<PreparedUpload>,
    cancel: CancelHandle,
) -> (Outcome, Result<Exchange, SendError>) {
    let in_flight = match upload.map(to_upload_body) {
        Some(upload_body) => {
            runtime.spawn_send_upload(clients.upload.clone(), request, upload_body, cancel)
        }
        None => runtime.spawn_send(clients.limited.clone(), request, cancel),
    };
    let response = in_flight.recv_async().await;
    match response {
        Ok(response) => {
            let outcome = Outcome::Response {
                status: response.status,
                version: response.version,
                size: response.body.len() as u64,
            };
            (outcome, Ok(Exchange::from_http(response)))
        }
        Err(error) => failure(&error),
    }
}

fn failure(error: &TransportError) -> (Outcome, Result<Exchange, SendError>) {
    (Outcome::Failure(error.kind()), Err(transport_error(error)))
}

fn transport_error(error: &TransportError) -> SendError {
    let title = match error.kind() {
        ErrorKind::InvalidRequest => "Requisição inválida",
        ErrorKind::Dns => "Falha de DNS",
        ErrorKind::Connect => "Falha de conexão",
        ErrorKind::Proxy => "Falha de proxy",
        ErrorKind::Tls => "Falha de TLS",
        ErrorKind::Timeout => "Tempo limite excedido",
        ErrorKind::Cancelled => "Envio cancelado",
        ErrorKind::RedirectLimit => "Limite de redirecionamentos",
        ErrorKind::BodyTooLarge => "Resposta muito grande",
        ErrorKind::Protocol => "Falha de protocolo",
    };
    SendError {
        title,
        detail: error.to_string(),
    }
}
