//! Preserva o alerta TLS do servidor quando a escrita falha antes de ele ser lido.
//!
//! No TLS 1.3 o certificado de cliente só é avaliado depois de o cliente concluir o handshake.
//! Um servidor que o recusa envia o alerta e fecha; se a escrita da requisição falhar primeiro
//! (*reset* ou *broken pipe*), o motivo se perderia e a falha pareceria de conexão.
//!
//! Se a conexão cair antes de o `hyper` considerá-la pronta (visto no HTTP/2), o erro da
//! requisição não a referencia; por isso a requisição também guarda a conexão que abriu.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::task::{Context, Poll};

use http::Uri;
use hyper::rt::{Read, ReadBuf, ReadBufCursor, Write};
use hyper_util::client::legacy::connect::{Connected, Connection};
use tower_service::Service;

/// Erro TLS lido em uma conexão, consultável por quem só recebeu o erro da requisição.
type TlsAlert = Arc<OnceLock<String>>;

pub(crate) fn received_alert(connected: &Connected) -> Option<String> {
    let mut extras = http::Extensions::new();
    connected.get_extras(&mut extras);
    extras.get::<TlsAlert>()?.get().cloned()
}

tokio::task_local! {
    static OPENED: OpenedConnection;
}

/// Conexão mais recente aberta por uma requisição.
#[derive(Clone, Default)]
pub(crate) struct OpenedConnection(Arc<Mutex<TlsAlert>>);

impl OpenedConnection {
    /// Executa `request` registrando a conexão que ela abrir.
    pub(crate) fn watch<F: Future>(&self, request: F) -> impl Future<Output = F::Output> {
        OPENED.scope(self.clone(), request)
    }

    pub(crate) fn received_alert(&self) -> Option<String> {
        let alert = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        alert.get().cloned()
    }

    fn replace(&self, alert: TlsAlert) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = alert;
    }
}

/// Conector que envolve os fluxos produzidos pelo conector TLS.
#[derive(Clone)]
pub(crate) struct AlertConnector<C>(pub(crate) C);

impl<C> Service<Uri> for AlertConnector<C>
where
    C: Service<Uri>,
    C::Future: Send + 'static,
{
    type Response = AlertStream<C::Response>;
    type Error = C::Error;
    type Future = Pin<Box<dyn Future<Output = Result<Self::Response, Self::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Self::Error>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, dst: Uri) -> Self::Future {
        let alert = TlsAlert::default();
        // O `hyper-util` chama o conector de dentro do futuro da requisição.
        let _ = OPENED.try_with(|opened| opened.replace(Arc::clone(&alert)));
        let connecting = self.0.call(dst);
        Box::pin(async move {
            connecting.await.map(|inner| AlertStream {
                inner,
                write_error: None,
                alert,
            })
        })
    }
}

pub(crate) struct AlertStream<S> {
    inner: S,
    /// Erro de escrita retido até a leitura mostrar se há um alerta pendente.
    write_error: Option<io::Error>,
    alert: TlsAlert,
}

fn is_tls_error(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.is::<rustls::Error>())
}

impl<S: Read + Unpin> AlertStream<S> {
    fn write_or_alert<T>(
        &mut self,
        cx: &mut Context<'_>,
        write: impl FnOnce(Pin<&mut S>, &mut Context<'_>) -> Poll<io::Result<T>>,
    ) -> Poll<io::Result<T>> {
        let error = match self.write_error.take() {
            Some(error) => error,
            None => match write(Pin::new(&mut self.inner), cx) {
                // Só quando o outro lado fechou: aí a leitura certamente se resolve.
                Poll::Ready(Err(error))
                    if matches!(
                        error.kind(),
                        io::ErrorKind::BrokenPipe
                            | io::ErrorKind::ConnectionReset
                            | io::ErrorKind::ConnectionAborted
                    ) =>
                {
                    error
                }
                other => return other,
            },
        };
        let mut bytes = [0_u8; 1024];
        let mut buffer = ReadBuf::new(&mut bytes);
        match Pin::new(&mut *self).poll_read(cx, buffer.unfilled()) {
            Poll::Pending => {
                self.write_error = Some(error);
                Poll::Pending
            }
            Poll::Ready(Err(alert)) if is_tls_error(&alert) => Poll::Ready(Err(alert)),
            Poll::Ready(_) => Poll::Ready(Err(error)),
        }
    }
}

impl<S: Connection> Connection for AlertStream<S> {
    fn connected(&self) -> Connected {
        self.inner.connected().extra(Arc::clone(&self.alert))
    }
}

impl<S: Read + Unpin> Read for AlertStream<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: ReadBufCursor<'_>,
    ) -> Poll<io::Result<()>> {
        let read = Pin::new(&mut self.inner).poll_read(cx, buf);
        if let Poll::Ready(Err(error)) = &read
            && is_tls_error(error)
        {
            let _ = self.alert.set(error.to_string());
        }
        read
    }
}

impl<S: Read + Write + Unpin> Write for AlertStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        self.write_or_alert(cx, |inner, cx| inner.poll_write(cx, buf))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.write_or_alert(cx, |inner, cx| inner.poll_flush(cx))
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }

    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }

    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        self.write_or_alert(cx, |inner, cx| inner.poll_write_vectored(cx, bufs))
    }
}
