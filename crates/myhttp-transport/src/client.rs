use std::sync::Arc;
use std::time::Instant;

use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method};
use http_body_util::{BodyExt, Full};
use hyper_rustls::HttpsConnector;
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;
use myhttp_core::PreparedRequest;
use rustls::RootCertStore;
use rustls_pki_types::CertificateDer;
use url::Url;

use crate::config::{CancelHandle, RedirectPolicy, TlsOptions, TransportOptions};
use crate::error::{TransportError, classify_client_error, classify_hyper_error};
use crate::response::{HttpResponse, HttpVersion, RedirectHop, ResponseTiming};

type HyperClient = Client<HttpsConnector<HttpConnector>, Full<Bytes>>;

/// Cliente HTTP/HTTPS reutilizável apoiado por `hyper` + `rustls`.
#[derive(Clone)]
pub struct TransportClient {
    client: HyperClient,
    options: TransportOptions,
}

impl TransportClient {
    /// Constrói um cliente HTTP verificando certificados TLS por padrão.
    pub fn new(options: TransportOptions) -> Result<Self, TransportError> {
        let tls_config = build_tls_config(&options.tls)?;
        let mut connector = HttpConnector::new();
        connector.enforce_http(false);
        connector.set_connect_timeout(Some(options.connect_timeout));

        let https = hyper_rustls::HttpsConnectorBuilder::new()
            .with_tls_config(tls_config)
            .https_or_http()
            .enable_http1()
            .enable_http2()
            .wrap_connector(connector);

        let client = Client::builder(TokioExecutor::new()).build::<_, Full<Bytes>>(https);
        Ok(Self { client, options })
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
        if cancel.is_cancelled() {
            return Err(TransportError::cancelled());
        }

        let exchange = self.send_with_redirects(request, &cancel);
        tokio::select! {
            biased;
            () = cancel.cancelled() => Err(TransportError::cancelled()),
            timed = tokio::time::timeout(self.options.timeout, exchange) => match timed {
                Ok(result) => result,
                Err(_) => Err(TransportError::timeout()),
            }
        }
    }

    async fn send_with_redirects(
        &self,
        initial: &PreparedRequest,
        cancel: &CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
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

            let hyper_req = build_hyper_request(&method, &current_url, &headers, body.as_deref())?;
            let response = self
                .client
                .request(hyper_req)
                .await
                .map_err(|err| classify_client_error(&err))?;

            let status = response.status().as_u16();
            if let RedirectPolicy::Follow { max_redirects } = self.options.redirect_policy
                && is_redirect_status(status)
                && let Some(location) = first_header_str(response.headers(), "location")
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
                if status == 303 || (matches!(status, 301 | 302) && method == Method::POST) {
                    method = Method::GET;
                    body = None;
                    strip_payload_headers(&mut headers);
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

            let response_body = if method == Method::HEAD {
                Vec::new()
            } else {
                read_limited_body(response, self.options.max_body_bytes, cancel).await?
            };

            let total = started.elapsed();
            return Ok(HttpResponse {
                status,
                reason,
                version,
                final_url: current_url,
                redirects,
                headers: response_headers,
                body: response_body,
                content_type,
                timing: ResponseTiming { ttfb, total },
            });
        }
    }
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
    let config = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|_| TransportError::tls("Versões TLS padrão indisponíveis."))?
        .with_root_certificates(root_store)
        .with_no_client_auth();
    Ok(config)
}

fn build_hyper_request(
    method: &Method,
    url: &Url,
    headers: &[(HeaderName, HeaderValue)],
    body: Option<&[u8]>,
) -> Result<hyper::Request<Full<Bytes>>, TransportError> {
    let uri: hyper::Uri = url
        .as_str()
        .parse()
        .map_err(|_| TransportError::invalid_request("URL inválida para transporte HTTP."))?;
    let payload = match body {
        Some(bytes) => Full::new(Bytes::copy_from_slice(bytes)),
        None => Full::new(Bytes::new()),
    };
    let mut builder = hyper::Request::builder().method(method.clone()).uri(uri);
    {
        let header_map = builder.headers_mut().ok_or_else(|| {
            TransportError::invalid_request("Não foi possível montar cabeçalhos.")
        })?;
        for (name, value) in headers {
            header_map.append(name.clone(), value.clone());
        }
    }
    builder.body(payload).map_err(|_| {
        TransportError::invalid_request("Não foi possível construir a requisição HTTP.")
    })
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
