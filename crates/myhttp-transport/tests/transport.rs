use std::collections::BTreeMap;
use std::io::BufReader;
use std::net::SocketAddr;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderName, HeaderValue, Method, Request, Response, StatusCode};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Full};
use hyper::body::{Body, Frame, Incoming};
use hyper::server::conn::{http1, http2};
use hyper::service::service_fn;
use hyper_util::rt::{TokioExecutor, TokioIo};
use myhttp_core::PreparedRequest;
use myhttp_transport::{
    CancelHandle, ClientIdentity, CookieJar, ErrorKind, HttpResponse, HttpRuntime, HttpVersion,
    ProxyOptions, RedirectPolicy, TlsOptions, TransportClient, TransportError, TransportOptions,
};
use rustls::RootCertStore;
use rustls::crypto::CryptoProvider;
use rustls::pki_types::CertificateDer;
use rustls::server::WebPkiClientVerifier;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::TlsAcceptor;
use url::Url;

#[path = "transport/upload.rs"]
mod upload;

#[path = "transport/sse.rs"]
mod sse;

type BoxedBody = BoxBody<Bytes, std::convert::Infallible>;

fn full_body(bytes: impl Into<Bytes>) -> BoxedBody {
    Full::new(bytes.into()).boxed()
}

fn runtime() -> HttpRuntime {
    HttpRuntime::new().expect("runtime HTTP deve iniciar")
}

fn prepare(
    method: Method,
    url: &str,
    headers: Vec<(&str, &str)>,
    body: Option<&[u8]>,
) -> PreparedRequest {
    PreparedRequest {
        method,
        url: Url::parse(url).expect("URL de teste válida"),
        headers: headers
            .into_iter()
            .map(|(name, value)| {
                (
                    HeaderName::from_bytes(name.as_bytes()).expect("nome válido"),
                    HeaderValue::from_str(value).expect("valor válido"),
                )
            })
            .collect(),
        body: body.map(<[u8]>::to_vec),
    }
}

