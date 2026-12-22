//! Envio de arquivo e de formulário multipart contra servidores em loopback.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use http::{HeaderMap, Version};
use myhttp_transport::{FileErrorReason, MultipartField, UploadBody};

use super::*;

const BIG: u64 = 64 * 1024 * 1024;

struct Received {
    method: Method,
    uri: String,
    version: Version,
    headers: HeaderMap,
    body: Vec<u8>,
}

type Log = Arc<Mutex<Vec<Received>>>;

async fn record(req: Request<Incoming>, log: Log) {
    let (parts, body) = req.into_parts();
    let body = body.collect().await.expect("ler corpo").to_bytes().to_vec();
    log.lock().unwrap().push(Received {
        method: parts.method,
        uri: parts.uri.to_string(),
        version: parts.version,
        headers: parts.headers,
        body,
    });
}

fn recording(log: &Log) -> impl Fn(Request<Incoming>) -> RecordFuture + Send + Sync + 'static {
    let log = Arc::clone(log);
    move |req| {
        let log = Arc::clone(&log);
        Box::pin(async move {
            record(req, log).await;
            Response::new(full_body("ok"))
        })
    }
}

type RecordFuture =
    std::pin::Pin<Box<dyn std::future::Future<Output = Response<BoxedBody>> + Send>>;

/// Conta as conexões aceitas, sem responder.
fn connection_counter() -> (TestServer, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    let server = TestServer::accepting(move |_stream| {
        seen.fetch_add(1, Ordering::SeqCst);
        async {}
    });
    (server, count)
}

fn file_in(dir: &tempfile::TempDir, name: &str, content: &[u8]) -> PathBuf {
    let path = dir.path().join(name);
    std::fs::write(&path, content).expect("escrever arquivo de teste");
    path
}

/// Arquivo esparso: grande o bastante para não caber nos buffers de rede.
fn big_file(dir: &tempfile::TempDir) -> PathBuf {
    let path = dir.path().join("grande.bin");
    std::fs::File::create(&path)
        .and_then(|file| file.set_len(BIG))
        .expect("criar arquivo grande");
    path
}

fn resize(path: &Path, length: u64) {
    std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .and_then(|file| file.set_len(length))
        .expect("redimensionar");
}

fn pattern(length: usize) -> Vec<u8> {
    (0..length).map(|index| (index % 251) as u8).collect()
}

fn text(name: &str, value: &str) -> MultipartField {
    MultipartField::Text {
        name: name.into(),
        value: value.into(),
    }
}

fn file_field(name: &str, path: &Path) -> MultipartField {
    MultipartField::File {
        name: name.into(),
        path: path.to_path_buf(),
        file_name: None,
        content_type: None,
    }
}

fn post(url: &str) -> PreparedRequest {
    prepare(Method::POST, url, vec![], None)
}

fn upload(
    client: &TransportClient,
    request: &PreparedRequest,
    body: &UploadBody,
) -> Result<HttpResponse, TransportError> {
    runtime().send_upload_blocking(client, request, body, CancelHandle::new())
}

fn default_client() -> TransportClient {
    TransportClient::new(TransportOptions::default()).expect("cliente de teste")
}

fn redirecting_client() -> TransportClient {
    TransportClient::new(TransportOptions {
        redirect_policy: RedirectPolicy::Follow { max_redirects: 3 },
        ..TransportOptions::default()
    })
    .expect("cliente de teste")
}

fn header<'a>(received: &'a Received, name: &str) -> Vec<&'a str> {
    received
        .headers
        .get_all(name)
        .iter()
        .map(|value| value.to_str().unwrap())
        .collect()
}

/// Delimitador anunciado, conferindo que há um só `Content-Type` e um `Content-Length` exato.
fn boundary_of(received: &Received) -> String {
    assert_eq!(
        header(received, "content-length"),
        [received.body.len().to_string()]
    );
    let content_type = header(received, "content-type");
    assert_eq!(content_type.len(), 1);
    content_type[0]
        .strip_prefix("multipart/form-data; boundary=")
        .expect("Content-Type multipart")
        .to_owned()
}

