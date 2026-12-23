use std::sync::Arc;
use std::time::Instant;

use http::{HeaderName, HeaderValue, Method};
use http_body_util::BodyExt;
use hyper::body::Incoming;
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use myhttp_core::PreparedRequest;
use rustls::RootCertStore;
use rustls::crypto::SecureRandom;
use rustls::server::ParsedCertificate;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::sync::oneshot;
use url::Url;

use crate::alert::{AlertConnector, OpenedConnection};
use crate::config::{CancelHandle, RedirectPolicy, TlsOptions, TransportOptions};
use crate::error::{TransportError, classify_client_error, classify_hyper_error};
use crate::proxy::{CompiledProxy, TransportConnector};
use crate::response::{
    Delivery, EventStream, HttpResponse, HttpVersion, RedirectHop, ResponseTiming, StreamEnd,
};
use crate::sse::{SseEvent, SseParser};
use crate::upload::{self, RequestBody, UploadBody, UploadFailure, UploadGuard};

type HyperClient = Client<AlertConnector<HttpsConnector<TransportConnector>>, RequestBody>;

/// Quem recebe cada evento de um stream, na ordem em que chegam.
pub(crate) type EventSink = Box<dyn FnMut(SseEvent) + Send>;

/// Resposta com cabeçalhos recebidos, cujo corpo `text/event-stream` ainda será lido.
pub(crate) struct StreamStep {
    head: HttpResponse,
    body: Incoming,
    failure: UploadFailure,
    /// Mantém os arquivos do envio abertos enquanto o corpo ainda é lido.
    guard: Option<UploadGuard>,
    events: EventSink,
    started: Instant,
}

/// Resultado de um salto até o corpo: resposta comum já lida, ou stream a ser lido.
enum Step {
    Complete(HttpResponse),
    Stream(StreamStep),
}

/// Cliente HTTP/HTTPS reutilizável apoiado por `hyper` + `rustls`.
#[derive(Clone)]
pub struct TransportClient {
    client: HyperClient,
    proxy: Option<Arc<CompiledProxy>>,
    options: TransportOptions,
    /// Gerador do mesmo provedor criptográfico do TLS, para o delimitador multipart.
    random: &'static dyn SecureRandom,
}

impl TransportClient {
    /// Constrói um cliente HTTP verificando certificados TLS por padrão.
    pub fn new(options: TransportOptions) -> Result<Self, TransportError> {
        let tls_config = build_tls_config(&options.tls)?;
        let proxy = match &options.proxy {
            Some(proxy_options) => Some(Arc::new(CompiledProxy::from_options(proxy_options)?)),
            None => None,
        };

        let mut http = HttpConnector::new();
        http.enforce_http(false);
        http.set_connect_timeout(Some(options.connect_timeout));

        let connector = TransportConnector::new(http, proxy.clone(), options.connect_timeout);

        let random = tls_config.crypto_provider().secure_random;
        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls_config)
            .https_or_http()
            .enable_http1()
            .enable_http2()
            .wrap_connector(connector);