struct TestServer {
    addr: SocketAddr,
    shutdown: Option<oneshot::Sender<()>>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TestServer {
    fn http1<F, Fut>(handler: F) -> Self
    where
        F: Fn(Request<Incoming>) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response<BoxedBody>> + Send + 'static,
    {
        Self::spawn(None, false, handler)
    }

    fn http2_tls<F, Fut>(tls_acceptor: TlsAcceptor, handler: F) -> Self
    where
        F: Fn(Request<Incoming>) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response<BoxedBody>> + Send + 'static,
    {
        Self::spawn(Some(tls_acceptor), true, handler)
    }

    fn spawn<F, Fut>(tls: Option<TlsAcceptor>, use_http2: bool, handler: F) -> Self
    where
        F: Fn(Request<Incoming>) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = Response<BoxedBody>> + Send + 'static,
    {
        let handler = Arc::new(handler);
        Self::accepting(move |stream| {
            let handler = Arc::clone(&handler);
            let tls = tls.clone();
            async move {
                let svc = service_fn(move |req| {
                    let handler = Arc::clone(&handler);
                    async move { Ok::<_, std::convert::Infallible>(handler(req).await) }
                });
                if let Some(acceptor) = tls {
                    let Ok(tls_stream) = acceptor.accept(stream).await else {
                        return;
                    };
                    let io = TokioIo::new(tls_stream);
                    if use_http2 {
                        let _ = http2::Builder::new(TokioExecutor::new())
                            .serve_connection(io, svc)
                            .await;
                    } else {
                        let _ = http1::Builder::new().serve_connection(io, svc).await;
                    }
                } else {
                    let io = TokioIo::new(stream);
                    let _ = http1::Builder::new()
                        .serve_connection(io, svc)
                        .with_upgrades()
                        .await;
                }
            }
        })
    }

    /// Aceita conexões em loopback e entrega cada uma a `on_connection`.
    fn accepting<F, Fut>(on_connection: F) -> Self
    where
        F: Fn(TcpStream) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();

        let handle = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio de teste");
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind loopback");
                let addr = listener.local_addr().expect("local_addr");
                addr_tx.send(addr).expect("enviar addr");

                loop {
                    tokio::select! {
                        _ = &mut shutdown_rx => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _)) = accepted else { break };
                            tokio::spawn(on_connection(stream));
                        }
                    }
                }
            });
        });

        let addr = addr_rx.recv().expect("receber endereço");
        Self {
            addr,
            shutdown: Some(shutdown_tx),
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn https_url(&self) -> String {
        format!("https://127.0.0.1:{}", self.addr.port())
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// Executa o `openssl` dentro de `dir`; `args` é separado por espaços.
fn run_openssl(dir: &Path, args: &str) {
    let out = Command::new("openssl")
        .args(args.split_whitespace())
        .current_dir(dir)
        .output()
        .expect("executar openssl");
    assert!(
        out.status.success(),
        "openssl {args} falhou: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn ring_provider() -> Arc<CryptoProvider> {
    // Usa `ring` explicitamente para manter compatibilidade com o cliente sem depender de aws-lc-rs.
    #[allow(deprecated)]
    let provider = rustls::crypto::ring::default_provider();
    Arc::new(provider)
}

/// Servidor TLS com o certificado de `dir`; com `client_ca_der`, exige certificado de cliente.
fn server_acceptor(dir: &Path, alpn_h2: bool, client_ca_der: Option<&[u8]>) -> TlsAcceptor {
    let cert_bytes = std::fs::read(dir.join("srv.pem")).expect("ler srv.pem");
    let key_bytes = std::fs::read(dir.join("srv.key")).expect("ler srv.key");

    let certs: Vec<CertificateDer<'static>> =
        rustls_pemfile::certs(&mut BufReader::new(cert_bytes.as_slice()))
            .collect::<Result<_, _>>()
            .expect("parse cert pem");
    let key = rustls_pemfile::private_key(&mut BufReader::new(key_bytes.as_slice()))
        .expect("ler chave")
        .expect("chave privada presente");

    let builder = rustls::ServerConfig::builder_with_provider(ring_provider())
        .with_safe_default_protocol_versions()
        .expect("versões TLS");
    let builder = match client_ca_der {
        None => builder.with_no_client_auth(),
        Some(ca_der) => {
            let mut roots = RootCertStore::empty();
            roots
                .add(CertificateDer::from(ca_der.to_vec()))
                .expect("adicionar CA de cliente");
            let verifier =
                WebPkiClientVerifier::builder_with_provider(Arc::new(roots), ring_provider())
                    .build()
                    .expect("construir verificador mTLS");
            builder.with_client_cert_verifier(verifier)
        }
    };
    let mut config = builder
        .with_single_cert(certs, key)
        .expect("certificado de servidor");
    if alpn_h2 {
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    }
    TlsAcceptor::from(Arc::new(config))
}

fn generate_ca_and_server_tls(alpn_h2: bool) -> (tempfile::TempDir, Vec<u8>, TlsAcceptor) {
    let dir = tempfile::tempdir().expect("tempdir para certs");
    let p = dir.path();

    std::fs::write(
        p.join("ext.cnf"),
        "[v3_req]\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1,DNS:localhost\n",
    )
    .expect("escrever ext.cnf");

    for args in [
        "req -x509 -newkey rsa:2048 -nodes -keyout ca.key -out ca.pem -days 1 -subj /CN=myhttp-test-ca",
        "x509 -in ca.pem -outform DER -out ca.der",
        "req -newkey rsa:2048 -nodes -keyout srv.key -out srv.csr -subj /CN=127.0.0.1",
        "x509 -req -in srv.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out srv.pem -days 1 -extfile ext.cnf -extensions v3_req",
    ] {
        run_openssl(p, args);
    }

    let ca_der_bytes = std::fs::read(p.join("ca.der")).expect("ler ca.der");
    let acceptor = server_acceptor(p, alpn_h2, None);
    (dir, ca_der_bytes, acceptor)
}

/// Opções TLS que confiam somente na CA de teste.
fn trust(ca_der: &[u8], client_identity: Option<ClientIdentity>) -> TlsOptions {
    TlsOptions {
        use_native_roots: false,
        additional_root_certs: vec![ca_der.to_vec()],
        client_identity,
    }
}

fn client(tls: TlsOptions, proxy: Option<ProxyOptions>) -> TransportClient {
    TransportClient::new(TransportOptions {
        tls,
        proxy,
        ..TransportOptions::default()
    })
    .expect("cliente de teste")
}

fn creation_error(tls: TlsOptions, proxy: Option<ProxyOptions>) -> TransportError {
    TransportClient::new(TransportOptions {
        tls,
        proxy,
        ..TransportOptions::default()
    })
    .err()
    .expect("a criação do cliente deveria falhar")
}

fn get(
    rt: &HttpRuntime,
    client: &TransportClient,
    url: &str,
) -> Result<HttpResponse, TransportError> {
    let request = prepare(Method::GET, url, vec![], None);
    rt.send_blocking(client, &request, CancelHandle::new())
}

fn closed_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

#[test]
fn http1_post_echo_and_previews() {
    let server = TestServer::http1(|req| async move {
        let method = req.method().to_string();
        let path = req.uri().to_string();
        let body = req
            .into_body()
            .collect()
            .await
            .expect("ler corpo")
            .to_bytes();
        if path.starts_with("/binary") {
            return Response::builder()
                .status(200)
                .header("Content-Type", "application/octet-stream")
                .body(full_body(vec![0_u8, 159, 146, 150, 1, 2]))
                .unwrap();
        }
        if path.starts_with("/utf8") {
            return Response::builder()
                .status(200)
                .header("Content-Type", "text/plain; charset=utf-8")
                .body(full_body("olá 😊"))
                .unwrap();
        }
        let payload = format!(
            "{{\"method\":\"{method}\",\"path\":\"{path}\",\"received\":{}}}",
            body.len()
        );
        Response::builder()
            .status(201)
            .header("Content-Type", "application/json; charset=utf-8")
            .body(full_body(payload))
            .unwrap()
    });

    let rt = runtime();
    let client = TransportClient::new(TransportOptions::default()).unwrap();

    let req = prepare(
        Method::POST,
        &format!("{}/items?tag=rust", server.base_url()),
        vec![("Content-Type", "application/json")],
        Some(br#"{"ok":true}"#),
    );
    let resp = rt
        .send_blocking(&client, &req, CancelHandle::new())
        .unwrap();
    assert_eq!(resp.status, 201);
    assert_eq!(resp.version, HttpVersion::Http11);
    assert!(resp.timing.ttfb <= resp.timing.total);
    let preview = resp.preview(1024);
    assert!(!preview.is_binary);
    assert!(!preview.clipped);
    assert!(
        preview
            .pretty_json
            .as_deref()
            .unwrap()
            .contains("\"method\": \"POST\"")
    );

    let bin_req = prepare(
        Method::GET,
        &format!("{}/binary", server.base_url()),
        vec![],
        None,
    );
    let bin_resp = rt
        .send_blocking(&client, &bin_req, CancelHandle::new())
        .unwrap();
    let bin_preview = bin_resp.preview(1024);
    assert!(bin_preview.is_binary);
    assert!(bin_preview.text.is_none());

    // Trunca no meio do emoji de 4 bytes ("olá 😊" tem 'o','l','á'(2),' '(1),'😊'(4) -> 9 bytes)
    let utf8_req = prepare(
        Method::GET,
        &format!("{}/utf8", server.base_url()),
        vec![],
        None,
    );
    let utf8_resp = rt
        .send_blocking(&client, &utf8_req, CancelHandle::new())
        .unwrap();
    let clipped = utf8_resp.preview(6);
    assert!(clipped.clipped);
    assert!(!clipped.is_binary);
    assert_eq!(clipped.text.as_deref(), Some("olá "));
}

#[test]
fn http2_over_tls_with_custom_ca_and_repeated_headers() {
    let (_dir, ca_der, acceptor) = generate_ca_and_server_tls(true);
    let seen_traces: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let seen_traces_srv = Arc::clone(&seen_traces);

    let server = TestServer::http2_tls(acceptor, move |req| {
        let seen_traces_srv = Arc::clone(&seen_traces_srv);
        async move {
            let traces: Vec<String> = req
                .headers()
                .get_all("x-trace")
                .iter()
                .filter_map(|v| v.to_str().ok().map(ToString::to_string))
                .collect();
            *seen_traces_srv.lock().unwrap() = traces;

            Response::builder()
                .status(200)
                .header("Set-Cookie", "a=1; HttpOnly")
                .header("Set-Cookie", "b=2; Secure")
                .header("WWW-Authenticate", "Bearer realm=\"api\"")
                .header("WWW-Authenticate", "Basic realm=\"admin\"")
                .body(full_body("h2-ok"))
                .unwrap()
        }
    });

    let rt = runtime();

    // Sem o CA customizado, o certificado autoassinado deve falhar com ErrorKind::Tls
    let default_client = TransportClient::new(TransportOptions::default()).unwrap();
    let req = prepare(
        Method::GET,
        &server.https_url(),
        vec![("X-Trace", "first"), ("X-Trace", "second")],
        None,
    );
    let err = rt
        .send_blocking(&default_client, &req, CancelHandle::new())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Tls);

    // Com o CA de teste configurado, negocia HTTP/2 e preserva cabeçalhos repetidos
    let tls_client = client(trust(&ca_der, None), None);
    let resp = rt
        .send_blocking(&tls_client, &req, CancelHandle::new())
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.version, HttpVersion::Http2);
    assert_eq!(resp.body, b"h2-ok");
    assert_eq!(
        *seen_traces.lock().unwrap(),
        vec!["first".to_string(), "second".to_string()]
    );
    assert_eq!(
        resp.header_values("set-cookie"),
        vec!["a=1; HttpOnly", "b=2; Secure"]
    );
    assert_eq!(
        resp.www_authenticate(),
        vec!["Bearer realm=\"api\"", "Basic realm=\"admin\""]
    );
}

#[test]
fn redirects_default_and_follow_with_cross_origin_auth_stripping() {
    let seen_on_target: Arc<Mutex<BTreeMap<String, String>>> =
        Arc::new(Mutex::new(BTreeMap::new()));
    let seen_srv = Arc::clone(&seen_on_target);

    let target_server = TestServer::http1(move |req| {
        let seen_srv = Arc::clone(&seen_srv);
        async move {
            let mut map = BTreeMap::new();
            map.insert("method".into(), req.method().to_string());
            map.insert(
                "has_auth".into(),
                req.headers().contains_key("authorization").to_string(),
            );
            *seen_srv.lock().unwrap() = map;
            Response::builder()
                .status(200)
                .body(full_body("final"))
                .unwrap()
        }
    });
    let target_url = format!("{}/done", target_server.base_url());

    let origin_server = TestServer::http1(move |req| {
        let target_url = target_url.clone();
        async move {
            match req.uri().path() {
                "/start" => Response::builder()
                    .status(303)
                    .header("Location", "/same-origin")
                    .body(full_body(""))
                    .unwrap(),
                "/same-origin" => {
                    assert!(req.headers().contains_key("authorization"));
                    assert_eq!(req.method(), Method::GET);
                    Response::builder()
                        .status(302)
                        .header("Location", target_url)
                        .body(full_body(""))
                        .unwrap()
                }
                "/loop" => Response::builder()
                    .status(302)
                    .header("Location", "/loop")
                    .body(full_body(""))
                    .unwrap(),
                _ => Response::builder()
                    .status(404)
                    .body(full_body("not found"))
                    .unwrap(),
            }
        }
    });

    let rt = runtime();
    let req = prepare(
        Method::POST,
        &format!("{}/start", origin_server.base_url()),
        vec![
            ("Authorization", "Bearer top-secret"),
            ("Content-Type", "application/json"),
        ],
        Some(br#"{"a":1}"#),
    );

    // Padrão não segue redirecionamentos e devolve 303
    let no_redirect = TransportClient::new(TransportOptions::default()).unwrap();
    let resp = rt
        .send_blocking(&no_redirect, &req, CancelHandle::new())
        .unwrap();
    assert_eq!(resp.status, 303);
    assert!(resp.redirects.is_empty());

    // Seguindo redirecionamentos: 303 vira GET, mantém Authorization no mesmo host e remove no cross-origin
    let follow = TransportClient::new(TransportOptions {
        redirect_policy: RedirectPolicy::Follow { max_redirects: 5 },
        ..TransportOptions::default()
    })
    .unwrap();
    let resp = rt
        .send_blocking(&follow, &req, CancelHandle::new())
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, b"final");
    assert_eq!(resp.redirects.len(), 2);
    assert_eq!(seen_on_target.lock().unwrap().get("method").unwrap(), "GET");
    assert_eq!(
        seen_on_target.lock().unwrap().get("has_auth").unwrap(),
        "false"
    );

    // Loop excede limite
    let loop_req = prepare(
        Method::GET,
        &format!("{}/loop", origin_server.base_url()),
        vec![],
        None,
    );
    let err = rt
        .send_blocking(&follow, &loop_req, CancelHandle::new())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::RedirectLimit);
}

#[test]
fn timeout_and_cancellation_pre_and_mid_flight() {
    let server = TestServer::http1(|_req| async move {
        tokio::time::sleep(Duration::from_millis(800)).await;
        Response::builder()
            .status(200)
            .body(full_body("slow"))
            .unwrap()
    });

    let rt = runtime();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);

    // Timeout
    let timeout_client = TransportClient::new(TransportOptions {
        timeout: Duration::from_millis(120),
        ..TransportOptions::default()
    })
    .unwrap();
    let err = rt
        .send_blocking(&timeout_client, &req, CancelHandle::new())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Timeout);

    // Pré-cancelado
    let pre_cancel = CancelHandle::new();
    pre_cancel.cancel();
    let client = TransportClient::new(TransportOptions::default()).unwrap();
    let err = rt.send_blocking(&client, &req, pre_cancel).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Cancelled);

    // Cancelamento em voo sem bloquear a thread chamadora
    let started = Instant::now();
    let mut inflight = rt.spawn_send(client, req, CancelHandle::new());
    assert!(started.elapsed() < Duration::from_millis(50));
    assert!(inflight.try_recv().is_none());

    inflight.cancel();
    let err = inflight.recv().unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_millis(500));
}