#[test]
fn multipart_sends_fields_and_files_byte_for_byte() {
    let dir = tempfile::tempdir().unwrap();
    let accented = file_in(&dir, "relatório \"final\".txt", b"primeiro");
    let empty = file_in(&dir, "vazio.bin", b"");
    // Maior que o bloco de leitura de 64 KiB.
    let large_content = pattern(200_000);
    let large = file_in(&dir, "grande.dat", &large_content);

    let log = Log::default();
    let server = TestServer::http1(recording(&log));
    let request = prepare(
        Method::POST,
        &format!("{}/form", server.base_url()),
        vec![
            ("content-type", "text/plain"),
            ("content-length", "3"),
            ("transfer-encoding", "chunked"),
            ("x-mantido", "sim"),
        ],
        None,
    );
    let body = UploadBody::Multipart(vec![
        text("tag", "um"),
        text("tag", "dois"),
        text("descrição \"x\"\r\ny", "linha 1\r\nlinha 2 é"),
        file_field("anexo", &accented),
        MultipartField::File {
            name: "anexo".into(),
            path: empty,
            file_name: Some("nome\ninformado\".csv".into()),
            content_type: Some("text/csv; charset=utf-8".into()),
        },
        text("vazio", ""),
        file_field("dados", &large),
    ]);

    assert_eq!(
        upload(&default_client(), &request, &body).unwrap().status,
        200
    );

    let log = log.lock().unwrap();
    let received = &log[0];
    assert_eq!(header(received, "x-mantido"), ["sim"]);
    assert!(header(received, "transfer-encoding").is_empty());
    let boundary = boundary_of(received);

    let mut expected = Vec::new();
    let mut part = |headers: &str, content: &[u8]| {
        expected.extend_from_slice(format!("--{boundary}\r\n{headers}\r\n\r\n").as_bytes());
        expected.extend_from_slice(content);
        expected.extend_from_slice(b"\r\n");
    };
    let field = |name: &str| format!("Content-Disposition: form-data; name=\"{name}\"");
    let file = |name: &str, file_name: &str, mime: &str| {
        format!(
            "{}; filename=\"{file_name}\"\r\nContent-Type: {mime}",
            field(name)
        )
    };
    part(&field("tag"), b"um");
    part(&field("tag"), b"dois");
    part(
        &field("descrição %22x%22%0D%0Ay"),
        "linha 1\r\nlinha 2 é".as_bytes(),
    );
    part(
        &file(
            "anexo",
            "relatório %22final%22.txt",
            "application/octet-stream",
        ),
        b"primeiro",
    );
    part(
        &file(
            "anexo",
            "nome%0Ainformado%22.csv",
            "text/csv; charset=utf-8",
        ),
        b"",
    );
    part(&field("vazio"), b"");
    part(
        &file("dados", "grande.dat", "application/octet-stream"),
        &large_content,
    );
    expected.extend_from_slice(format!("--{boundary}--\r\n").as_bytes());
    assert_eq!(received.body, expected);
}

#[test]
fn file_body_keeps_manual_type_and_accepts_empty_files() {
    let dir = tempfile::tempdir().unwrap();
    let content = pattern(300_000);
    let large = file_in(&dir, "grande.dat", &content);
    let empty = file_in(&dir, "vazio", b"");
    let log = Log::default();
    let server = TestServer::http1(recording(&log));
    let request = prepare(
        Method::PUT,
        &server.base_url(),
        vec![("content-type", "image/png"), ("content-length", "1")],
        None,
    );
    let rt = runtime();
    let client = default_client();

    for path in [large, empty] {
        let response = rt
            .spawn_send_upload(
                client.clone(),
                request.clone(),
                UploadBody::File(path),
                CancelHandle::new(),
            )
            .recv()
            .unwrap();
        assert_eq!(response.status, 200);
    }

    let log = log.lock().unwrap();
    assert_eq!(log[0].body, content);
    assert_eq!(header(&log[0], "content-length"), ["300000"]);
    assert!(log[1].body.is_empty());
    assert_eq!(header(&log[1], "content-length"), ["0"]);
    for received in log.iter() {
        assert_eq!(received.method, Method::PUT);
        assert_eq!(header(received, "content-type"), ["image/png"]);
    }
}