        let client =
            Client::builder(TokioExecutor::new()).build::<_, RequestBody>(AlertConnector(https));
        Ok(Self {
            client,
            proxy,
            options,
            random,
        })
    }

    pub fn options(&self) -> &TransportOptions {
        &self.options
    }

    /// Executa uma requisição preparada de forma assíncrona, respeitando timeout, cancelamento e limite de corpo.
    pub async fn send(
        &self,
        request: &PreparedRequest,
        cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
        self.exchange(request, None, cancel, None)
            .await?
            .into_response()
    }

    /// Como [`Self::send`], com o corpo lido de arquivos durante o envio.
    ///
    /// `request.body` deve ser `None`. `Content-Length` e, no multipart, `Content-Type` são
    /// gerados e substituem os informados. `HEAD` é recusado.
    pub async fn send_upload(
        &self,
        request: &PreparedRequest,
        upload: &UploadBody,
        cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
        check_upload_request(request)?;
        self.exchange(request, Some(upload), cancel, None)
            .await?
            .into_response()
    }

    /// Como [`Self::send`], mas entrega cada evento a `on_event` à medida que chega quando a
    /// resposta é `text/event-stream` com 2xx.
    ///
    /// Nesse caso, o limite total de tempo só vale até os cabeçalhos; o de conexão continua
    /// valendo, e o corpo pode durar o quanto o servidor quiser até o cancelamento. Qualquer
    /// outra resposta volta como [`Delivery::Complete`], igual a `send`.
    pub async fn send_events(
        &self,
        request: &PreparedRequest,
        cancel: CancelHandle,
        on_event: impl FnMut(SseEvent) + Send + 'static,
    ) -> Result<Delivery, TransportError> {
        self.exchange(request, None, cancel, Some(Box::new(on_event)))
            .await
    }

    /// Como [`Self::send_events`], com o corpo lido de arquivos, como [`Self::send_upload`].
    pub async fn send_upload_events(
        &self,
        request: &PreparedRequest,
        upload: &UploadBody,
        cancel: CancelHandle,
        on_event: impl FnMut(SseEvent) + Send + 'static,
    ) -> Result<Delivery, TransportError> {
        check_upload_request(request)?;
        self.exchange(request, Some(upload), cancel, Some(Box::new(on_event)))
            .await
    }

    async fn exchange(
        &self,
        request: &PreparedRequest,
        upload: Option<&UploadBody>,
        cancel: CancelHandle,
        events: Option<EventSink>,
    ) -> Result<Delivery, TransportError> {
        if cancel.is_cancelled() {
            return Err(TransportError::cancelled());
        }

        // O limite total cobre os cabeçalhos e, na resposta comum, o corpo. O stream sai do
        // `timeout` logo depois dos cabeçalhos, e o corpo dele é lido fora dele.
        let exchange = self.send_with_redirects(request, upload, &cancel, events);
        let step = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(TransportError::cancelled()),
            timed = tokio::time::timeout(self.options.timeout, exchange) => match timed {
                Ok(result) => result,
                Err(_) => Err(TransportError::timeout()),
            }
        }?;
        match step {
            Step::Complete(response) => Ok(Delivery::Complete(response)),
            Step::Stream(stream) => Ok(start_stream(stream, &cancel)),
        }
    }

    async fn send_with_redirects(
        &self,
        initial: &PreparedRequest,
        mut upload: Option<&UploadBody>,
        cancel: &CancelHandle,
        mut events: Option<EventSink>,
    ) -> Result<Step, TransportError> {
        let started = Instant::now();
        let mut method = initial.method.clone();
        let mut current_url = initial.url.clone();
        let mut headers = initial.headers.clone();
        let mut body = initial.body.clone();
        let mut redirects = Vec::new();

        loop {
            if !matches!(current_url.scheme(), "http" | "https") || !current_url.has_host() {
                return Err(TransportError::invalid_request(
                    "Use uma URL HTTP ou HTTPS válida.",
                ));
            }

            // Os cookies do jar valem só para este salto e não entram em `headers`.
            let jar = self
                .options
                .cookie_jar
                .as_ref()
                .filter(|_| host_header_matches(&headers, &current_url));
            let mut hop_headers = jar.filter(|jar| jar.is_enabled()).map(|jar| {
                let mut hop_headers = headers.clone();
                jar.apply(&current_url, &mut hop_headers);
                hop_headers
            });

            // Os arquivos são reabertos a cada salto. A guarda vale até o fim dele e abandona o
            // que não tiver sido enviado, inclusive em cancelamento e tempo limite.
            let (payload, failure, upload_guard) = match upload {
                Some(upload) => {
                    let opened = upload::open(upload, self.random).await?;
                    opened.apply_headers(hop_headers.get_or_insert_with(|| headers.clone()));
                    (Some(opened.body), opened.failure, Some(opened.guard))
                }
                None => (
                    body.as_deref().map(RequestBody::from_bytes),
                    UploadFailure::default(),
                    None,
                ),
            };

            let (hyper_req, via_http_proxy) = build_hyper_request(
                &method,
                &current_url,
                hop_headers.as_deref().unwrap_or(&headers),
                payload,
                self.proxy.as_deref(),
            )?;
            let opened = OpenedConnection::default();
            let response = tokio::select! {
                biased;
                error = failure.wait() => return Err(error),
                response = opened.watch(self.client.request(hyper_req)) => response.map_err(|err| {
                    failure
                        .error()
                        .unwrap_or_else(|| classify_client_error(&err, &opened, via_http_proxy))
                })?,
            };

            let status = response.status().as_u16();
            if via_http_proxy && status == 407 {
                return Err(TransportError::proxy_auth_refused());
            }
            if let Some(jar) = jar {
                jar.store_response(&current_url, response.headers());
            }

            let drops_body =
                status == 303 || (matches!(status, 301 | 302) && method == Method::POST);
            if let RedirectPolicy::Follow { max_redirects } = self.options.redirect_policy
                && is_redirect_status(status)
                && let Some(location) = first_header_str(response.headers(), "location")
                // Outra origem não recebe o certificado de cliente (mTLS) nem os arquivos.
                && !((self.options.tls.client_identity.is_some()
                    || (upload.is_some() && !drops_body))
                    && current_url
                        .join(location)
                        .is_ok_and(|next| !same_origin(&current_url, &next)))
            {
                if redirects.len() >= max_redirects {
                    return Err(TransportError::redirect_limit(format!(
                        "Limite de {max_redirects} redirecionamento(s) excedido."
                    )));
                }
                let next_url = current_url.join(location).map_err(|_| {
                    TransportError::protocol("Cabeçalho Location inválido no redirecionamento.")
                })?;
                if !matches!(next_url.scheme(), "http" | "https") || !next_url.has_host() {
                    return Err(TransportError::redirect_limit(
                        "Redirecionamento para esquema ou destino não suportado.",
                    ));
                }

                redirects.push(RedirectHop {
                    status,
                    location: location.to_string(),
                    target_url: next_url.to_string(),
                });

                if !same_origin(&current_url, &next_url) {
                    strip_sensitive_headers(&mut headers);
                }
                if drops_body {
                    method = Method::GET;
                    body = None;
                    strip_payload_headers(&mut headers);
                    if upload.take().is_some() {
                        headers.retain(|(name, _)| name != http::header::TRANSFER_ENCODING);
                    }
                }

                current_url = next_url;
                drop(response);
                continue;
            }

            let ttfb = started.elapsed();
            let reason = response
                .status()
                .canonical_reason()
                .map(ToString::to_string);
            let version = HttpVersion::from(response.version());
            let response_headers = collect_headers(response.headers());
            let content_type = first_header_str(response.headers(), "content-type")
                .map(ToString::to_string)
                .filter(|value| !value.is_empty());

            // Só o stream de eventos sai daqui sem ler o corpo: resposta 2xx `text/event-stream`
            // para quem pediu eventos. Os demais casos seguem como antes.
            let streamable = method != Method::HEAD
                && (200..300).contains(&status)
                && is_event_stream(content_type.as_deref());
            if streamable && let Some(events) = events.take() {
                let head = HttpResponse {
                    status,
                    reason,
                    version,
                    final_url: current_url,
                    redirects,
                    headers: response_headers,
                    body: Vec::new(),
                    content_type,
                    timing: ResponseTiming { ttfb, total: ttfb },
                };
                return Ok(Step::Stream(StreamStep {
                    head,
                    body: response.into_body(),
                    failure,
                    guard: upload_guard,
                    events,
                    started,
                }));
            }

            let response_body = if method == Method::HEAD {
                Vec::new()
            } else {
                tokio::select! {
                    biased;
                    error = failure.wait() => return Err(error),
                    read = read_limited_body(response, self.options.max_body_bytes, cancel) => {
                        read.map_err(|err| failure.error().unwrap_or(err))?
                    }
                }
            };
            // O servidor pode responder antes de o corpo falhar.
            if let Some(error) = failure.error() {
                return Err(error);
            }

            let total = started.elapsed();
            return Ok(Step::Complete(HttpResponse {
                status,
                reason,
                version,
                final_url: current_url,
                redirects,
                headers: response_headers,
                body: response_body,
                content_type,
                timing: ResponseTiming { ttfb, total },
            }));
        }
    }
}