#[test]
fn body_limits_head_and_error_categories() {
    let server = TestServer::http1(|req| async move {
        match req.uri().path() {
            "/declared-large" => Response::builder()
                .status(200)
                .header("Content-Length", "200")
                .body(full_body(vec![b'x'; 200]))
                .unwrap(),
            "/stream-large" => {
                let (tx, rx) = mpsc::channel::<Bytes>(4);
                tokio::spawn(async move {
                    for _ in 0..4 {
                        let _ = tx.send(Bytes::from(vec![b'y'; 40])).await;
                    }
                });
                Response::builder()
                    .status(200)
                    .body(BodyExt::boxed(ChannelBody(rx)))
                    .unwrap()
            }
            "/head-ok" => Response::builder()
                .status(200)
                .header("Content-Length", "1024")
                .body(full_body(""))
                .unwrap(),
            "/401" => Response::builder()
                .status(StatusCode::UNAUTHORIZED)
                .header("WWW-Authenticate", "Bearer error=\"invalid_token\"")
                .body(full_body("unauthorized"))
                .unwrap(),
            _ => Response::builder()
                .status(StatusCode::FORBIDDEN)
                .body(full_body("forbidden"))
                .unwrap(),
        }
    });

    let rt = runtime();
    let client = TransportClient::new(TransportOptions {
        max_body_bytes: 100,
        ..TransportOptions::default()
    })
    .unwrap();

    // Content-Length excede limite
    let req = prepare(
        Method::GET,
        &format!("{}/declared-large", server.base_url()),
        vec![],
        None,
    );
    let err = rt
        .send_blocking(&client, &req, CancelHandle::new())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::BodyTooLarge);

    // Streaming sem Content-Length excede limite
    let req = prepare(
        Method::GET,
        &format!("{}/stream-large", server.base_url()),
        vec![],
        None,
    );
    let err = rt
        .send_blocking(&client, &req, CancelHandle::new())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::BodyTooLarge);

    // HEAD com Content-Length grande não falha nem lê corpo
    let head_req = prepare(
        Method::HEAD,
        &format!("{}/head-ok", server.base_url()),
        vec![],
        None,
    );
    let head_resp = rt
        .send_blocking(&client, &head_req, CancelHandle::new())
        .unwrap();
    assert_eq!(head_resp.status, 200);
    assert!(head_resp.body.is_empty());

    // 401 e 403 são respostas HTTP inspecionáveis (Ok)
    let auth_req = prepare(
        Method::GET,
        &format!("{}/401", server.base_url()),
        vec![],
        None,
    );
    let auth_resp = rt
        .send_blocking(&client, &auth_req, CancelHandle::new())
        .unwrap();
    assert_eq!(auth_resp.status, 401);
    assert!(auth_resp.is_auth_challenge());
    assert_eq!(
        auth_resp.www_authenticate(),
        vec!["Bearer error=\"invalid_token\""]
    );

    // Porta fechada -> Connect
    let conn_req = prepare(
        Method::GET,
        &format!("http://127.0.0.1:{}/", closed_port()),
        vec![],
        None,
    );
    let conn_err = rt
        .send_blocking(&client, &conn_req, CancelHandle::new())
        .unwrap_err();
    assert_eq!(conn_err.kind(), ErrorKind::Connect);

    // Domínio inexistente -> Dns
    let dns_req = prepare(
        Method::GET,
        "http://nonexistent.myhttp.invalid/",
        vec![],
        None,
    );
    let dns_err = rt
        .send_blocking(&client, &dns_req, CancelHandle::new())
        .unwrap_err();
    assert_eq!(dns_err.kind(), ErrorKind::Dns);
}

struct ChannelBody(mpsc::Receiver<Bytes>);

impl Body for ChannelBody {
    type Data = Bytes;
    type Error = std::convert::Infallible;