#[test]
fn uploads_over_http2_and_through_the_proxy() {
    let dir = tempfile::tempdir().unwrap();
    let content = pattern(3_000_000);
    let path = file_in(&dir, "dados.bin", &content);
    let file = UploadBody::File(path.clone());
    let form = UploadBody::Multipart(vec![text("a", "1"), file_field("f", &path)]);

    let log = Log::default();
    let (_certs, ca_der, acceptor) = generate_ca_and_server_tls(true);
    let secure = TestServer::http2_tls(acceptor, recording(&log));
    let plain = TestServer::http1(recording(&log));
    let proxy = TestProxy::start(ProxyBehaviour::default());

    let routes = [
        // HTTP/2 direto.
        (
            client(trust(&ca_der, None), None),
            secure.https_url(),
            Version::HTTP_2,
        ),
        // HTTP/2 dentro do túnel `CONNECT`.
        (
            client(trust(&ca_der, None), Some(proxy.options())),
            secure.https_url(),
            Version::HTTP_2,
        ),
        // `http` em forma absoluta pelo proxy.
        (
            client(TlsOptions::default(), Some(proxy.options())),
            plain.base_url(),
            Version::HTTP_11,
        ),
    ];
    for (client, url, version) in routes {
        for body in [&file, &form] {
            assert_eq!(upload(&client, &post(&url), body).unwrap().status, 200);
            let received = log.lock().unwrap().pop().unwrap();
            assert_eq!(received.version, version);
            if *body == file {
                assert_eq!(received.body, content);
            } else {
                let boundary = boundary_of(&received);
                assert!(
                    received
                        .body
                        .starts_with(format!("--{boundary}\r\n").as_bytes())
                );
                assert!(
                    received
                        .body
                        .ends_with(format!("\r\n--{boundary}--\r\n").as_bytes())
                );
                assert!(received.body.len() > content.len());
            }
        }
    }
    let methods: Vec<Method> = proxy.take_hits().into_iter().map(|h| h.method).collect();
    assert!(methods.contains(&Method::CONNECT) && methods.contains(&Method::POST));
}

#[test]
fn redirects_reopen_the_files_or_drop_the_body() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dados");
    let log = Log::default();
    let recorded = Arc::clone(&log);
    let file = path.clone();
    let server = TestServer::http1(move |req| {
        let recorded = Arc::clone(&recorded);
        let file = file.clone();
        async move {
            let target = req.uri().path().to_owned();
            // O corpo é lido por inteiro antes da resposta.
            record(req, recorded).await;
            let status = match target.as_str() {
                "/307" => 307,
                "/308" => 308,
                "/302" => 302,
                _ => return Response::new(full_body("fim")),
            };
            // Prova a reabertura: o segundo salto vê o conteúdo e o tamanho novos.
            std::fs::write(&file, b"segundo conteudo, maior").unwrap();
            Response::builder()
                .status(status)
                .header("location", "/fim")
                .body(full_body(""))
                .unwrap()
        }
    });
    let client = redirecting_client();

    for status in [307, 308] {
        for multipart in [false, true] {
            std::fs::write(&path, b"primeiro").unwrap();
            let body = if multipart {
                UploadBody::Multipart(vec![file_field("f", &path)])
            } else {
                UploadBody::File(path.clone())
            };
            let url = format!("{}/{status}", server.base_url());
            assert_eq!(upload(&client, &post(&url), &body).unwrap().status, 200);
            let hops = std::mem::take(&mut *log.lock().unwrap());
            assert_eq!(hops.len(), 2);
            for (hop, content) in hops.iter().zip(["primeiro", "segundo conteudo, maior"]) {
                assert_eq!(hop.method, Method::POST);
                if multipart {
                    boundary_of(hop);
                    assert!(String::from_utf8_lossy(&hop.body).contains(content));
                } else {
                    assert_eq!(hop.body, content.as_bytes());
                }
            }
        }
    }

    std::fs::write(&path, b"primeiro").unwrap();
    let body = UploadBody::Multipart(vec![file_field("f", &path)]);
    let url = format!("{}/302", server.base_url());
    let request = prepare(
        Method::POST,
        &url,
        vec![
            ("content-type", "text/plain"),
            ("content-length", "3"),
            ("transfer-encoding", "chunked"),
        ],
        None,
    );
    assert_eq!(upload(&client, &request, &body).unwrap().status, 200);
    let log = log.lock().unwrap();
    assert_eq!(log[1].method, Method::GET);
    assert_eq!(log[1].uri, "/fim");
    assert!(log[1].body.is_empty());
    assert!(header(&log[1], "content-type").is_empty());
    assert!(header(&log[1], "transfer-encoding").is_empty());
    assert!(matches!(
        header(&log[1], "content-length").as_slice(),
        [] | ["0"]
    ));
}