/// Confere o que `send_upload` e `send_upload_events` exigem antes de abrir qualquer arquivo.
fn check_upload_request(request: &PreparedRequest) -> Result<(), TransportError> {
    if request.method == Method::HEAD {
        return Err(TransportError::invalid_request(
            "HEAD não tem corpo; use outro método para enviar arquivo ou formulário.",
        ));
    }
    if request.body.is_some() {
        return Err(TransportError::invalid_request(
            "A requisição já tem um corpo; remova-o para enviar arquivo ou formulário.",
        ));
    }
    Ok(())
}

/// `text/event-stream`, com ou sem parâmetros (`charset`), sem diferenciar maiúsculas.
fn is_event_stream(content_type: Option<&str>) -> bool {
    content_type
        .and_then(|value| value.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"))
}

/// Entrega o stream: o corpo passa a ser lido numa tarefa própria, que não tem limite total.
fn start_stream(step: StreamStep, cancel: &CancelHandle) -> Delivery {
    let (end_sender, end_receiver) = oneshot::channel();
    tokio::spawn(pump_events(
        step.body,
        step.failure,
        step.guard,
        cancel.clone(),
        step.events,
        step.started,
        end_sender,
    ));
    Delivery::Stream(EventStream {
        head: step.head,
        end: end_receiver,
    })
}

/// Lê o corpo até o fim e entrega os eventos. O resultado final vai por `end`.
async fn pump_events(
    mut body: Incoming,
    failure: UploadFailure,
    // Só fica vivo até o fim do corpo: segura os arquivos do envio.
    _guard: Option<UploadGuard>,
    cancel: CancelHandle,
    mut events: EventSink,
    started: Instant,
    end: oneshot::Sender<StreamEnd>,
) {
    let (received_bytes, rest, error) =
        read_events(&mut body, &failure, &cancel, &mut events).await;
    let _ = end.send(StreamEnd {
        received_bytes,
        total: started.elapsed(),
        error,
        rest,
    });
}

/// Lê o corpo até o fim, a queda ou o cancelamento. Devolve sempre os bytes recebidos, o texto
/// que não formou evento e o motivo do fim, se houve um.
async fn read_events(
    body: &mut Incoming,
    failure: &UploadFailure,
    cancel: &CancelHandle,
    events: &mut EventSink,
) -> (u64, String, Option<TransportError>) {
    let mut parser = SseParser::new();
    let mut received = 0_u64;
    let error = loop {
        let next = tokio::select! {
            biased;
            () = cancel.cancelled() => break Some(TransportError::cancelled()),
            error = failure.wait() => break Some(error),
            frame = body.frame() => frame,
        };
        let Some(frame) = next else {
            break None;
        };
        let frame = match frame {
            Ok(frame) => frame,
            Err(err) => break Some(classify_hyper_error(&err)),
        };
        if let Some(chunk) = frame.data_ref() {
            received = received.saturating_add(chunk.len() as u64);
            for event in parser.push(chunk) {
                events(event);
            }
        }
    };
    // Igual à resposta comum: uma falha de arquivo registrada no envio vence o fim do corpo.
    let error = error.or_else(|| failure.error());
    (received, parser.finish(), error)
}

fn build_tls_config(tls: &TlsOptions) -> Result<rustls::ClientConfig, TransportError> {
    let mut root_store = RootCertStore::empty();
    if tls.use_native_roots {
        let native = rustls_native_certs::load_native_certs();
        for cert in native.certs {
            let _ = root_store.add(cert);
        }
    }
    for der in &tls.additional_root_certs {
        root_store
            .add(CertificateDer::from(der.clone()))
            .map_err(|_| {
                TransportError::tls("Certificado raiz adicional em formato DER inválido.")
            })?;
    }
    if root_store.is_empty() {
        return Err(TransportError::tls(
            "Nenhum certificado raiz confiável disponível para verificação TLS.",
        ));
    }

    // Usa `ring` explicitamente para evitar dependência de cmake/aws-lc-rs no build Linux.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| TransportError::tls("Versões TLS padrão indisponíveis."))?
        .with_root_certificates(root_store);

    let config = match &tls.client_identity {
        None => builder.with_no_client_auth(),
        Some(identity) => {
            if identity.certificate_chain.is_empty() {
                return Err(TransportError::tls(
                    "A cadeia de certificados do cliente para mTLS não pode estar vazia.",
                ));
            }
            let mut cert_chain = Vec::with_capacity(identity.certificate_chain.len());
            for der in &identity.certificate_chain {
                let cert = CertificateDer::from(der.clone());
                ParsedCertificate::try_from(&cert).map_err(|_| {
                    TransportError::tls("Certificado de cliente em formato DER inválido.")
                })?;
                cert_chain.push(cert);
            }

            let key_der = PrivateKeyDer::try_from(identity.private_key.clone()).map_err(|_| {
                TransportError::tls(
                    "Chave privada do certificado de cliente em formato DER inválido.",
                )
            })?;

            builder
                .with_client_auth_cert(cert_chain, key_der)
                .map_err(|err| match err {
                    rustls::Error::InconsistentKeys(rustls::InconsistentKeys::KeyMismatch) => {
                        TransportError::tls(
                            "A chave privada não corresponde ao certificado de cliente informado.",
                        )
                    }
                    _ => TransportError::tls(
                        "Chave privada do certificado de cliente inválida ou não suportada.",
                    ),
                })?
        }
    };
    Ok(config)
}

fn build_hyper_request(
    method: &Method,
    url: &Url,
    headers: &[(HeaderName, HeaderValue)],
    body: Option<RequestBody>,
    proxy: Option<&CompiledProxy>,
) -> Result<(hyper::Request<RequestBody>, bool), TransportError> {
    // Usuário e senha da URL não entram na linha de requisição vista pelo proxy.
    let mut target = url.clone();
    let _ = target.set_username("");
    let _ = target.set_password(None);
    let uri: hyper::Uri = target
        .as_str()
        .parse()
        .map_err(|_| TransportError::invalid_request("URL inválida para transporte HTTP."))?;
    // Só `http` sem exceção usa o proxy no nível da requisição; `https` autentica no `CONNECT`.
    let http_proxy = proxy.filter(|proxy| url.scheme() == "http" && !proxy.bypasses(&uri));
    let payload = body.unwrap_or_else(|| RequestBody::from_bytes(&[]));
    let mut builder = hyper::Request::builder().method(method.clone()).uri(uri);
    {
        let header_map = builder.headers_mut().ok_or_else(|| {
            TransportError::invalid_request("Não foi possível montar cabeçalhos.")
        })?;
        for (name, value) in headers {
            // Proxy-Authorization nunca deve seguir para o servidor de destino, túnel HTTPS ou host em exceção.
            if name == http::header::PROXY_AUTHORIZATION {
                continue;
            }
            header_map.append(name.clone(), value.clone());
        }
        if let Some(proxy_auth) = http_proxy.and_then(CompiledProxy::auth_header) {
            header_map.insert(http::header::PROXY_AUTHORIZATION, proxy_auth.clone());
        }
    }
    let request = builder.body(payload).map_err(|_| {
        TransportError::invalid_request("Não foi possível construir a requisição HTTP.")
    })?;
    Ok((request, http_proxy.is_some()))
}

async fn read_limited_body(
    response: hyper::Response<hyper::body::Incoming>,
    max_body_bytes: usize,
    cancel: &CancelHandle,
) -> Result<Vec<u8>, TransportError> {
    if let Some(declared_len) = response
        .headers()
        .get(http::header::CONTENT_LENGTH)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<usize>().ok())
        && declared_len > max_body_bytes
    {
        return Err(TransportError::body_too_large(max_body_bytes));
    }

    let mut body = response.into_body();
    let mut collected = Vec::new();
    loop {
        let next = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(TransportError::cancelled()),
            frame = body.frame() => frame,
        };
        let Some(frame) = next else {
            break;
        };
        let frame = frame.map_err(|err| classify_hyper_error(&err))?;
        if let Some(chunk) = frame.data_ref() {
            if collected.len().saturating_add(chunk.len()) > max_body_bytes {
                return Err(TransportError::body_too_large(max_body_bytes));
            }
            collected.extend_from_slice(chunk);
        }
    }
    Ok(collected)
}