    fn poll_frame(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.0.poll_recv(cx) {
            std::task::Poll::Ready(Some(chunk)) => {
                std::task::Poll::Ready(Some(Ok(Frame::data(chunk))))
            }
            std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

// "corp-user:synthetic-pass"
const PROXY_CREDENTIAL: &str = "Basic Y29ycC11c2VyOnN5bnRoZXRpYy1wYXNz";

#[derive(Debug, Clone)]
struct ProxyHit {
    method: Method,
    uri: String,
    /// Todos os valores de `Proxy-Authorization` recebidos pelo proxy.
    auth: Vec<String>,
}

#[derive(Clone, Copy, Default)]
struct ProxyBehaviour {
    required_auth: Option<&'static str>,
    reject_connect: Option<StatusCode>,
}

/// Proxy de teste: qualquer nome de destino é atendido em `127.0.0.1`, na porta pedida.
struct TestProxy {
    server: TestServer,
    hits: Arc<Mutex<Vec<ProxyHit>>>,
}

impl TestProxy {
    fn start(behaviour: ProxyBehaviour) -> Self {
        let hits = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&hits);
        let server = TestServer::http1(move |req| {
            recorded.lock().unwrap().push(ProxyHit {
                method: req.method().clone(),
                uri: req.uri().to_string(),
                auth: req
                    .headers()
                    .get_all(http::header::PROXY_AUTHORIZATION)
                    .iter()
                    .map(|value| value.to_str().unwrap().to_owned())
                    .collect(),
            });
            handle_proxy_request(req, behaviour)
        });
        Self { server, hits }
    }

    fn options(&self) -> ProxyOptions {
        ProxyOptions::new(self.server.base_url())
    }

    fn authenticated_options(&self) -> ProxyOptions {
        self.options()
            .with_basic_auth("corp-user", "synthetic-pass")
    }

    fn take_hits(&self) -> Vec<ProxyHit> {
        std::mem::take(&mut self.hits.lock().unwrap())
    }
}

async fn handle_proxy_request(
    mut req: Request<Incoming>,
    behaviour: ProxyBehaviour,
) -> Response<BoxedBody> {
    let reply = |status: StatusCode| {
        Response::builder()
            .status(status)
            .body(full_body(""))
            .unwrap()
    };
    let received = req.headers().get(http::header::PROXY_AUTHORIZATION);
    if let Some(required) = behaviour.required_auth
        && received.is_none_or(|value| value != required)
    {
        return reply(StatusCode::PROXY_AUTHENTICATION_REQUIRED);
    }

    if req.method() == Method::CONNECT {
        if let Some(status) = behaviour.reject_connect {
            return reply(status);
        }
        let port = req.uri().port_u16().expect("CONNECT com porta");
        let mut upstream = TcpStream::connect(("127.0.0.1", port))
            .await
            .expect("destino do túnel");
        tokio::spawn(async move {
            if let Ok(upgraded) = hyper::upgrade::on(&mut req).await {
                // Cada sentido termina por conta própria. Quando o destino fecha, escrever nele
                // falha, mas o que ele já enviou (como um alerta TLS) ainda precisa chegar ao
                // cliente; o `copy_bidirectional` abortaria os dois sentidos.
                let (mut from_client, mut to_client) = tokio::io::split(TokioIo::new(upgraded));
                let (mut from_server, mut to_server) = upstream.split();
                let _ = tokio::join!(
                    async {
                        let _ = tokio::io::copy(&mut from_client, &mut to_server).await;
                        to_server.shutdown().await
                    },
                    async {
                        let _ = tokio::io::copy(&mut from_server, &mut to_client).await;
                        to_client.shutdown().await
                    },
                );
            }
        });
        return reply(StatusCode::OK);
    }

    if req.uri().scheme_str() != Some("http") {
        return reply(StatusCode::BAD_REQUEST);
    }
    let port = req.uri().port_u16().unwrap_or(80);
    *req.uri_mut() = req
        .uri()
        .path_and_query()
        .map_or("/", http::uri::PathAndQuery::as_str)
        .parse()
        .expect("caminho de origem");
    req.headers_mut().remove(http::header::PROXY_AUTHORIZATION);

    let upstream = TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("destino do proxy");
    let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(upstream))
        .await
        .expect("handshake com o destino");
    tokio::spawn(connection);
    let (parts, body) = sender
        .send_request(req)
        .await
        .expect("enviar ao destino")
        .into_parts();
    let body = body.collect().await.expect("ler resposta").to_bytes();
    Response::from_parts(parts, full_body(body))
}

/// Proxy que lê o `CONNECT` e nunca responde. Avisa ao recebê-lo e quando a conexão é fechada.
fn stalling_proxy() -> (TestServer, std::sync::mpsc::Receiver<()>) {
    let (events_tx, events) = std::sync::mpsc::channel();
    let server = TestServer::accepting(move |mut stream| {
        let events_tx = events_tx.clone();
        async move {
            let mut buffer = [0_u8; 1024];
            let _ = stream.read(&mut buffer).await;
            let _ = events_tx.send(());
            while matches!(stream.read(&mut buffer).await, Ok(read) if read > 0) {}
            let _ = events_tx.send(());
        }
    });
    (server, events)
}

/// Destino que devolve no corpo quantos `Proxy-Authorization` recebeu.
async fn report_proxy_auth(req: Request<Incoming>) -> Response<BoxedBody> {
    let leaked = req
        .headers()
        .get_all(http::header::PROXY_AUTHORIZATION)
        .iter()
        .count();
    let target = req.uri().path_and_query().map(ToString::to_string);
    let body = req.into_body().collect().await.unwrap().to_bytes();
    Response::new(full_body(format!(
        "{}:{}:{leaked}",
        target.unwrap_or_default(),
        body.len()
    )))
}

#[test]
fn http_and_https_via_proxy_send_the_credential_only_to_the_proxy() {
    let http_server = TestServer::http1(report_proxy_auth);
    let (_dir, ca_der, acceptor) = generate_ca_and_server_tls(true);
    let https_server = TestServer::http2_tls(acceptor, report_proxy_auth);
    let proxy = TestProxy::start(ProxyBehaviour {
        required_auth: Some(PROXY_CREDENTIAL),
        ..ProxyBehaviour::default()
    });
    let rt = runtime();
    let authed = client(trust(&ca_der, None), Some(proxy.authenticated_options()));
    let forged = vec![("Proxy-Authorization", "Basic forjada-pelo-usuario")];

    // `http`: forma absoluta, só com a credencial configurada (nunca a informada na requisição).
    // O proxy de teste remove o cabeçalho ao repassar; a prova aqui é o que o proxy recebeu.
    let http_url = format!("{}/echo?via=proxy", http_server.base_url());
    let http_req = prepare(Method::POST, &http_url, forged.clone(), Some(b"hello"));
    let response = rt
        .send_blocking(&authed, &http_req, CancelHandle::new())
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.body, b"/echo?via=proxy:5:0");

    // `https`: CONNECT autenticado, HTTP/2 por ALPN e nada de credencial dentro do túnel.
    let https_req = prepare(Method::GET, &https_server.https_url(), forged.clone(), None);
    let response = rt
        .send_blocking(&authed, &https_req, CancelHandle::new())
        .unwrap();
    assert_eq!(response.version, HttpVersion::Http2);
    assert_eq!(response.body, b"/:0:0");

    let hits = proxy.take_hits();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].method, Method::POST);
    assert_eq!(hits[0].uri, http_url);
    assert_eq!(hits[0].auth, [PROXY_CREDENTIAL]);
    assert_eq!(hits[1].method, Method::CONNECT);
    assert_eq!(
        hits[1].uri,
        format!("127.0.0.1:{}", https_server.addr.port())
    );
    assert_eq!(hits[1].auth, [PROXY_CREDENTIAL]);

    // Destino `https` na lista de exceções conecta direto.
    let bypassing = client(
        trust(&ca_der, None),
        Some(proxy.authenticated_options().with_no_proxy(["127.0.0.1"])),
    );
    let response = rt
        .send_blocking(&bypassing, &https_req, CancelHandle::new())
        .unwrap();
    assert_eq!(response.body, b"/:0:0");
    assert!(proxy.take_hits().is_empty());

    // Sem credencial configurada, o cabeçalho informado na requisição é descartado.
    let open_proxy = TestProxy::start(ProxyBehaviour::default());
    let anonymous = client(TlsOptions::default(), Some(open_proxy.options()));
    let response = rt
        .send_blocking(&anonymous, &http_req, CancelHandle::new())
        .unwrap();
    assert_eq!(response.status, 200);
    assert!(open_proxy.take_hits()[0].auth.is_empty());
}

#[test]
fn proxy_refusals_are_distinct_from_destination_failures() {
    let (_dir, ca_der, acceptor) = generate_ca_and_server_tls(true);
    let answer_407 = |_req: Request<Incoming>| async move {
        Response::builder()
            .status(StatusCode::PROXY_AUTHENTICATION_REQUIRED)
            .body(full_body("origin-407"))
            .unwrap()
    };
    let http_server = TestServer::http1(answer_407);
    let https_server = TestServer::http2_tls(acceptor, answer_407);
    let urls = [http_server.base_url(), https_server.https_url()];
    let proxy = TestProxy::start(ProxyBehaviour {
        required_auth: Some(PROXY_CREDENTIAL),
        ..ProxyBehaviour::default()
    });
    let rt = runtime();

    // 407 do proxy é erro `proxy`, sem a credencial na mensagem.
    let wrong = client(
        trust(&ca_der, None),
        Some(
            proxy
                .options()
                .with_basic_auth("corp-user", "wrong-secret-pass"),
        ),
    );
    for url in &urls {
        let error = get(&rt, &wrong, url).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Proxy, "{url}");
        assert!(error.message().contains("407"));
        assert!(!error.message().contains("wrong-secret-pass"));
        assert!(!format!("{error:?}").contains("wrong-secret-pass"));
    }

    // 407 do destino é resposta: direto em `http` e dentro do túnel em `https`.
    let direct = client(TlsOptions::default(), None);
    let tunneled = client(trust(&ca_der, None), Some(proxy.authenticated_options()));
    for (sender, url) in [(&direct, &urls[0]), (&tunneled, &urls[1])] {
        let response = get(&rt, sender, url).unwrap();
        assert_eq!(response.status, 407);
        assert_eq!(response.body, b"origin-407");
    }

    // Falha TLS do destino através do túnel continua sendo `tls`.
    let untrusted = client(TlsOptions::default(), Some(proxy.authenticated_options()));
    assert_eq!(
        get(&rt, &untrusted, &urls[1]).unwrap_err().kind(),
        ErrorKind::Tls
    );

    // CONNECT recusado informa o status.
    let rejecting = TestProxy::start(ProxyBehaviour {
        reject_connect: Some(StatusCode::FORBIDDEN),
        ..ProxyBehaviour::default()
    });
    let refused = client(TlsOptions::default(), Some(rejecting.options()));
    let error = get(&rt, &refused, &urls[1]).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Proxy);
    assert!(error.message().contains("403"));

    // Proxy fora do ar.
    let offline = client(
        TlsOptions::default(),
        Some(ProxyOptions::new(format!(
            "http://127.0.0.1:{}",
            closed_port()
        ))),
    );
    for url in &urls {
        assert_eq!(
            get(&rt, &offline, url).unwrap_err().kind(),
            ErrorKind::Proxy,
            "{url}"
        );
    }
}