#[test]
fn redirects_to_another_origin_do_not_resend_the_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("dados");
    let log = Log::default();
    let other = TestServer::http1(recording(&log));
    let location = format!("{}/fim", other.base_url());
    let file = path.clone();
    let server = TestServer::http1(move |req| {
        let location = location.clone();
        let file = file.clone();
        async move {
            let status: u16 = req.uri().path()[1..].parse().expect("status no caminho");
            req.into_body().collect().await.expect("ler corpo");
            // Reabrir o arquivo passaria a falhar.
            let _ = std::fs::remove_file(&file);
            Response::builder()
                .status(status)
                .header("location", location)
                .body(full_body(""))
                .unwrap()
        }
    });
    let client = redirecting_client();

    for (method, status) in [
        (Method::POST, 307),
        (Method::POST, 308),
        (Method::PUT, 301),
        (Method::PUT, 302),
    ] {
        for multipart in [false, true] {
            std::fs::write(&path, b"segredo").unwrap();
            let body = if multipart {
                UploadBody::Multipart(vec![file_field("f", &path)])
            } else {
                UploadBody::File(path.clone())
            };
            let url = format!("{}/{status}", server.base_url());
            let request = prepare(method.clone(), &url, vec![], None);
            let response = upload(&client, &request, &body).unwrap();
            assert_eq!(response.status, status);
            assert!(response.redirects.is_empty());
            assert!(log.lock().unwrap().is_empty());
        }
    }

    // Sem o corpo, o redirecionamento é seguido.
    std::fs::write(&path, b"segredo").unwrap();
    let url = format!("{}/302", server.base_url());
    let response = upload(&client, &post(&url), &UploadBody::File(path.clone())).unwrap();
    assert_eq!(response.status, 200);
    let received = log.lock().unwrap().pop().unwrap();
    assert_eq!(received.method, Method::GET);
    assert!(received.body.is_empty());

    // O envio sem arquivo continua levando o corpo a outra origem.
    let url = format!("{}/307", server.base_url());
    let request = prepare(Method::POST, &url, vec![], Some(b"comum"));
    let response = runtime()
        .send_blocking(&client, &request, CancelHandle::new())
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(log.lock().unwrap()[0].body, b"comum");
}

#[test]
fn head_uploads_are_rejected_before_opening_files_or_connecting() {
    let dir = tempfile::tempdir().unwrap();
    let (server, connections) = connection_counter();
    let request = prepare(Method::HEAD, &server.base_url(), vec![], None);
    let missing = dir.path().join("sumiu");

    for body in [
        UploadBody::File(missing.clone()),
        UploadBody::Multipart(vec![file_field("f", &missing)]),
    ] {
        let error = upload(&default_client(), &request, &body).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidRequest);
        // Um erro de arquivo indicaria que houve tentativa de abri-lo.
        assert!(error.file_error().is_none());
    }
    assert_eq!(connections.load(Ordering::SeqCst), 0);
}

#[test]
fn unusable_files_fail_before_connecting() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let present = file_in(&dir, "existe", b"conteudo");
    let missing = dir.path().join("sumiu");
    let locked = file_in(&dir, "trancado", b"x");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    // Abrir um FIFO para leitura bloquearia: ele tem de ser recusado antes.
    let fifo = dir.path().join("fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("executar mkfifo")
            .success()
    );

    let mut cases = vec![
        (missing, FileErrorReason::NotFound),
        (dir.path().to_path_buf(), FileErrorReason::NotRegularFile),
        (fifo, FileErrorReason::NotRegularFile),
    ];
    // Quem executa como `root` lê o arquivo mesmo sem permissão.
    if std::fs::File::open(&locked).is_err() {
        cases.push((locked, FileErrorReason::PermissionDenied));
    }

    let (server, connections) = connection_counter();
    let client = default_client();
    let request = post(&server.base_url());
    for (path, reason) in cases {
        for body in [
            UploadBody::File(path.clone()),
            UploadBody::Multipart(vec![file_field("a", &present), file_field("b", &path)]),
        ] {
            let error = upload(&client, &request, &body).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::InvalidRequest);
            let file = error.file_error().expect("erro de arquivo");
            assert_eq!(file.path(), path);
            assert_eq!(file.reason(), reason);
            assert!(error.message().contains(&*path.to_string_lossy()));
        }
    }

    let invalid_mime = UploadBody::Multipart(vec![MultipartField::File {
        name: "a".into(),
        path: present.clone(),
        file_name: None,
        content_type: Some("texto\r\nX-Injetado: 1".into()),
    }]);
    let error = upload(&client, &request, &invalid_mime).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);
    assert!(error.file_error().is_none());

    let with_body = prepare(Method::POST, &server.base_url(), vec![], Some(b"x"));
    let error = upload(&client, &with_body, &UploadBody::File(present)).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidRequest);

    assert_eq!(connections.load(Ordering::SeqCst), 0);
}

