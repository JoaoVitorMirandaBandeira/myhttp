use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use myhttp_core::{PreparedRequest, PreparedUpload};
use myhttp_history::Outcome;
use myhttp_runner::Sender;
use myhttp_transport::{
    CancelHandle, ErrorKind, HttpResponse, HttpRuntime, TransportClient, TransportError,
    TransportOptions,
};

use crate::{
    demo::{Exchange, SendError},
    network::{Network, PersistOnDrop},
    upload::to_upload_body,
};

static RUNTIME: OnceLock<Result<HttpRuntime, TransportError>> = OnceLock::new();

/// Runtime dos envios da janela, também para quem envia sem a tela, como a execução de coleções.
pub(crate) fn runtime() -> Result<&'static HttpRuntime, String> {
    RUNTIME
        .get_or_init(HttpRuntime::new)
        .as_ref()
        .map_err(|error| error.to_string())
}

/// Envio síncrono de uma execução pelo cliente limitado da janela: o mesmo proxy, certificados,
/// cookies e limites do envio normal. Não use de dentro de um runtime assíncrono.
pub(crate) struct WindowSender {
    pub(crate) runtime: &'static HttpRuntime,
    pub(crate) client: TransportClient,
}

impl Sender for WindowSender {
    fn send(
        &self,
        request: &PreparedRequest,
        cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
        self.runtime.send_blocking(&self.client, request, cancel)
    }
}

#[derive(Clone)]
pub(crate) struct Clients {
    /// Com o limite total do transporte.
    pub(crate) limited: TransportClient,
    /// Para arquivo e multipart: só o limite de conexão; o envio pode ser cancelado.
    pub(crate) upload: TransportClient,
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
    network: Arc<Network>,
) -> (Outcome, Result<Exchange, SendError>) {
    let runtime = match RUNTIME.get_or_init(HttpRuntime::new) {
        Ok(runtime) => runtime,
        Err(error) => return failure(error),
    };
    let clients = match network.clients() {
        Ok(clients) => clients,
        Err(error) => {
            let mut shown = transport_error(&error);
            // Aqui, requisição inválida só pode ser o arquivo de rede ilegível.
            if error.kind() == ErrorKind::InvalidRequest {
                shown.title = "Preferências de rede ilegíveis";
            }
            return (Outcome::Failure(error.kind()), Err(shown));
        }
    };
    let _cookies = PersistOnDrop(network);
    send_with(runtime, &clients, request, upload, cancel).await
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
