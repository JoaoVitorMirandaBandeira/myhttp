use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use myhttp_core::{PreparedRequest, PreparedUpload};
use myhttp_history::Outcome;
use myhttp_runner::Sender;
use myhttp_transport::{
    CancelHandle, Delivery, ErrorKind, EventStream, HttpResponse, HttpRuntime, SseEvent, StreamEnd,
    TransportClient, TransportError, TransportOptions,
};

use crate::{
    demo::{Exchange, SendError},
    network::{Network, PersistOnDrop},
    upload::to_upload_body,
};

/// O começo de um envio: a resposta pronta, ou um stream cujos eventos já chegam ao callback.
pub(crate) enum Opened {
    Complete(Outcome, Result<Exchange, SendError>),
    Stream(StreamOpen),
}

/// Stream com os cabeçalhos recebidos. Segura as cookies até o fim, como `send`.
pub(crate) struct StreamOpen {
    stream: EventStream,
    cookies: Option<PersistOnDrop>,
}

impl StreamOpen {
    /// Status, cabeçalhos e demais dados da resposta. O corpo fica vazio aqui.
    pub(crate) fn head(&self) -> &HttpResponse {
        &self.stream.head
    }

    /// Aguarda o fim do stream, em qualquer caso: normal, queda ou cancelamento.
    pub(crate) async fn finish(self) -> StreamEnd {
        let Self { stream, cookies } = self;
        let end = stream.finished().await;
        drop(cookies);
        end
    }

    fn keep_cookies(mut self, cookies: PersistOnDrop) -> Self {
        self.cookies = Some(cookies);
        self
    }
}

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

/// Abre o envio. Uma resposta `text/event-stream` com 2xx vira [`Opened::Stream`], e cada evento
/// vai a `on_event` enquanto chega; qualquer outra resposta volta pronta, como em `send`.
pub(crate) async fn open(
    request: PreparedRequest,
    upload: Option<PreparedUpload>,
    cancel: CancelHandle,
    network: Arc<Network>,
    on_event: impl FnMut(SseEvent) + Send + 'static,
) -> Opened {
    let runtime = match RUNTIME.get_or_init(HttpRuntime::new) {
        Ok(runtime) => runtime,
        Err(error) => {
            let (outcome, result) = failure(error);
            return Opened::Complete(outcome, result);
        }
    };
    let clients = match network.clients() {
        Ok(clients) => clients,
        Err(error) => {
            let (outcome, result) = network_failure(&error);
            return Opened::Complete(outcome, result);
        }
    };
    let cookies = PersistOnDrop(network);
    match open_with(runtime, &clients, request, upload, cancel, on_event).await {
        Opened::Stream(stream) => Opened::Stream(stream.keep_cookies(cookies)),
        complete => complete,
    }
}

/// O caminho de `open`, sem a rede do workspace: usado também pelos testes.
pub(crate) async fn open_with(
    runtime: &HttpRuntime,
    clients: &Clients,
    request: PreparedRequest,
    upload: Option<PreparedUpload>,
    cancel: CancelHandle,
    on_event: impl FnMut(SseEvent) + Send + 'static,
) -> Opened {
    // Como em `send_with`: envio com arquivo tem limite de conexão só, e o total não vale.
    let (client, upload) = match upload {
        Some(upload) => (clients.upload.clone(), Some(to_upload_body(upload))),
        None => (clients.limited.clone(), None),
    };
    let delivery = runtime
        .spawn_events(client, request, upload, cancel, on_event)
        .recv_async()
        .await;
    match delivery {
        Ok(Delivery::Complete(response)) => {
            let outcome = Outcome::Response {
                status: response.status,
                version: response.version,
                size: response.body.len() as u64,
            };
            Opened::Complete(outcome, Ok(Exchange::from_http(response)))
        }
        Ok(Delivery::Stream(stream)) => Opened::Stream(StreamOpen {
            stream,
            cookies: None,
        }),
        Err(error) => {
            let (outcome, result) = failure(&error);
            Opened::Complete(outcome, result)
        }
    }
}

/// O resultado para a tela e o desfecho para o histórico, que precisa da categoria da falha.
#[cfg(test)]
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
        Err(error) => return network_failure(&error),
    };
    let _cookies = PersistOnDrop(network);
    send_with(runtime, &clients, request, upload, cancel).await
}

/// Envio comum pelo mesmo caminho de `open`. Os testes de envio não usam `text/event-stream`:
/// se a resposta for um stream, o teste recebe erro em vez de uma resposta montada.
#[cfg(test)]
pub(crate) async fn send_with(
    runtime: &HttpRuntime,
    clients: &Clients,
    request: PreparedRequest,
    upload: Option<PreparedUpload>,
    cancel: CancelHandle,
) -> (Outcome, Result<Exchange, SendError>) {
    match open_with(runtime, clients, request, upload, cancel, |_| {}).await {
        Opened::Complete(outcome, result) => (outcome, result),
        Opened::Stream(stream) => {
            let end = stream.finish().await;
            (
                Outcome::Failure(ErrorKind::Protocol),
                Err(SendError {
                    title: "Stream inesperado",
                    detail: format!(
                        "{} bytes em stream num teste de envio comum",
                        end.received_bytes
                    ),
                }),
            )
        }
    }
}