#[test]
fn proxy_exceptions_are_reevaluated_on_every_redirect() {
    let seen = Arc::new(Mutex::new(Vec::<(String, bool)>::new()));
    let seen_srv = Arc::clone(&seen);
    let destination = TestServer::http1(move |req| {
        let seen_srv = Arc::clone(&seen_srv);
        async move {
            let path = req.uri().path().to_string();
            let leaked = req
                .headers()
                .contains_key(http::header::PROXY_AUTHORIZATION);
            seen_srv.lock().unwrap().push((path.clone(), leaked));

            let port = req.headers()[http::header::HOST]
                .to_str()
                .unwrap()
                .rsplit_once(':')
                .unwrap()
                .1;
            let location = match path.as_str() {
                "/entra-na-excecao" => format!("http://127.0.0.1:{port}/direto"),
                "/sai-da-excecao" => format!("http://externo.invalid:{port}/via-proxy"),
                _ => return Response::new(full_body(path)),
            };
            Response::builder()
                .status(StatusCode::FOUND)
                .header("Location", location)
                .body(full_body(""))
                .unwrap()
        }
    });
    let port = destination.addr.port();
    let proxy = TestProxy::start(ProxyBehaviour {
        required_auth: Some(PROXY_CREDENTIAL),
        ..ProxyBehaviour::default()
    });
    let rt = runtime();
    let client = TransportClient::new(TransportOptions {
        redirect_policy: RedirectPolicy::Follow { max_redirects: 4 },
        proxy: Some(proxy.authenticated_options().with_no_proxy([
            "localhost",
            ".interno.invalid",
            "127.0.0.1",
        ])),
        ..TransportOptions::default()
    })
    .unwrap();

    // Host exato e IP em exceção conectam direto.
    for host in ["localhost", "127.0.0.1"] {
        let response = get(&rt, &client, &format!("http://{host}:{port}/direto")).unwrap();
        assert_eq!(response.status, 200);
    }
    // Sufixo em exceção: a tentativa direta falha no DNS (`.invalid` nunca resolve).
    let error = get(&rt, &client, "http://api.interno.invalid/").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Dns);
    assert!(proxy.take_hits().is_empty());
    seen.lock().unwrap().clear();

    // Nome apenas parecido com o sufixo passa pelo proxy.
    let url = format!("http://falsointerno.invalid:{port}/parecido");
    assert_eq!(get(&rt, &client, &url).unwrap().body, b"/parecido");
    assert_eq!(proxy.take_hits().len(), 1);
    seen.lock().unwrap().clear();

    for (start, proxied_url) in [
        (
            format!("http://externo.invalid:{port}/entra-na-excecao"),
            format!("http://externo.invalid:{port}/entra-na-excecao"),
        ),
        (
            format!("http://127.0.0.1:{port}/sai-da-excecao"),
            format!("http://externo.invalid:{port}/via-proxy"),
        ),
    ] {
        let response = get(&rt, &client, &start).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.redirects.len(), 1);
        let hits = proxy.take_hits();
        assert_eq!(hits.len(), 1, "apenas um salto usa o proxy: {start}");
        assert_eq!(hits[0].uri, proxied_url);
        assert_eq!(hits[0].auth, [PROXY_CREDENTIAL]);
    }
    let seen = seen.lock().unwrap();
    let expected = [
        "/entra-na-excecao",
        "/direto",
        "/sai-da-excecao",
        "/via-proxy",
    ];
    assert_eq!(*seen, expected.map(|path| (path.to_string(), false)));
}

#[test]
fn stalled_connect_and_limits_with_proxy() {
    let rt = runtime();
    let (stalled, events) = stalling_proxy();
    let stalled_options = ProxyOptions::new(stalled.base_url());
    let wait = Duration::from_secs(5);

    // Cancelar durante o CONNECT fecha a conexão com o proxy.
    let waiting = client(TlsOptions::default(), Some(stalled_options.clone()));
    let request = prepare(Method::GET, "https://destino.invalid/", vec![], None);
    let inflight = rt.spawn_send(waiting, request, CancelHandle::new());
    events.recv_timeout(wait).expect("proxy recebe o CONNECT");
    inflight.cancel();
    assert_eq!(inflight.recv().unwrap_err().kind(), ErrorKind::Cancelled);
    events.recv_timeout(wait).expect("conexão fechada");

    // O timeout de conexão cobre o CONNECT.
    let impatient = TransportClient::new(TransportOptions {
        connect_timeout: Duration::from_millis(150),
        proxy: Some(stalled_options),
        ..TransportOptions::default()
    })
    .unwrap();
    let started = Instant::now();
    let error = get(&rt, &impatient, "https://destino.invalid/").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Timeout);
    assert!(started.elapsed() < wait);

    // Timeout total e limite de corpo seguem ativos quando há proxy.
    let server = TestServer::http1(|req| async move {
        if req.uri().path() == "/slow" {
            tokio::time::sleep(Duration::from_millis(600)).await;
        }
        Response::new(full_body(vec![b'z'; 256]))
    });
    let proxy = TestProxy::start(ProxyBehaviour::default());
    // Clientes separados: o timeout curto não pode interferir no caso do corpo grande.
    for (path, timeout, kind) in [
        ("slow", Duration::from_millis(120), ErrorKind::Timeout),
        ("large", Duration::from_secs(30), ErrorKind::BodyTooLarge),
    ] {
        let constrained = TransportClient::new(TransportOptions {
            timeout,
            max_body_bytes: 64,
            proxy: Some(proxy.options()),
            ..TransportOptions::default()
        })
        .unwrap();
        let url = format!("{}/{path}", server.base_url());
        assert_eq!(get(&rt, &constrained, &url).unwrap_err().kind(), kind);
    }
}

struct MtlsFixture {
    dir: tempfile::TempDir,
    ca_der: Vec<u8>,
    identity: ClientIdentity,
    other_key_der: Vec<u8>,
}

fn generate_mtls_fixture() -> MtlsFixture {
    let (dir, ca_der, _) = generate_ca_and_server_tls(false);
    let p = dir.path();
    std::fs::write(
        p.join("client_ext.cnf"),
        "[v3_client]\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature\nextendedKeyUsage=clientAuth\n",
    )
    .expect("escrever client_ext.cnf");
    for args in [
        "req -newkey rsa:2048 -nodes -keyout client.key -out client.csr -subj /CN=myhttp-test-client",
        "x509 -req -in client.csr -CA ca.pem -CAkey ca.key -CAcreateserial -out client.pem -days 1 -extfile client_ext.cnf -extensions v3_client",
        "x509 -in client.pem -outform DER -out client.der",
        "pkcs8 -topk8 -nocrypt -in client.key -outform DER -out client_key.der",
        "genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -outform DER -out other_key.der",
    ] {
        run_openssl(p, args);
    }
    let read = |name: &str| std::fs::read(p.join(name)).expect("ler fixture mTLS");
    MtlsFixture {
        identity: ClientIdentity::new(vec![read("client.der")], read("client_key.der")),
        other_key_der: read("other_key.der"),
        ca_der,
        dir,
    }
}

