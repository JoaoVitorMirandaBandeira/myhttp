use std::sync::{Arc, OnceLock};

use myhttp_core::PreparedRequest;
use myhttp_transport::{CancelHandle, ErrorKind, HttpRuntime, TransportError};

use crate::{
    demo::{Exchange, SendError},
    network::{Network, PersistOnDrop},
};

static RUNTIME: OnceLock<Result<HttpRuntime, TransportError>> = OnceLock::new();

pub async fn send(
    request: PreparedRequest,
    cancel: CancelHandle,
    network: Arc<Network>,
) -> Result<Exchange, SendError> {
    let runtime = RUNTIME
        .get_or_init(HttpRuntime::new)
        .as_ref()
        .map_err(transport_error)?;
    let client = network.client().map_err(|error| {
        let mut shown = transport_error(&error);
        // Aqui, requisição inválida só pode ser o arquivo de rede ilegível.
        if error.kind() == ErrorKind::InvalidRequest {
            shown.title = "Preferências de rede ilegíveis";
        }
        shown
    })?;
    let _cookies = PersistOnDrop(network);
    runtime
        .spawn_send(client, request, cancel)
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
