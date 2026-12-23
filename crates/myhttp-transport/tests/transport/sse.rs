//! Respostas `text/event-stream` entregues em partes, contra servidores em loopback.

use std::future::Future;
use std::sync::{Arc, Mutex};

use myhttp_transport::{Delivery, SseEvent, UploadBody};

use super::*;

/// Pedaços da resposta: pausa antes de cada um, em milissegundos, e o texto dele.
const CHUNKS: &[(u64, &str)] = &[
    (0, "data: um\n\n"),
    (150, "event: dois\nid: 2\ndata: {\"a\":\n"),
    (150, "data: 2}\n\n"),
    (150, "data: quatro\n\n"),
];

#[derive(Clone, Copy)]
enum Ending {
    /// Fim normal do corpo chunked.
    Finish,
    /// Nada mais chega, e a conexão fica aberta.
    Silence,
    /// A conexão fecha no meio do corpo, sem o fim chunked.
    Drop,
}

/// Servidor cru: responde com `status` e `text/event-stream` em partes chunked, com pausas.
fn sse_server(status: &'static str, chunks: &'static [(u64, &str)], ending: Ending) -> TestServer {
    TestServer::accepting(move |mut stream: TcpStream| async move {
        let mut request = [0_u8; 4096];
        let _ = stream.read(&mut request).await;
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/event-stream; charset=utf-8\r\n\
             Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        if stream.write_all(head.as_bytes()).await.is_err() {
            return;
        }
        for (pause, text) in chunks {
            tokio::time::sleep(Duration::from_millis(*pause)).await;
            let frame = format!("{:x}\r\n{text}\r\n", text.len());
            if stream.write_all(frame.as_bytes()).await.is_err() {
                return;
            }
        }
        match ending {
            Ending::Finish => {
                let _ = stream.write_all(b"0\r\n\r\n").await;
            }
            Ending::Silence => tokio::time::sleep(Duration::from_secs(30)).await,
            Ending::Drop => {}
        }
    })
}

fn block<F: Future>(future: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime de teste")
        .block_on(future)
}

/// Guarda os eventos recebidos. Devolve a lista e o callback que os alimenta.
fn recorder() -> (
    Arc<Mutex<Vec<SseEvent>>>,
    impl FnMut(SseEvent) + Send + 'static,
) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&seen);
    (seen, move |event| {
        sink.lock().expect("lista de eventos").push(event)
    })
}

fn client(timeout_ms: u64) -> TransportClient {
    TransportClient::new(TransportOptions {
        timeout: Duration::from_millis(timeout_ms),
        ..TransportOptions::default()
    })
    .expect("cliente de teste")
}

fn stream_of(delivery: Delivery) -> myhttp_transport::EventStream {
    match delivery {
        Delivery::Stream(stream) => stream,
        Delivery::Complete(response) => panic!("resposta comum inesperada: {}", response.status),
    }
}

#[test]
fn stream_passa_do_limite_total_e_entrega_cada_evento() {
    let server = sse_server("200 OK", CHUNKS, Ending::Finish);
    let rt = runtime();
    let (seen, on_event) = recorder();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);

    let started = Instant::now();
    let delivery = block(
        rt.spawn_events(client(300), req, None, CancelHandle::new(), on_event)
            .recv_async(),
    )
    .expect("cabeçalhos antes do limite");
    let stream = stream_of(delivery);
    assert_eq!(stream.head.status, 200);
    assert_eq!(stream.head.body.len(), 0);
    let end = block(stream.finished());
    assert!(end.error.is_none(), "fim normal esperado: {:?}", end.error);
    assert_eq!(end.rest, "");

    // O corpo levou mais que o limite total de 300 ms e mesmo assim chegou inteiro.
    assert!(started.elapsed() > Duration::from_millis(300));
    assert!(end.total > Duration::from_millis(300));
    let events = seen.lock().unwrap().clone();
    let data: Vec<&str> = events.iter().map(|event| event.data.as_str()).collect();
    assert_eq!(data, ["um", "{\"a\":\n2}", "quatro"]);
    assert_eq!(events[1].event, "dois");
    assert_eq!(events[1].id.as_deref(), Some("2"));
    assert_eq!(events[2].id.as_deref(), Some("2"));
    let sent: u64 = CHUNKS.iter().map(|(_, text)| text.len() as u64).sum();
    assert_eq!(end.received_bytes, sent);
}

#[test]
fn espera_pelos_cabecalhos_ainda_da_timeout() {
    let server = TestServer::http1(|_req| async move {
        tokio::time::sleep(Duration::from_millis(800)).await;
        Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(full_body("data: tarde\n\n"))
            .unwrap()
    });
    let rt = runtime();
    let (seen, on_event) = recorder();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);
    let err = block(
        rt.spawn_events(client(120), req, None, CancelHandle::new(), on_event)
            .recv_async(),
    )
    .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Timeout);
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn corpo_comum_lento_ainda_da_timeout_no_envio_normal() {
    let server = sse_server("200 OK", CHUNKS, Ending::Silence);
    let rt = runtime();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);
    // Com `send`, o stream não é entregue em partes: o corpo conta para o limite total.
    let err = rt
        .send_blocking(&client(300), &req, CancelHandle::new())
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Timeout);
}