/// Altera o arquivo depois de receber o início do corpo e informa quanto chegou.
fn resizing(
    path: PathBuf,
    new_length: u64,
    totals: std::sync::mpsc::Sender<u64>,
) -> impl Fn(Request<Incoming>) -> RecordFuture + Send + Sync + 'static {
    move |req| {
        let path = path.clone();
        let totals = totals.clone();
        Box::pin(async move {
            let mut body = req.into_body();
            let mut total = 0;
            while let Some(Ok(frame)) = body.frame().await {
                if total == 0 {
                    resize(&path, new_length);
                }
                total += frame.data_ref().map_or(0, |data| data.len() as u64);
            }
            let _ = totals.send(total);
            Response::new(full_body("ok"))
        })
    }
}

#[test]
fn files_that_change_size_during_the_upload_are_reported() {
    let (_certs, ca_der, _) = generate_ca_and_server_tls(true);

    for new_length in [1024, BIG + 1] {
        for route in ["http1", "http2", "proxy"] {
            for multipart in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let path = big_file(&dir);
                let (totals_tx, totals) = std::sync::mpsc::channel();
                let handler = resizing(path.clone(), new_length, totals_tx);
                let (server, client, url) = match route {
                    "http2" => {
                        let server = TestServer::http2_tls(
                            server_acceptor(_certs.path(), true, None),
                            handler,
                        );
                        let url = server.https_url();
                        (server, client(trust(&ca_der, None), None), url)
                    }
                    "proxy" => {
                        // O próprio servidor faz o papel de proxy `http`.
                        let server = TestServer::http1(handler);
                        let proxy = ProxyOptions::new(server.base_url());
                        let client = client(TlsOptions::default(), Some(proxy));
                        (server, client, "http://destino.exemplo/".to_owned())
                    }
                    _ => {
                        let server = TestServer::http1(handler);
                        let url = server.base_url();
                        (server, default_client(), url)
                    }
                };
                let body = if multipart {
                    UploadBody::Multipart(vec![file_field("f", &path), text("a", "1")])
                } else {
                    UploadBody::File(path.clone())
                };

                let error = upload(&client, &post(&url), &body).unwrap_err();
                let case = format!("{route}, multipart {multipart}, novo tamanho {new_length}");
                let file = error
                    .file_error()
                    .unwrap_or_else(|| panic!("{case}: {error}"));
                assert_eq!(file.reason(), FileErrorReason::SizeChanged, "{case}");
                assert_eq!(file.path(), path);
                // O servidor vê o envio terminar incompleto, sem ficar esperando.
                let received = totals
                    .recv_timeout(Duration::from_secs(10))
                    .unwrap_or_else(|_| panic!("{case}: servidor pendurado"));
                assert!(received < BIG + 200, "{case}: {received}");
                drop(server);
            }
        }
    }
}

/// Indica se este processo tem `path` aberto.
fn is_open(path: &Path) -> bool {
    let path = std::fs::canonicalize(path).expect("caminho do arquivo");
    std::fs::read_dir("/proc/self/fd")
        .expect("listar descritores")
        .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
        .any(|target| target == path)
}