#[test]
fn invalid_tls_material_fails_when_creating_the_client() {
    let fixture = generate_mtls_fixture();
    let chain = fixture.identity.certificate_chain.clone();
    let key = fixture.identity.private_key.clone();
    let with_identity = |chain: Vec<Vec<u8>>, key: Vec<u8>| {
        trust(&fixture.ca_der, Some(ClientIdentity::new(chain, key)))
    };

    for (tls, expected) in [
        (
            with_identity(chain.clone(), fixture.other_key_der.clone()),
            "não corresponde",
        ),
        (
            with_identity(chain, b"not-valid-der-key".to_vec()),
            "Chave privada",
        ),
        (with_identity(vec![], key.clone()), "não pode estar vazia"),
        (
            with_identity(vec![b"invalid-cert".to_vec()], key),
            "Certificado de cliente",
        ),
        (trust(b"invalid-ca-der", None), "Certificado raiz adicional"),
        (
            TlsOptions {
                use_native_roots: false,
                additional_root_certs: vec![],
                client_identity: None,
            },
            "Nenhum certificado raiz",
        ),
    ] {
        let error = creation_error(tls, None);
        assert_eq!(error.kind(), ErrorKind::Tls, "{expected}");
        assert!(error.message().contains(expected), "{}", error.message());
    }
}

#[test]
fn mtls_is_accepted_and_missing_or_untrusted_certificates_are_tls_errors() {
    let fixture = generate_mtls_fixture();
    let other = generate_mtls_fixture();
    let proxy = TestProxy::start(ProxyBehaviour::default());
    let rt = runtime();

    for (use_http2, version) in [(true, HttpVersion::Http2), (false, HttpVersion::Http11)] {
        let acceptor = server_acceptor(fixture.dir.path(), use_http2, Some(&fixture.ca_der));
        let server = TestServer::spawn(Some(acceptor), use_http2, |_req| async move {
            Response::new(full_body("mtls-ok"))
        });
        let url = server.https_url();

        for proxy_options in [None, Some(proxy.options())] {
            let with = |identity: Option<ClientIdentity>| {
                client(trust(&fixture.ca_der, identity), proxy_options.clone())
            };
            let case = format!("{version:?}, proxy: {}", proxy_options.is_some());

            let response = get(&rt, &with(Some(fixture.identity.clone())), &url).unwrap();
            assert_eq!(response.version, version, "{case}");
            assert_eq!(response.body, b"mtls-ok");

            // Sem certificado, ou com um assinado por outra CA.
            for identity in [None, Some(other.identity.clone())] {
                let error = get(&rt, &with(identity), &url).unwrap_err();
                assert_eq!(error.kind(), ErrorKind::Tls, "{case}: {error}");
            }
        }
        // Três envios via proxy, um `CONNECT` cada.
        assert_eq!(proxy.take_hits().len(), 3);
    }
}

#[test]
fn mtls_does_not_follow_redirects_to_another_origin() {
    let fixture = generate_mtls_fixture();
    let acceptor = || server_acceptor(fixture.dir.path(), false, Some(&fixture.ca_der));
    let hits = Arc::new(Mutex::new(0));
    let counter = Arc::clone(&hits);
    let other = TestServer::spawn(Some(acceptor()), false, move |_req| {
        *counter.lock().unwrap() += 1;
        async { Response::new(full_body("outra origem")) }
    });
    let target = format!("{}/destino", other.https_url());
    let location = target.clone();
    let origin = TestServer::spawn(Some(acceptor()), false, move |req| {
        let next = if req.uri().path() == "/inicio" {
            "/mesma".to_string()
        } else {
            location.clone()
        };
        async move {
            Response::builder()
                .status(StatusCode::FOUND)
                .header("location", next)
                .body(full_body(""))
                .unwrap()
        }
    });
    let rt = runtime();

    // Com o limite já esgotado, o 3xx de outra origem ainda é devolvido.
    for max_redirects in [5, 1] {
        let client = TransportClient::new(TransportOptions {
            tls: trust(&fixture.ca_der, Some(fixture.identity.clone())),
            redirect_policy: RedirectPolicy::Follow { max_redirects },
            ..TransportOptions::default()
        })
        .unwrap();
        let url = format!("{}/inicio", origin.https_url());

        let response = get(&rt, &client, &url).unwrap();

        assert_eq!(response.status, 302);
        assert!(
            response
                .headers
                .contains(&("location".to_string(), target.clone()))
        );
        assert_eq!(response.redirects.len(), 1);
        assert_eq!(response.final_url.path(), "/mesma");
        assert_eq!(*hits.lock().unwrap(), 0);
    }
}

#[test]
fn debug_and_errors_redact_private_keys_and_proxy_credentials() {
    let secret_key_marker = b"SYNTHETIC-PRIVATE-KEY-MATERIAL-DO-NOT-PRINT".to_vec();
    // Com e sem esquema: `usuario:senha@host` seria lido pelo parser como esquema `usuario`.
    for url in [
        "http://embedded-user:embedded-pass@127.0.0.1:3128",
        "embedded-user:embedded-pass@127.0.0.1:3128",
    ] {
        let tls = TlsOptions {
            use_native_roots: true,
            additional_root_certs: vec![],
            client_identity: Some(ClientIdentity::new(
                vec![vec![0x30, 0x82, 0x01, 0x0a]],
                secret_key_marker.clone(),
            )),
        };
        let proxy = ProxyOptions::new(url).with_basic_auth("corp-proxy-user", "corp-proxy-secret");
        let options = TransportOptions {
            tls,
            proxy: Some(proxy.clone()),
            ..TransportOptions::default()
        };

        for rendered in [format!("{options:?}"), format!("{options:#?}")] {
            assert!(rendered.contains("[REDACTED]"));
            assert!(rendered.contains("127.0.0.1:3128"));
            assert!(!rendered.contains("corp-proxy-secret"));
            assert!(!rendered.contains("corp-proxy-user"));
            assert!(!rendered.contains("embedded-pass"));
            assert!(!rendered.contains("embedded-user"));
            assert!(!rendered.contains("SYNTHETIC-PRIVATE-KEY-MATERIAL"));
            assert!(!rendered.contains(&format!("{secret_key_marker:?}")));
        }

        // A URL com credenciais é rejeitada sem ecoar o segredo.
        let error = creation_error(TlsOptions::default(), Some(proxy));
        assert_eq!(error.kind(), ErrorKind::InvalidRequest);
        assert!(!error.message().contains("embedded-pass"));
        assert!(!error.message().contains("embedded-user"));
    }

    let socks = ProxyOptions::new("socks5://127.0.0.1:1080");
    let error = creation_error(TlsOptions::default(), Some(socks));
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
}

/// Lista de sufixos públicos mínima, no formato de `public_suffix_list.dat`.
const SUFFIX_LIST: &str = "// ===BEGIN ICANN DOMAINS===\ncom\nbr\ncom.br\n";

/// Define os cookies de `x-set` (separados por `|`), redireciona para `x-location` quando o
/// caminho é `/redirect` e devolve no corpo cada cabeçalho `Cookie` recebido, um por linha.
///
/// Também serve de proxy HTTP, o que permite testar domínios fictícios sem sair do loopback.
async fn cookie_handler(req: Request<Incoming>) -> Response<BoxedBody> {
    let received: Vec<&str> = req
        .headers()
        .get_all(http::header::COOKIE)
        .iter()
        .map(|value| value.to_str().unwrap())
        .collect();
    let mut response = Response::builder();
    let path = req.uri().path();
    if (path.ends_with("/set") || path == "/redirect")
        && let Some(cookies) = req.headers().get("x-set")
    {
        for cookie in cookies.to_str().unwrap().split('|') {
            response = response.header("Set-Cookie", cookie);
        }
    }
    if path == "/redirect" {
        response = response
            .status(StatusCode::FOUND)
            .header("Location", req.headers()["x-location"].clone());
    }
    response.body(full_body(received.join("\n"))).unwrap()
}

fn jar_client(jar: &CookieJar, proxy: Option<&TestServer>) -> TransportClient {
    TransportClient::new(TransportOptions {
        redirect_policy: RedirectPolicy::Follow { max_redirects: 4 },
        proxy: proxy.map(|server| ProxyOptions::new(server.base_url())),
        cookie_jar: Some(jar.clone()),
        ..TransportOptions::default()
    })
    .unwrap()
}

/// Envia um GET e devolve os cabeçalhos `Cookie` vistos pelo servidor final.
fn exchange(client: &TransportClient, url: &str, headers: Vec<(&str, &str)>) -> String {
    let request = prepare(Method::GET, url, headers, None);
    let response = runtime()
        .send_blocking(client, &request, CancelHandle::new())
        .unwrap();
    String::from_utf8(response.body).unwrap()
}