#[test]
fn send_comum_continua_lendo_o_stream_inteiro() {
    let server = sse_server("200 OK", CHUNKS, Ending::Finish);
    let rt = runtime();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);
    let response = rt
        .send_blocking(&client(5_000), &req, CancelHandle::new())
        .expect("resposta comum");
    let expected: String = CHUNKS.iter().map(|(_, text)| *text).collect();
    assert_eq!(response.body, expected.as_bytes());
    assert_eq!(
        response.content_type.as_deref(),
        Some("text/event-stream; charset=utf-8")
    );
}

#[test]
fn status_de_erro_com_event_stream_segue_como_resposta_comum() {
    let server = TestServer::http1(|_req| async move {
        Response::builder()
            .status(404)
            .header("content-type", "text/event-stream")
            .body(full_body("erro"))
            .unwrap()
    });
    let rt = runtime();
    let (seen, on_event) = recorder();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);
    let delivery = block(
        rt.spawn_events(client(5_000), req, None, CancelHandle::new(), on_event)
            .recv_async(),
    )
    .expect("resposta comum");
    match delivery {
        Delivery::Complete(response) => {
            assert_eq!(response.status, 404);
            assert_eq!(response.body, b"erro");
        }
        Delivery::Stream(_) => panic!("404 não deve virar stream"),
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn cancelar_com_servidor_em_silencio_mantem_o_que_chegou() {
    let server = sse_server("200 OK", &[(0, "data: primeiro\n\n")], Ending::Silence);
    let rt = runtime();
    let (seen, on_event) = recorder();
    let cancel = CancelHandle::new();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);
    let stream = stream_of(
        block(
            rt.spawn_events(client(5_000), req, None, cancel.clone(), on_event)
                .recv_async(),
        )
        .expect("cabeçalhos"),
    );

    let waited = Instant::now();
    while seen.lock().unwrap().is_empty() {
        assert!(
            waited.elapsed() < Duration::from_secs(5),
            "evento não chegou"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    cancel.cancel();
    let started = Instant::now();
    let end = block(stream.finished());
    let err = end.error.expect("cancelado deve dizer o motivo");
    assert_eq!(err.kind(), ErrorKind::Cancelled);
    assert!(started.elapsed() < Duration::from_millis(500));
    let events = seen.lock().unwrap().clone();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].data, "primeiro");
}

#[test]
fn queda_no_meio_do_stream_mantem_o_que_chegou_com_o_motivo() {
    let server = sse_server(
        "200 OK",
        &[(0, "data: a\n\n"), (0, "data: b\n\n")],
        Ending::Drop,
    );
    let rt = runtime();
    let (seen, on_event) = recorder();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);
    let stream = stream_of(
        block(
            rt.spawn_events(client(5_000), req, None, CancelHandle::new(), on_event)
                .recv_async(),
        )
        .expect("cabeçalhos"),
    );
    let end = block(stream.finished());
    let err = end.error.expect("queda deve dizer o motivo");
    assert_ne!(err.kind(), ErrorKind::Cancelled);
    assert!(!err.message().is_empty());
    let data: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.data.clone())
        .collect();
    assert_eq!(data, ["a", "b"]);
}

#[test]
fn bloco_sem_linha_em_branco_no_fim_vira_resto_e_nao_evento() {
    let server = sse_server(
        "200 OK",
        &[(0, "data: a\n\n"), (0, "data: pendente")],
        Ending::Finish,
    );
    let rt = runtime();
    let (seen, on_event) = recorder();
    let req = prepare(Method::GET, &server.base_url(), vec![], None);
    let stream = stream_of(
        block(
            rt.spawn_events(client(5_000), req, None, CancelHandle::new(), on_event)
                .recv_async(),
        )
        .expect("cabeçalhos"),
    );
    let end = block(stream.finished());
    assert!(end.error.is_none());
    assert_eq!(end.rest, "data: pendente");
    let data: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.data.clone())
        .collect();
    assert_eq!(data, ["a"]);
}

#[test]
fn envio_com_arquivo_entrega_eventos_da_resposta() {
    let server = TestServer::http1(|req| async move {
        // Lê o corpo inteiro antes de responder: o arquivo já foi enviado.
        let body = req.into_body().collect().await.expect("corpo").to_bytes();
        let answer = format!("data: recebidos {}\n\n", body.len());
        Response::builder()
            .status(200)
            .header("content-type", "text/event-stream")
            .body(full_body(answer))
            .unwrap()
    });
    let dir = tempfile::tempdir().expect("diretório temporário");
    let path = dir.path().join("envio.txt");
    std::fs::write(&path, b"abcdef").expect("arquivo de teste");

    let rt = runtime();
    let (seen, on_event) = recorder();
    let req = prepare(Method::POST, &server.base_url(), vec![], None);
    let stream = stream_of(
        block(
            rt.spawn_events(
                client(5_000),
                req,
                Some(UploadBody::File(path)),
                CancelHandle::new(),
                on_event,
            )
            .recv_async(),
        )
        .expect("cabeçalhos"),
    );
    let end = block(stream.finished());
    assert!(end.error.is_none(), "fim normal esperado: {:?}", end.error);
    let data: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|e| e.data.clone())
        .collect();
    assert_eq!(data, ["recebidos 6"]);
}
