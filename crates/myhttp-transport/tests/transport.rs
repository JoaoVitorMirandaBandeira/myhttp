use std::collections::BTreeMap;
use std::io::BufReader;
use std::net::SocketAddr;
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
    CancelHandle, ErrorKind, HttpRuntime, HttpVersion, RedirectPolicy, TlsOptions, TransportClient,
    TransportOptions,
};
use rustls::pki_types::CertificateDer;
use tokio::net::TcpListener;
use tokio::sync::{mpsc, oneshot};
use tokio_rustls::TlsAcceptor;
use url::Url;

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
        let (addr_tx, addr_rx) = std::sync::mpsc::channel();
        let (shutdown_tx, mut shutdown_rx) = oneshot::channel::<()>();
        let handler = Arc::new(handler);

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
                            let handler = Arc::clone(&handler);
                            let tls = tls.clone();
                            tokio::spawn(async move {
                                let svc = service_fn(move |req| {
                                    let handler = Arc::clone(&handler);
                                    async move { Ok::<_, std::convert::Infallible>(handler(req).await) }
                                });
                                if let Some(acceptor) = tls {
                                    let Ok(tls_stream) = acceptor.accept(stream).await else { return };
                                    let io = TokioIo::new(tls_stream);
                                    if use_http2 {
                                        let _ = http2::Builder::new(TokioExecutor::new())
                                            .serve_connection(io, svc)
                                            .await;
                                    } else {
                                        let _ = http1::Builder::new()
                                            .serve_connection(io, svc)
                                            .await;
                                    }
                                } else {
                                    let io = TokioIo::new(stream);
                                    let _ = http1::Builder::new()
                                        .serve_connection(io, svc)
                                        .await;
                                }
                            });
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

fn generate_ca_and_server_tls(alpn_h2: bool) -> (tempfile::TempDir, Vec<u8>, TlsAcceptor) {
    let dir = tempfile::tempdir().expect("tempdir para certs");
    let p = dir.path();

    let run_openssl = |args: &[&str]| {
        let out = Command::new("openssl")
            .args(args)
            .output()
            .expect("executar openssl");
        assert!(
            out.status.success(),
            "openssl {:?} falhou: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    let ca_key = p.join("ca.key");
    let ca_pem = p.join("ca.pem");
    let ca_der = p.join("ca.der");
    let srv_key = p.join("srv.key");
    let srv_csr = p.join("srv.csr");
    let srv_pem = p.join("srv.pem");
    let ext_cfg = p.join("ext.cnf");

    std::fs::write(
        &ext_cfg,
        "[v3_req]\nbasicConstraints=CA:FALSE\nkeyUsage=digitalSignature,keyEncipherment\nextendedKeyUsage=serverAuth\nsubjectAltName=IP:127.0.0.1,DNS:localhost\n",
    )
    .expect("escrever ext.cnf");

    run_openssl(&[
        "req",
        "-x509",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        ca_key.to_str().unwrap(),
        "-out",
        ca_pem.to_str().unwrap(),
        "-days",
        "1",
        "-subj",
        "/CN=myhttp-test-ca",
    ]);
    run_openssl(&[
        "x509",
        "-in",
        ca_pem.to_str().unwrap(),
        "-outform",
        "DER",
        "-out",
        ca_der.to_str().unwrap(),
    ]);
    run_openssl(&[
        "req",
        "-newkey",
        "rsa:2048",
        "-nodes",
        "-keyout",
        srv_key.to_str().unwrap(),
        "-out",
        srv_csr.to_str().unwrap(),
        "-subj",
        "/CN=127.0.0.1",
    ]);
    run_openssl(&[
        "x509",
        "-req",
        "-in",
        srv_csr.to_str().unwrap(),
        "-CA",
        ca_pem.to_str().unwrap(),
        "-CAkey",
        ca_key.to_str().unwrap(),
        "-CAcreateserial",
        "-out",
        srv_pem.to_str().unwrap(),
        "-days",
        "1",
        "-extfile",
        ext_cfg.to_str().unwrap(),
        "-extensions",
        "v3_req",
    ]);

    let ca_der_bytes = std::fs::read(&ca_der).expect("ler ca.der");
    let cert_bytes = std::fs::read(&srv_pem).expect("ler srv.pem");
    let key_bytes = std::fs::read(&srv_key).expect("ler srv.key");

    let certs: Vec<CertificateDer<'static>> =
        rustls_pemfile::certs(&mut BufReader::new(cert_bytes.as_slice()))
            .collect::<Result<_, _>>()
            .expect("parse cert pem");
    let key = rustls_pemfile::private_key(&mut BufReader::new(key_bytes.as_slice()))
        .expect("ler chave")
        .expect("chave privada presente");

    // Usa `ring` explicitamente para manter compatibilidade com o cliente sem depender de aws-lc-rs.
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let mut config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("versões TLS")
        .with_no_client_auth()
        .with_single_cert(certs, key)
        .expect("certificado de servidor");
    if alpn_h2 {
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    }

    (dir, ca_der_bytes, TlsAcceptor::from(Arc::new(config)))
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
    let options = TransportOptions {
        tls: TlsOptions {
            use_native_roots: false,
            additional_root_certs: vec![ca_der],
        },
        ..TransportOptions::default()
    };
    let tls_client = TransportClient::new(options).unwrap();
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
    let closed_port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let conn_req = prepare(
        Method::GET,
        &format!("http://127.0.0.1:{closed_port}/"),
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