fn failure(error: &TransportError) -> (Outcome, Result<Exchange, SendError>) {
    (Outcome::Failure(error.kind()), Err(transport_error(error)))
}

/// Falha ao ler as preferências de rede.
fn network_failure(error: &TransportError) -> (Outcome, Result<Exchange, SendError>) {
    let mut shown = transport_error(error);
    // Aqui, requisição inválida só pode ser o arquivo de rede ilegível.
    if error.kind() == ErrorKind::InvalidRequest {
        shown.title = "Preferências de rede ilegíveis";
    }
    (Outcome::Failure(error.kind()), Err(shown))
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event_log::EventLog;
    use crate::response_stream::recorder;
    use std::{
        future::Future,
        io::{Read, Write},
        net::TcpListener,
        sync::{Mutex, mpsc},
        task::{Context, Poll, Wake, Waker},
        thread,
    };

    fn block_on<F: Future>(future: F) -> F::Output {
        struct ThreadWake(thread::Thread);
        impl Wake for ThreadWake {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
        let mut future = std::pin::pin!(future);
        let mut context = Context::from_waker(&waker);
        loop {
            match future.as_mut().poll(&mut context) {
                Poll::Ready(output) => return output,
                Poll::Pending => thread::park(),
            }
        }
    }

    /// Servidor cru em loopback: responde `text/event-stream` em partes, com pausas, e depois
    /// encerra a resposta ou fica em silêncio com a conexão aberta.
    fn serve(chunks: Vec<(u64, &'static str)>, finish: bool) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("porta de teste");
        let address = listener.local_addr().expect("endereço de teste");
        thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut request = [0_u8; 4096];
            let _ = stream.read(&mut request);
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\
                        Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            for (pause, text) in chunks {
                thread::sleep(Duration::from_millis(pause));
                let frame = format!("{:x}\r\n{text}\r\n", text.len());
                if stream.write_all(frame.as_bytes()).is_err() {
                    return;
                }
            }
            if finish {
                let _ = stream.write_all(b"0\r\n\r\n");
            } else {
                thread::sleep(Duration::from_secs(30));
            }
        });
        format!("http://{address}/")
    }

    fn get(url: &str) -> PreparedRequest {
        PreparedRequest {
            method: http::Method::GET,
            url: url.parse().expect("URL de teste"),
            headers: Vec::new(),
            body: None,
        }
    }

    fn stream_of(opened: Opened) -> StreamOpen {
        match opened {
            Opened::Stream(stream) => stream,
            Opened::Complete(..) => panic!("resposta deveria ser stream"),
        }
    }

    #[test]
    fn eventos_entram_no_registro_e_o_fim_normal_guarda_o_texto_recebido() {
        let url = serve(
            vec![(0, "data: um\n\n"), (50, "event: dois\nid: 2\ndata: 2\n\n")],
            true,
        );
        let runtime = HttpRuntime::new().expect("runtime de teste");
        let clients = Clients::new(TransportOptions::default()).expect("clientes de teste");
        let log = Arc::new(Mutex::new(EventLog::default()));
        let opened = block_on(open_with(
            &runtime,
            &clients,
            get(&url),
            None,
            CancelHandle::new(),
            recorder(Arc::clone(&log)),
        ));
        let end = block_on(stream_of(opened).finish());
        assert!(end.error.is_none(), "fim normal: {:?}", end.error);
        assert_eq!(end.rest, "");
        let log = log.lock().expect("registro");
        assert_eq!(log.received(), 2);
        assert_eq!(log.dropped(), 0);
        assert_eq!(
            log.received_text(),
            "data: um\n\nevent: dois\nid: 2\ndata: 2\n\n"
        );
    }

    #[test]
    fn cancelar_no_meio_mantem_o_que_chegou_com_o_motivo() {
        let url = serve(vec![(0, "data: primeiro\n\n")], false);
        let runtime = HttpRuntime::new().expect("runtime de teste");
        let clients = Clients::new(TransportOptions::default()).expect("clientes de teste");
        let log = Arc::new(Mutex::new(EventLog::default()));
        let cancel = CancelHandle::new();
        let opened = block_on(open_with(
            &runtime,
            &clients,
            get(&url),
            None,
            cancel.clone(),
            recorder(Arc::clone(&log)),
        ));
        let stream = stream_of(opened);
        let (sent, waiting) = mpsc::channel::<()>();
        let watched = Arc::clone(&log);
        thread::spawn(move || {
            for _ in 0..500 {
                if log_len(&watched) == 1 {
                    let _ = sent.send(());
                    return;
                }
                thread::sleep(Duration::from_millis(10));
            }
        });
        waiting
            .recv_timeout(Duration::from_secs(5))
            .expect("o evento deveria chegar");
        cancel.cancel();
        let end = block_on(stream.finish());
        let error = end.error.expect("cancelado deve dizer o motivo");
        assert_eq!(error.kind(), ErrorKind::Cancelled);
        assert_eq!(log_text(&log), "data: primeiro\n\n");
    }

    fn log_len(log: &Mutex<EventLog>) -> usize {
        log.lock().map_or(0, |log| log.retained_count())
    }

    fn log_text(log: &Mutex<EventLog>) -> String {
        log.lock()
            .map(|log| log.received_text())
            .unwrap_or_default()
    }
}
