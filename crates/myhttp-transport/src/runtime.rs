use myhttp_core::PreparedRequest;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::oneshot;

use crate::client::TransportClient;
use crate::config::CancelHandle;
use crate::error::TransportError;
use crate::response::{Delivery, HttpResponse};
use crate::sse::SseEvent;
use crate::upload::UploadBody;

/// Runtime compartilhado para executar envios HTTP fora da thread da interface.
pub struct HttpRuntime {
    runtime: Runtime,
}

/// Alça não bloqueante para acompanhar ou cancelar uma requisição disparada em segundo plano.
pub struct InFlightRequest {
    cancel: CancelHandle,
    receiver: oneshot::Receiver<Result<HttpResponse, TransportError>>,
    finished: bool,
}

/// Alça para um envio que pode virar stream de eventos. Os eventos vão ao callback enquanto
/// chegam; esta alça só entrega a resposta inicial, com o stream se for o caso.
pub struct InFlightDelivery {
    receiver: oneshot::Receiver<Result<Delivery, TransportError>>,
}

impl InFlightDelivery {
    /// Aguarda os cabeçalhos (ou a resposta comum). Se for stream, o fim vem por
    /// [`crate::EventStream::finished`].
    pub async fn recv_async(self) -> Result<Delivery, TransportError> {
        self.receiver.await.unwrap_or_else(|_| {
            Err(TransportError::protocol(
                "A tarefa de envio foi encerrada antes de produzir resposta.",
            ))
        })
    }
}

impl HttpRuntime {
    pub fn new() -> Result<Self, TransportError> {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("myhttp-http")
            .enable_all()
            .build()
            .map_err(|_| {
                TransportError::protocol("Não foi possível inicializar o runtime de rede.")
            })?;
        Ok(Self { runtime })
    }

    /// Agenda no runtime de rede uma tarefa que precisa de Tokio. O canal devolvido pode ser
    /// aguardado de qualquer executor.
    pub fn spawn<T: Send + 'static>(
        &self,
        task: impl Future<Output = T> + Send + 'static,
    ) -> oneshot::Receiver<T> {
        let (sender, receiver) = oneshot::channel();
        self.runtime.spawn(async move {
            let _ = sender.send(task.await);
        });
        receiver
    }

    /// Agenda o envio em segundo plano e retorna imediatamente sem bloquear o chamador.
    pub fn spawn_send(
        &self,
        client: TransportClient,
        request: PreparedRequest,
        cancel: CancelHandle,
    ) -> InFlightRequest {
        let (sender, receiver) = oneshot::channel();
        let cancel_clone = cancel.clone();
        self.runtime.spawn(async move {
            let result = client.send(&request, cancel_clone).await;
            let _ = sender.send(result);
        });
        InFlightRequest {
            cancel,
            receiver,
            finished: false,
        }
    }

    /// Como [`Self::spawn_send`], para corpo lido de arquivos.
    pub fn spawn_send_upload(
        &self,
        client: TransportClient,
        request: PreparedRequest,
        upload: UploadBody,
        cancel: CancelHandle,
    ) -> InFlightRequest {
        let (sender, receiver) = oneshot::channel();
        let cancel_clone = cancel.clone();
        self.runtime.spawn(async move {
            let result = client.send_upload(&request, &upload, cancel_clone).await;
            let _ = sender.send(result);
        });
        InFlightRequest {
            cancel,
            receiver,
            finished: false,
        }
    }

    /// Como [`Self::spawn_send`], mas `on_event` recebe cada evento de um stream `text/event-stream`
    /// enquanto ele chega. Para qualquer outra resposta, o resultado é o de `spawn_send`.
    pub fn spawn_events(
        &self,
        client: TransportClient,
        request: PreparedRequest,
        upload: Option<UploadBody>,
        cancel: CancelHandle,
        on_event: impl FnMut(SseEvent) + Send + 'static,
    ) -> InFlightDelivery {
        let (sender, receiver) = oneshot::channel();
        self.runtime.spawn(async move {
            let result = match upload {
                Some(upload) => {
                    client
                        .send_upload_events(&request, &upload, cancel, on_event)
                        .await
                }
                None => client.send_events(&request, cancel, on_event).await,
            };
            let _ = sender.send(result);
        });
        InFlightDelivery { receiver }
    }

    /// Como [`Self::send_blocking`], para corpo lido de arquivos.
    pub fn send_upload_blocking(
        &self,
        client: &TransportClient,
        request: &PreparedRequest,
        upload: &UploadBody,
        cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
        self.runtime
            .block_on(client.send_upload(request, upload, cancel))
    }

    /// Executa o envio de forma síncrona até a conclusão (uso em CLI e testes).
    pub fn send_blocking(
        &self,
        client: &TransportClient,
        request: &PreparedRequest,
        cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
        self.runtime.block_on(client.send(request, cancel))
    }
}

impl InFlightRequest {
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    pub fn is_finished(&self) -> bool {
        self.finished || !self.receiver.is_empty()
    }

    pub fn try_recv(&mut self) -> Option<Result<HttpResponse, TransportError>> {
        if self.finished {
            return None;
        }
        match self.receiver.try_recv() {
            Ok(result) => {
                self.finished = true;
                Some(result)
            }
            Err(oneshot::error::TryRecvError::Empty) => None,
            Err(oneshot::error::TryRecvError::Closed) => {
                self.finished = true;
                Some(Err(TransportError::protocol(
                    "A tarefa de envio foi encerrada antes de produzir resposta.",
                )))
            }
        }
    }

    pub fn recv(self) -> Result<HttpResponse, TransportError> {
        self.receiver.blocking_recv().unwrap_or_else(|_| {
            Err(TransportError::protocol(
                "A tarefa de envio foi encerrada antes de produzir resposta.",
            ))
        })
    }

    /// Aguarda a resposta sem bloquear o executor do chamador.
    pub async fn recv_async(self) -> Result<HttpResponse, TransportError> {
        self.receiver.await.unwrap_or_else(|_| {
            Err(TransportError::protocol(
                "A tarefa de envio foi encerrada antes de produzir resposta.",
            ))
        })
    }
}