fn wait_until_closed(path: &Path, case: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while is_open(path) {
        assert!(Instant::now() < deadline, "{case}: arquivo continua aberto");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct Stalled {
    /// Disparado quando o começo do corpo chega.
    started: std::sync::mpsc::Receiver<()>,
    /// Libera o servidor para voltar a ler.
    resume: Arc<tokio::sync::Notify>,
    /// Total recebido ao fim do corpo.
    total: std::sync::mpsc::Receiver<u64>,
}

/// Lê o começo do corpo e para até `resume`. Com `respond_early`, responde nesse momento.
fn stalling(
    respond_early: bool,
) -> (
    impl Fn(Request<Incoming>) -> RecordFuture + Send + Sync + 'static,
    Stalled,
) {
    let (started_tx, started) = std::sync::mpsc::channel();
    let (total_tx, total) = std::sync::mpsc::channel();
    let resume = Arc::new(tokio::sync::Notify::new());
    let resumed = Arc::clone(&resume);
    let handler = move |req: Request<Incoming>| -> RecordFuture {
        let started_tx = started_tx.clone();
        let total_tx = total_tx.clone();
        let resumed = Arc::clone(&resumed);
        Box::pin(async move {
            let mut body = req.into_body();
            let first = body.frame().await.expect("início").expect("início");
            let mut total = first.data_ref().map_or(0, |data| data.len() as u64);
            let _ = started_tx.send(());
            let rest = async move {
                resumed.notified().await;
                while let Some(Ok(frame)) = body.frame().await {
                    total += frame.data_ref().map_or(0, |data| data.len() as u64);
                }
                let _ = total_tx.send(total);
            };
            if respond_early {
                tokio::spawn(rest);
            } else {
                // Sobrevive ao cancelamento da tarefa da requisição.
                let _ = tokio::spawn(rest).await;
            }
            Response::new(full_body("cedo"))
        })
    };
    (
        handler,
        Stalled {
            started,
            resume,
            total,
        },
    )
}

#[test]
fn cancellation_and_timeout_stop_the_upload_and_close_the_file() {
    let (certs, ca_der, _) = generate_ca_and_server_tls(true);
    let rt = runtime();

    for http2 in [false, true] {
        for timeout in [false, true] {
            let case = format!("http2 {http2}, por tempo limite {timeout}");
            let dir = tempfile::tempdir().unwrap();
            let path = big_file(&dir);
            let (handler, stalled) = stalling(false);
            let mut options = TransportOptions::default();
            if timeout {
                options.timeout = Duration::from_millis(1500);
            }
            let (server, url) = if http2 {
                options.tls = trust(&ca_der, None);
                let server =
                    TestServer::http2_tls(server_acceptor(certs.path(), true, None), handler);
                let url = server.https_url();
                (server, url)
            } else {
                let server = TestServer::http1(handler);
                let url = server.base_url();
                (server, url)
            };
            let client = TransportClient::new(options).unwrap();
            let cancel = CancelHandle::new();
            let sending = rt.spawn_send_upload(
                client.clone(),
                post(&url),
                UploadBody::Multipart(vec![file_field("f", &path)]),
                cancel.clone(),
            );
            stalled
                .started
                .recv_timeout(Duration::from_secs(5))
                .expect("envio iniciado");
            // Com tempo limite, o prazo pode vencer a qualquer momento a partir daqui.
            if !timeout {
                assert!(is_open(&path), "{case}");
                cancel.cancel();
            }

            let error = sending.recv().unwrap_err();
            let expected = if timeout {
                ErrorKind::Timeout
            } else {
                ErrorKind::Cancelled
            };
            assert_eq!(error.kind(), expected, "{case}");
            // Antes de o servidor voltar a ler.
            wait_until_closed(&path, &case);

            stalled.resume.notify_one();
            let total = stalled
                .total
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|_| panic!("{case}: servidor pendurado"));
            assert!(total < BIG, "{case}: {total}");
            drop(server);
        }
    }
}

#[test]
fn early_response_abandons_the_rest_of_the_upload() {
    let (certs, ca_der, _) = generate_ca_and_server_tls(true);
    let rt = runtime();

    for http2 in [false, true] {
        let case = format!("resposta antecipada, http2 {http2}");
        let dir = tempfile::tempdir().unwrap();
        let path = big_file(&dir);
        let (handler, stalled) = stalling(true);
        let (server, client, url) = if http2 {
            let server = TestServer::http2_tls(server_acceptor(certs.path(), true, None), handler);
            let url = server.https_url();
            (server, client(trust(&ca_der, None), None), url)
        } else {
            let server = TestServer::http1(handler);
            let url = server.base_url();
            (server, default_client(), url)
        };

        let response = rt
            .send_upload_blocking(
                &client,
                &post(&url),
                &UploadBody::File(path.clone()),
                CancelHandle::new(),
            )
            .unwrap_or_else(|error| panic!("{case}: {error}"));

        assert_eq!(response.body, b"cedo", "{case}");
        wait_until_closed(&path, &case);
        stalled.resume.notify_one();
        let total = stalled
            .total
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("{case}: servidor pendurado"));
        assert!(total < BIG, "{case}: {total}");
        drop(server);
    }
}