fn sent(client: &TransportClient, url: &str) -> String {
    exchange(client, url, vec![])
}

fn define(client: &TransportClient, url: &str, cookies: &str) {
    exchange(client, url, vec![("x-set", cookies)]);
}

fn names(jar: &CookieJar) -> Vec<String> {
    jar.list().into_iter().map(|cookie| cookie.name).collect()
}

#[test]
fn cookie_jars_are_isolated_and_absent_by_default() {
    let server = TestServer::http1(cookie_handler);
    let base = server.base_url();
    let (first, second) = (CookieJar::new(), CookieJar::new());
    let first_client = jar_client(&first, None);
    let second_client = jar_client(&second, None);

    define(&first_client, &format!("{base}/set"), "workspace=um");
    assert_eq!(sent(&first_client, &base), "workspace=um");
    assert_eq!(sent(&second_client, &base), "");
    assert!(second.list().is_empty());

    // Clientes que recebem clones do mesmo jar compartilham o conteúdo.
    assert_eq!(
        sent(&jar_client(&first.clone(), None), &base),
        "workspace=um"
    );
    assert_ne!(first, second);

    // Sem jar nada é guardado nem acrescentado, e o `Cookie` manual segue como foi escrito.
    let plain = client(TlsOptions::default(), None);
    assert!(plain.options().cookie_jar.is_none());
    define(&plain, &format!("{base}/set"), "solto=1");
    assert_eq!(sent(&plain, &base), "");
    assert_eq!(
        exchange(&plain, &base, vec![("cookie", "a=1"), ("cookie", "b=2")]),
        "a=1\nb=2"
    );
}

#[test]
fn cookie_path_domain_and_expiration_rules() {
    let server = TestServer::http1(cookie_handler);
    let jar = CookieJar::new();
    let client = jar_client(&jar, Some(&server));
    let origin = "http://app.exemplo.com";

    define(
        &client,
        &format!("{origin}/api/set"),
        "padrao=1|raiz=2; Path=/|alheio=3; Domain=outro.com|\
         vencido=4; Expires=Thu, 01 Jan 1970 00:00:00 GMT",
    );
    assert_eq!(names(&jar), ["raiz", "padrao"]);
    // Caminho padrão `/api`, com o mais específico enviado primeiro.
    assert_eq!(
        sent(&client, &format!("{origin}/api/x")),
        "padrao=1; raiz=2"
    );
    assert_eq!(sent(&client, &format!("{origin}/apix")), "raiz=2");
    assert_eq!(sent(&client, &format!("{origin}/outro")), "raiz=2");
    // Cookie sem `Domain` não vale para outro host.
    assert_eq!(sent(&client, "http://outro.com/api/x"), "");
    assert_eq!(sent(&client, "http://sub.app.exemplo.com/api/x"), "");

    // `Max-Age=0` apaga um cookie existente.
    define(
        &client,
        &format!("{origin}/set"),
        "raiz=; Path=/; Max-Age=0",
    );
    assert_eq!(names(&jar), ["padrao"]);

    define(
        &client,
        &format!("{origin}/set"),
        "curto=5; Path=/; Max-Age=1",
    );
    assert_eq!(sent(&client, &format!("{origin}/")), "curto=5");
    assert!(jar.list().iter().any(|cookie| cookie.expires.is_some()));
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(sent(&client, &format!("{origin}/")), "");
    assert_eq!(names(&jar), ["padrao"]);
    assert_eq!(jar.value("app.exemplo.com", "/", "curto"), None);
}

#[test]
fn secure_cookies_require_https() {
    let (_dir, ca_der, acceptor) = generate_ca_and_server_tls(true);
    let tls_server = TestServer::http2_tls(acceptor, cookie_handler);
    let server = TestServer::http1(cookie_handler);
    let jar = CookieJar::new();
    let secure_client = TransportClient::new(TransportOptions {
        tls: trust(&ca_der, None),
        cookie_jar: Some(jar.clone()),
        ..TransportOptions::default()
    })
    .unwrap();
    let https = tls_server.https_url();

    define(
        &secure_client,
        &format!("{https}/set"),
        "seguro=1; Secure; HttpOnly; Path=/|comum=2; Path=/",
    );
    // Em HTTP/2 o conjunto também chega num único cabeçalho.
    assert_eq!(sent(&secure_client, &https), "comum=2; seguro=1");
    // Mesmo em loopback, `Secure` não vai por `http`; a porta não separa cookies.
    assert_eq!(sent(&secure_client, &server.base_url()), "comum=2");

    let listed = jar.list();
    let flags: Vec<_> = listed
        .iter()
        .map(|cookie| (cookie.name.as_str(), cookie.secure, cookie.http_only))
        .collect();
    assert_eq!(flags, [("comum", false, false), ("seguro", true, true)]);
    assert_eq!(listed[0].domain, "127.0.0.1");
    assert_eq!(listed[0].path, "/");
    assert!(listed[0].host_only);
    assert_eq!(listed[0].expires, None);
}

#[test]
fn cookie_domain_needs_the_public_suffix_list() {
    let server = TestServer::http1(cookie_handler);
    let cookies = "sufixo=1; Domain=com.br|amplo=2; Domain=.exemplo.com.br|\
                   proprio=3; Domain=app.exemplo.com.br";
    let set_url = "http://app.exemplo.com.br/set";

    // Sem a lista, só `Domain` igual ao host é aceito, e sem alcançar subdomínios.
    let strict = CookieJar::new();
    let client = jar_client(&strict, Some(&server));
    define(&client, set_url, cookies);
    assert_eq!(names(&strict), ["proprio"]);
    assert!(strict.list()[0].host_only);
    assert_eq!(
        sent(&client, "http://sub.app.exemplo.com.br/"),
        "",
        "cookie só do host"
    );
    define(&client, "http://com.br/set", "raiz=4; Domain=com.br");
    assert_eq!(sent(&client, "http://outra.com.br/"), "");

    let listed = CookieJar::with_public_suffix_list(SUFFIX_LIST).unwrap();
    let client = jar_client(&listed, Some(&server));
    define(&client, set_url, cookies);
    assert_eq!(names(&listed), ["proprio", "amplo"]);
    assert_eq!(sent(&client, "http://api.exemplo.com.br/"), "amplo=2");
    assert_eq!(sent(&client, "http://loja.com.br/"), "");
    // O próprio sufixo pode ter cookie, restrito a ele.
    define(&client, "http://com.br/set", "raiz=4; Domain=com.br");
    assert_eq!(sent(&client, "http://com.br/"), "raiz=4");
    assert_eq!(sent(&client, "http://loja.com.br/"), "");

    let error = CookieJar::with_public_suffix_list("isto não é uma lista").unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
}

#[test]
fn redirects_store_and_send_cookies_on_every_hop() {
    let server = TestServer::http1(cookie_handler);
    let other = TestServer::http1(cookie_handler);
    let jar = CookieJar::new();
    let client = jar_client(&jar, None);
    let destination = format!("{}/fim", other.base_url());

    // Outra porta é outra origem: o `Cookie` manual some, mas o do jar (por host) segue.
    let received = exchange(
        &client,
        &format!("{}/redirect", server.base_url()),
        vec![
            ("x-set", "sessao=nova; Path=/"),
            ("x-location", &destination),
            ("cookie", "manual=1"),
        ],
    );
    assert_eq!(received, "sessao=nova");

    // Entre hosts, cada salto leva só os cookies do próprio destino.
    let proxy = TestServer::http1(cookie_handler);
    let jar = CookieJar::new();
    let client = jar_client(&jar, Some(&proxy));
    define(&client, "http://b.exemplo.com/set", "destino=b; Path=/");
    let hop = |location| vec![("x-set", "origem=a; Path=/"), ("x-location", location)];
    let received = exchange(
        &client,
        "http://a.exemplo.com/redirect",
        hop("http://b.exemplo.com/fim"),
    );
    assert_eq!(received, "destino=b");
    assert_eq!(sent(&client, "http://a.exemplo.com/"), "origem=a");

    // O 3xx devolvido sem ser seguido também guarda o `Set-Cookie`.
    let jar = CookieJar::new();
    let no_follow = TransportClient::new(TransportOptions {
        cookie_jar: Some(jar.clone()),
        ..TransportOptions::default()
    })
    .unwrap();
    let url = format!("{}/redirect", server.base_url());
    exchange(&no_follow, &url, hop("/fim"));
    assert_eq!(names(&jar), ["origem"]);
}