fn collect_headers(headers: &http::HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            let value = match value.to_str() {
                Ok(text) => text.to_string(),
                Err(_) => String::from_utf8_lossy(value.as_bytes()).into_owned(),
            };
            (name.as_str().to_string(), value)
        })
        .collect()
}

fn first_header_str<'a>(headers: &'a http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

fn is_redirect_status(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

fn same_origin(left: &Url, right: &Url) -> bool {
    left.scheme() == right.scheme()
        && left.host_str() == right.host_str()
        && left.port_or_known_default() == right.port_or_known_default()
}

/// Indica se todo `Host` manual aponta para o host de `url`, ignorando a porta. Um `Host`
/// inválido conta como diferente.
fn host_header_matches(headers: &[(HeaderName, HeaderValue)], url: &Url) -> bool {
    headers
        .iter()
        .filter(|(name, _)| name == http::header::HOST)
        .all(|(_, value)| {
            value
                .to_str()
                .ok()
                .and_then(|text| text.parse::<http::uri::Authority>().ok())
                // `url::Host` normaliza maiúsculas e a escrita do IPv6.
                .and_then(|authority| url::Host::parse(authority.host()).ok())
                .is_some_and(|host| url.host_str() == Some(host.to_string().as_str()))
        })
}

fn strip_sensitive_headers(headers: &mut Vec<(HeaderName, HeaderValue)>) {
    headers.retain(|(name, value)| {
        !value.is_sensitive()
            && !name.as_str().eq_ignore_ascii_case("authorization")
            && !name.as_str().eq_ignore_ascii_case("proxy-authorization")
            && !name.as_str().eq_ignore_ascii_case("cookie")
    });
}

fn strip_payload_headers(headers: &mut Vec<(HeaderName, HeaderValue)>) {
    headers.retain(|(name, _)| {
        !name.as_str().eq_ignore_ascii_case("content-length")
            && !name.as_str().eq_ignore_ascii_case("content-type")
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ProxyOptions;

    #[test]
    fn client_can_be_shared_between_threads() {
        fn assert_send_sync<T: Send + Sync + 'static>() {}
        assert_send_sync::<TransportClient>();
    }

    #[test]
    fn hyper_request_marks_proxy_authorization_sensitive_only_for_http_proxy() {
        let proxy = CompiledProxy::from_options(
            &ProxyOptions::new("http://127.0.0.1:3128").with_basic_auth("user", "secret"),
        )
        .unwrap();
        let url = Url::parse("http://alguem:senha@destino.exemplo/recurso").unwrap();
        let extra = vec![(
            http::header::PROXY_AUTHORIZATION,
            HeaderValue::from_static("Basic residual"),
        )];

        let (proxied_req, via_proxy) =
            build_hyper_request(&Method::GET, &url, &extra, None, Some(&proxy)).unwrap();
        assert!(via_proxy);
        assert_eq!(proxied_req.uri(), "http://destino.exemplo/recurso");
        let header = proxied_req
            .headers()
            .get(http::header::PROXY_AUTHORIZATION)
            .expect("Proxy-Authorization presente no envio HTTP via proxy");
        assert!(header.is_sensitive());
        assert_ne!(header, "Basic residual");

        let (direct_req, via_proxy) =
            build_hyper_request(&Method::GET, &url, &extra, None, None).unwrap();
        assert!(!via_proxy);
        assert!(
            !direct_req
                .headers()
                .contains_key(http::header::PROXY_AUTHORIZATION)
        );
    }
}
