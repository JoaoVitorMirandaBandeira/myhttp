use std::sync::OnceLock;

use myhttp_core::{PreparedRequest, PreparedUpload};
use myhttp_transport::{
    CancelHandle, ErrorKind, HttpRuntime, TransportClient, TransportError, TransportOptions,
};

use crate::{
    demo::{Exchange, SendError},
    upload::to_upload_body,
};

static HTTP: OnceLock<Result<(HttpRuntime, TransportClient), TransportError>> = OnceLock::new();

pub async fn send(
    request: PreparedRequest,
    upload: Option<PreparedUpload>,
    cancel: CancelHandle,
) -> Result<Exchange, SendError> {
    let (runtime, client) = HTTP
        .get_or_init(|| {
            Ok((
                HttpRuntime::new()?,
                TransportClient::new(TransportOptions::default())?,
            ))
        })
        .as_ref()
        .map_err(transport_error)?;
    let in_flight = match upload.map(to_upload_body) {
        Some(upload_body) => {
            runtime.spawn_send_upload(client.clone(), request, upload_body, cancel)
        }
        None => runtime.spawn_send(client.clone(), request, cancel),
    };
    in_flight
        .recv_async()
        .await
        .map(Exchange::from_http)
        .map_err(|error| transport_error(&error))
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