#[test]
fn manual_host_for_another_host_leaves_the_jar_out_of_the_hop() {
    let proxy = TestServer::http1(cookie_handler);

    // O proxy em loopback atende os dois hosts, sem depender de IPv6 na máquina.
    for (origin, same, different) in [
        (
            "http://app.exemplo.com",
            vec!["app.exemplo.com", "APP.Exemplo.COM:8443"],
            vec!["outro.exemplo.com", "sub.app.exemplo.com:80", ""],
        ),
        (
            "http://[::1]:8080",
            vec!["[::1]", "[::1]:9090", "[0:0:0:0:0:0:0:1]:8080"],
            vec!["[::2]:8080", "localhost:8080"],
        ),
    ] {
        let jar = CookieJar::new();
        let client = jar_client(&jar, Some(&proxy));
        let set_url = format!("{origin}/set");
        define(&client, &set_url, "base=1; Path=/");

        for host in same {
            let received = exchange(
                &client,
                &set_url,
                vec![("host", host), ("x-set", "igual=2; Path=/")],
            );
            assert!(received.contains("base=1"), "envia com Host {host}");
            assert!(
                jar.remove(&jar.list()[0].domain, "/", "igual"),
                "guarda com Host {host}"
            );
        }

        for host in different {
            let received = exchange(
                &client,
                &set_url,
                vec![("host", host), ("x-set", "alheio=3; Path=/")],
            );
            assert_eq!(received, "", "não envia com Host {host}");
            assert_eq!(names(&jar), ["base"], "não guarda com Host {host}");
            // O `Cookie` manual segue como foi escrito.
            assert_eq!(
                exchange(&client, &set_url, vec![("host", host), ("cookie", "m=1")]),
                "m=1"
            );
        }
    }

    // A regra é reavaliada a cada salto: o mesmo `Host` vale no primeiro e não no segundo.
    let jar = CookieJar::new();
    let client = jar_client(&jar, Some(&proxy));
    define(&client, "http://a.exemplo.com/set", "origem=a; Path=/");
    define(&client, "http://b.exemplo.com/set", "destino=b; Path=/");
    let received = exchange(
        &client,
        "http://a.exemplo.com/redirect",
        vec![
            ("host", "a.exemplo.com"),
            ("x-set", "primeiro=1; Path=/"),
            ("x-location", "http://b.exemplo.com/set"),
        ],
    );
    assert_eq!(received, "");
    assert_eq!(
        sent(&client, "http://a.exemplo.com/"),
        "origem=a; primeiro=1"
    );
    assert_eq!(sent(&client, "http://b.exemplo.com/"), "destino=b");
}

#[test]
fn manual_cookie_takes_precedence_over_the_jar() {
    let server = TestServer::http1(cookie_handler);
    let base = server.base_url();
    let jar = CookieJar::new();
    let client = jar_client(&jar, None);
    define(&client, &format!("{base}/set"), "a=jar|b=jar");

    let received = exchange(
        &client,
        &base,
        vec![("cookie", "a=manual; "), ("cookie", "c=manual")],
    );
    assert_eq!(received, "a=manual; c=manual; b=jar");
    // A precedência vale só para a requisição: o jar não muda.
    assert_eq!(sent(&client, &base), "a=jar; b=jar");

    // No redirecionamento da mesma origem, o manual continua e não se duplica.
    let received = exchange(
        &client,
        &format!("{base}/redirect"),
        vec![("x-location", "/fim"), ("cookie", "a=manual")],
    );
    assert_eq!(received, "a=manual; b=jar");
}

#[test]
fn cookie_jar_can_be_disabled_and_emptied() {
    let server = TestServer::http1(cookie_handler);
    let base = server.base_url();
    let jar = CookieJar::new();
    let client = jar_client(&jar, None);
    define(&client, &format!("{base}/set"), "a=1|b=2|c=3");

    jar.set_enabled(false);
    assert!(!jar.is_enabled());
    define(&client, &format!("{base}/set"), "d=4|a=trocado");
    assert_eq!(sent(&client, &base), "");
    assert_eq!(
        exchange(&client, &base, vec![("cookie", "m=1"), ("cookie", "n=2")]),
        "m=1\nn=2"
    );
    assert_eq!(names(&jar), ["a", "b", "c"]);
    assert_eq!(jar.value("127.0.0.1", "/", "a").as_deref(), Some("1"));

    jar.set_enabled(true);
    assert_eq!(sent(&client, &base), "a=1; b=2; c=3");

    assert!(jar.remove("127.0.0.1", "/", "b"));
    assert!(!jar.remove("127.0.0.1", "/", "b"));
    assert_eq!(sent(&client, &base), "a=1; c=3");

    jar.clear();
    assert!(jar.list().is_empty());
    assert_eq!(sent(&client, &base), "");
}

#[test]
fn cookie_json_round_trip_keeps_only_persistent_cookies_and_reapplies_rules() {
    let server = TestServer::http1(cookie_handler);
    let jar = CookieJar::with_public_suffix_list(SUFFIX_LIST).unwrap();
    let client = jar_client(&jar, Some(&server));
    define(
        &client,
        "http://app.exemplo.com.br/set",
        "sessao=s; Path=/|host=h; Path=/; Max-Age=600; Secure; HttpOnly|\
         amplo=d; Path=/; Max-Age=600; Domain=exemplo.com.br",
    );
    let json = jar.to_json().unwrap();
    assert!(!json.contains("sessao"));
    let persistent: Vec<_> = jar
        .list()
        .into_iter()
        .filter(|cookie| cookie.expires.is_some())
        .collect();
    assert_eq!(persistent.len(), 2);

    let restored = CookieJar::with_public_suffix_list(SUFFIX_LIST).unwrap();
    restored.load_json(&json).unwrap();
    let loaded = restored.list();
    assert_eq!(loaded.len(), 2);
    for (before, after) in persistent.iter().zip(&loaded) {
        assert_eq!(
            (&before.domain, &before.path, &before.name),
            (&after.domain, &after.path, &after.name)
        );
        assert_eq!(
            (before.host_only, before.secure, before.http_only),
            (after.host_only, after.secure, after.http_only)
        );
    }
    assert_eq!(
        restored.value("app.exemplo.com.br", "/", "host").as_deref(),
        Some("h")
    );

    // Sem a lista, o cookie de domínio não é carregado.
    let strict = CookieJar::new();
    strict.load_json(&json).unwrap();
    assert_eq!(names(&strict), ["host"]);

    // Uma lista que passou a tratar o domínio como sufixo restringe o cookie ao próprio nome.
    let newer =
        CookieJar::with_public_suffix_list(&format!("{SUFFIX_LIST}exemplo.com.br\n")).unwrap();
    newer.load_json(&json).unwrap();
    let narrowed = jar_client(&newer, Some(&server));
    assert_eq!(sent(&narrowed, "http://api.exemplo.com.br/"), "");

    // Conteúdo inválido não altera o jar nem aparece no erro.
    let broken = json.replace('{', "[");
    let error = restored.load_json(&broken).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
    assert!(!error.message().contains("host=h"));
    assert_eq!(restored.list().len(), 2);
}

#[test]
fn cookie_debug_output_has_no_values() {
    let server = TestServer::http1(cookie_handler);
    let jar = CookieJar::new();
    let client = jar_client(&jar, None);
    define(
        &client,
        &format!("{}/set", server.base_url()),
        "token=VALOR-SECRETO; Max-Age=600",
    );
    assert_eq!(
        jar.value("127.0.0.1", "/", "token").as_deref(),
        Some("VALOR-SECRETO")
    );

    for rendered in [
        format!("{jar:?}"),
        format!("{jar:#?}"),
        format!("{:?}", jar.list()),
        format!("{:?}", client.options()),
    ] {
        assert!(!rendered.contains("VALOR-SECRETO"), "{rendered}");
    }
}
