//! Testes sem janela para multipart, upload de arquivo, caminhos ausentes, prévia e envio local.

use std::{
    collections::HashMap,
    future::Future,
    io::{Read, Write},
    net::TcpListener,
    sync::{Arc, mpsc},
    task::{Context, Poll, Wake, Waker},
    thread,
    time::Duration,
};

use myhttp_core::{
    PreparedField, PreparedRequest, PreparedUpload, Upload, UploadField, export_insomnia,
};
use myhttp_transport::{CancelHandle, HttpRuntime, TransportOptions};

use super::*;
use crate::{
    auth_response::masker,
    live_http,
    store::{
        MultipartRow, UploadPreview, UploadPreviewField, inspect_path, preview::MASK,
        upload::UploadPathIssue,
    },
};

type RecordedRequests = Vec<(String, Vec<u8>)>;

fn block_on<F: Future>(future: F) -> F::Output {
    struct ThreadWake(thread::Thread);
    impl Wake for ThreadWake {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(ThreadWake(thread::current())));
    let mut future = std::pin::pin!(future);
    let mut cx = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(output) => return output,
            Poll::Pending => thread::park(),
        }
    }
}

fn read_http_request(stream: &mut std::net::TcpStream) -> (String, Vec<u8>) {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0, "conexão fechada antes dos cabeçalhos");
        buffer.extend_from_slice(&chunk[..read]);
        if let Some(pos) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..header_end]).into_owned();
    let content_length = head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-length")
                .then(|| value.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buffer.len() < header_end + content_length {
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0, "conexão fechada antes do fim do corpo");
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body = buffer[header_end..header_end + content_length].to_vec();
    stream
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
        .unwrap();
    (head, body)
}

fn spawn_recording_server(expected: usize) -> (String, thread::JoinHandle<RecordedRequests>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let mut received = Vec::with_capacity(expected);
        for _ in 0..expected {
            let (mut stream, _) = listener.accept().unwrap();
            received.push(read_http_request(&mut stream));
        }
        received
    });
    (format!("http://{addr}"), handle)
}

fn network() -> std::sync::Arc<crate::network::Network> {
    std::sync::Arc::new(crate::network::Network::open(None, None))
}

#[test]
fn multipart_and_file_round_trip_drafts_and_export_without_reading_disk() {
    let dir = TempDir::new();
    let payload_path = dir.0.join("segredo.bin");
    fs::write(&payload_path, b"CONTEUDO-DISCO-NAO-EXPORTAR").unwrap();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());

    // 1. Multipart com campos repetidos, ordem preservada, nome do arquivo e MIME opcional.
    let mut form = form_at(&store, 0, 0);
    form.method = "POST".into();
    form.body_kind = BodyKind::FormData;
    form.raw.clear();
    form.multipart = vec![
        MultipartRow::text("tag", "primeiro"),
        MultipartRow::text("tag", "segundo"),
        MultipartRow::file(
            "anexo",
            payload_path.to_string_lossy(),
            "relatorio.bin",
            "application/x-custom",
        ),
        MultipartRow::file("anexo", "/caminho/que/nao/existe.txt", "", ""),
    ];

    let tab = Edit {
        draft_id: "d-mp".into(),
        slot: Some((0, 0)),
        request_id: String::new(),
        collection_id: None,
        base: None,
        form: form.clone(),
    };
    assert_eq!(
        store.store_drafts(std::slice::from_ref(&tab)).unwrap(),
        vec![DraftState::Stored]
    );
    let reopened_for_draft = open(&dir.file());
    let (recovered, notice) = reopened_for_draft.recover_drafts();
    assert_eq!(notice, None);
    assert_eq!(recovered.len(), 1);
    assert_eq!(form_from_request(&recovered[0].request), form);

    store.save_edit(&tab, Active::Keep).unwrap();
    let reopened = open(&dir.file());
    assert_eq!(form_at(&reopened, 0, 0), form);

    let saved = &reopened.workspace().collections[0].requests[0];
    assert_eq!(saved.body_type, BodyType::None);
    assert_eq!(
        saved.upload,
        Some(Upload::Multipart {
            fields: vec![
                UploadField::Text {
                    name: "tag".into(),
                    value: "primeiro".into(),
                },
                UploadField::Text {
                    name: "tag".into(),
                    value: "segundo".into(),
                },
                UploadField::File {
                    name: "anexo".into(),
                    path: payload_path.to_string_lossy().into_owned(),
                    file_name: Some("relatorio.bin".into()),
                    content_type: Some("application/x-custom".into()),
                },
                UploadField::File {
                    name: "anexo".into(),
                    path: "/caminho/que/nao/existe.txt".into(),
                    file_name: None,
                    content_type: None,
                },
            ],
        })
    );

    // Arquivo salvo e exportação Insomnia nunca incorporam o conteúdo do disco.
    let disk_json = fs::read_to_string(dir.file()).unwrap();
    assert!(!disk_json.contains("CONTEUDO-DISCO-NAO-EXPORTAR"));
    let exported = export_insomnia(reopened.workspace());
    assert!(
        !exported
            .document
            .to_string()
            .contains("CONTEUDO-DISCO-NAO-EXPORTAR")
    );

    // 2. Ida e volta de arquivo único, limpeza de corpo anterior e retorno para Nenhum.
    let mut store = reopened;
    let mut file_form = form_at(&store, 0, 1);
    file_form.method = "PUT".into();
    file_form.body_kind = BodyKind::Binary;
    file_form.raw.clear();
    file_form.file_path = payload_path.to_string_lossy().into_owned();
    store
        .save_request(Some((0, 1)), &file_form, Active::Keep)
        .unwrap();
    let reopened = open(&dir.file());
    assert_eq!(form_at(&reopened, 0, 1), file_form);
    assert!(
        reopened.workspace().collections[0].requests[1]
            .body
            .is_empty()
    );

    let mut store = reopened;
    file_form.body_kind = BodyKind::None;
    file_form.file_path.clear();
    store
        .save_request(Some((0, 1)), &file_form, Active::Keep)
        .unwrap();
    assert_eq!(
        open(&dir.file()).workspace().collections[0].requests[1].upload,
        None
    );
}

#[test]
fn missing_paths_are_reported_in_preview_and_refused_before_sending() {
    let dir = TempDir::new();
    let secret_file = dir.0.join("nao-ler.bin");
    fs::write(&secret_file, b"CONTEUDO-SECRETO-NAO-LER").unwrap();
    let missing = dir.0.join("ausente.bin");
    write(&dir.file(), &document());
    let store = open(&dir.file());

    // `inspect_path` distingue vazio, variável ausente, arquivo ausente e diretório.
    let vars = HashMap::from([("dir".to_owned(), dir.0.to_string_lossy().into_owned())]);
    let lookup = |name: &str| vars.get(name).map(String::as_str);
    assert_eq!(inspect_path("", lookup).issue, Some(UploadPathIssue::Empty));
    assert_eq!(
        inspect_path("{{faltando}}/a.bin", lookup).issue,
        Some(UploadPathIssue::UndefinedVariable("faltando".into()))
    );
    assert_eq!(
        inspect_path("{{dir}}/ausente.bin", lookup).issue,
        Some(UploadPathIssue::NotFound(missing.clone()))
    );
    assert_eq!(
        inspect_path("{{dir}}", lookup).issue,
        Some(UploadPathIssue::NotRegularFile(dir.0.clone()))
    );

    let mut screen = Screen {
        environment_slot: Some(0),
        environment: store.workspace().environments.first().map(env_form),
        scopes: Vec::new(),
    };
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "senha_mp".into(),
            value: "valor-secreto".into(),
            enabled: true,
            secret: true,
        });

    // Arquivo único ausente é recusado no prepare e indicado na prévia.
    let mut file_edit = edit(Some((0, 0)), form_at(&store, 0, 0));
    file_edit.form.method = "PUT".into();
    file_edit.form.body_kind = BodyKind::Binary;
    file_edit.form.file_path = missing.to_string_lossy().into_owned();
    let err = match store.prepare(&file_edit, &screen) {
        Ok(_) => panic!("envio deveria ser recusado"),
        Err(error) => error,
    };
    assert_eq!(err.title, "Caminho ausente");
    assert!(err.detail.contains("ausente.bin"), "{}", err.detail);

    let inspected = store.inspect(&file_edit, &screen).unwrap();
    assert!(matches!(
        inspected.upload,
        Some(UploadPreview::File {
            issue: Some(UploadPathIssue::NotFound(_)),
            ..
        })
    ));

    // Multipart com campo ausente também é recusado e prévia mostra nomes/caminhos sem ler disco.
    let mut mp_edit = edit(Some((0, 0)), form_at(&store, 0, 0));
    mp_edit.form.method = "POST".into();
    mp_edit.form.body_kind = BodyKind::FormData;
    mp_edit.form.multipart = vec![
        MultipartRow::text("password", "{{senha_mp}}"),
        MultipartRow::file("doc", secret_file.to_string_lossy(), "doc.bin", ""),
        MultipartRow::file("falta", missing.to_string_lossy(), "", ""),
    ];
    let err = match store.prepare(&mp_edit, &screen) {
        Ok(_) => panic!("envio deveria ser recusado"),
        Err(error) => error,
    };
    assert_eq!(err.title, "Caminho ausente");
    assert!(err.detail.contains("falta"), "{}", err.detail);

    let inspected = store.inspect(&mp_edit, &screen).unwrap();
    let preview_debug = format!("{:?}", inspected.upload);
    assert!(!preview_debug.contains("CONTEUDO-SECRETO-NAO-LER"));
    assert!(!preview_debug.contains("valor-secreto"));
    assert!(matches!(
        &inspected.upload,
        Some(UploadPreview::Multipart(fields))
            if matches!(&fields[0], UploadPreviewField::Text { name, value } if name == "password" && value == MASK)
            && matches!(&fields[1], UploadPreviewField::File { name, issue: None, .. } if name == "doc")
            && matches!(&fields[2], UploadPreviewField::File { name, issue: Some(UploadPathIssue::NotFound(_)), .. } if name == "falta")
    ));
}

#[test]
fn salva_reabre_e_envia_multipart_importado_do_curl() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let file = dir.0.join("dados.txt");
    let (url, server) = spawn_recording_server(1);
    let imported = myhttp_core::import_curl(&format!(
        "curl {url} -H 'Content-Type: multipart/form-data; boundary=antigo' \
         -F tag=um -F 'doc=@{};type=text/plain;filename=novo.txt'",
        file.display()
    ))
    .unwrap();
    assert!(imported.warnings.is_empty());
    let form = form_from_request(&imported.request);
    let slot = Some((0, 0));
    open(&dir.file())
        .save_request(slot, &form, Active::Keep)
        .unwrap();
    let store = open(&dir.file());
    let tab = edit(slot, form_at(&store, 0, 0));
    assert_eq!(tab.form.multipart, form.multipart);

    // O arquivo só passa a existir depois de salvar e reabrir a requisição.
    fs::write(&file, "conteúdo").unwrap();
    let prepared = store.prepare(&tab, &Screen::default()).ok().unwrap();
    let response = block_on(live_http::send(
        prepared.request,
        prepared.upload,
        CancelHandle::new(),
        network(),
    ))
    .1
    .ok()
    .unwrap();
    assert_eq!(response.status, 200);
    let (head, body) = &server.join().unwrap()[0];
    assert!(head.starts_with("POST / HTTP/1.1"));
    assert!(!head.contains("boundary=antigo"));
    let body = std::str::from_utf8(body).unwrap();
    assert!(body.contains("name=\"tag\"\r\n\r\num\r\n"));
    assert!(body.contains(
        "name=\"doc\"; filename=\"novo.txt\"\r\nContent-Type: text/plain\r\n\r\nconteúdo\r\n"
    ));
}

#[test]
fn sends_multipart_and_files_to_local_server_with_streaming() {
    let dir = TempDir::new();
    let empty_file = dir.0.join("vazio.txt");
    let binary_file = dir.0.join("dados.bin");
    fs::write(&empty_file, b"").unwrap();
    let binary_bytes: Vec<u8> = (0..100_000).map(|i| (i % 251) as u8).collect();
    fs::write(&binary_file, &binary_bytes).unwrap();

    write(&dir.file(), &document());
    let store = open(&dir.file());
    let (base_url, server) = spawn_recording_server(3);

    let screen = Screen {
        environment_slot: Some(0),
        environment: store.workspace().environments.first().map(env_form),
        scopes: Vec::new(),
    };

    // 1. Multipart com campos repetidos, nome de arquivo, MIME e arquivo vazio.
    let mut mp_edit = edit(Some((0, 0)), form_at(&store, 0, 0));
    mp_edit.form.method = "POST".into();
    mp_edit.form.url = format!("{base_url}/form");
    mp_edit.form.params.clear();
    mp_edit.form.headers.clear();
    mp_edit.form.body_kind = BodyKind::FormData;
    mp_edit.form.multipart = vec![
        MultipartRow::text("tag", "um"),
        MultipartRow::text("tag", "dois"),
        MultipartRow::file(
            "anexo",
            empty_file.to_string_lossy(),
            "vazio-custom.csv",
            "text/csv; charset=utf-8",
        ),
        MultipartRow::file(
            "anexo",
            binary_file.to_string_lossy(),
            "",
            "application/octet-stream",
        ),
    ];
    let prepared = store.prepare(&mp_edit, &screen).ok().unwrap();
    let response = block_on(live_http::send(
        prepared.request,
        prepared.upload,
        CancelHandle::new(),
        network(),
    ))
    .1
    .ok()
    .unwrap();
    assert_eq!(response.status, 200);

    // 2. Arquivo único grande (streaming > 64 KiB).
    let mut file_edit = edit(Some((0, 1)), form_at(&store, 0, 1));
    file_edit.form.method = "PUT".into();
    file_edit.form.url = format!("{base_url}/arquivo");
    file_edit.form.params.clear();
    file_edit.form.headers = vec![Row::new("Content-Type", "application/octet-stream")];
    file_edit.form.body_kind = BodyKind::Binary;
    file_edit.form.file_path = binary_file.to_string_lossy().into_owned();
    let prepared = store.prepare(&file_edit, &screen).ok().unwrap();
    let response = block_on(live_http::send(
        prepared.request,
        prepared.upload,
        CancelHandle::new(),
        network(),
    ))
    .1
    .ok()
    .unwrap();
    assert_eq!(response.status, 200);

    // 3. Arquivo único vazio.
    file_edit.form.url = format!("{base_url}/vazio");
    file_edit.form.file_path = empty_file.to_string_lossy().into_owned();
    let prepared = store.prepare(&file_edit, &screen).ok().unwrap();
    let response = block_on(live_http::send(
        prepared.request,
        prepared.upload,
        CancelHandle::new(),
        network(),
    ))
    .1
    .ok()
    .unwrap();
    assert_eq!(response.status, 200);

    let received = server.join().unwrap();
    let (mp_head, mp_body) = &received[0];
    let boundary = mp_head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.trim()
                .eq_ignore_ascii_case("content-type")
                .then(|| value.trim().strip_prefix("multipart/form-data; boundary="))
                .flatten()
        })
        .expect("Content-Type multipart ausente");

    let mut expected = Vec::new();
    expected.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"tag\"\r\n\r\num\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"tag\"\r\n\r\ndois\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"anexo\"; filename=\"vazio-custom.csv\"\r\nContent-Type: text/csv; charset=utf-8\r\n\r\n\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"anexo\"; filename=\"dados.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n"
        )
        .as_bytes(),
    );
    expected.extend_from_slice(&binary_bytes);
    expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    assert_eq!(mp_body, &expected);

    assert!(received[1].0.starts_with("PUT /arquivo HTTP/1.1\r\n"));
    assert_eq!(received[1].1, binary_bytes);
    assert!(received[2].0.starts_with("PUT /vazio HTTP/1.1\r\n"));
    assert!(received[2].1.is_empty());
}

#[test]
fn only_uploads_are_free_from_the_total_time_limit() {
    let dir = TempDir::new();
    let file = dir.0.join("lento.bin");
    fs::write(&file, b"abc").unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    // Responde depois do limite total dado ao transporte.
    let server = thread::spawn(move || {
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            // Dorme antes de ler, para o pedido inteiro já ter chegado: fechar com bytes por
            // ler derrubaria a conexão antes da resposta.
            thread::sleep(Duration::from_millis(600));
            let _ = stream.read(&mut [0; 4096]).unwrap();
            // Quem desistiu por tempo já pode ter fechado a conexão.
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    });
    let runtime = HttpRuntime::new().unwrap();
    let clients = live_http::Clients::new(TransportOptions {
        timeout: Duration::from_millis(200),
        ..TransportOptions::default()
    })
    .unwrap();
    let send = |upload| {
        let request = PreparedRequest {
            method: http::Method::POST,
            url: url.parse().unwrap(),
            headers: Vec::new(),
            body: None,
        };
        block_on(live_http::send_with(
            &runtime,
            &clients,
            request,
            upload,
            CancelHandle::new(),
        ))
    };

    let error = send(None)
        .1
        .err()
        .expect("envio sem arquivo tem limite total");
    assert_eq!(error.title, "Tempo limite excedido");
    let multipart = PreparedUpload::Multipart(vec![PreparedField::Text {
        name: "campo".into(),
        value: "valor".into(),
    }]);
    assert_eq!(send(Some(multipart)).1.ok().unwrap().status, 200);
    let single = PreparedUpload::File(file);
    assert_eq!(send(Some(single)).1.ok().unwrap().status, 200);
    server.join().unwrap();
}

#[test]
fn preview_masks_secret_variables_in_paths_file_names_and_mime() {
    let dir = TempDir::new();
    let folder = dir.0.join("pasta-oculta");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("presente.bin"), b"abc").unwrap();
    write(&dir.file(), &document());
    let store = open(&dir.file());

    let mut screen = Screen {
        environment_slot: Some(0),
        environment: store.workspace().environments.first().map(env_form),
        scopes: Vec::new(),
    };
    let variables = &mut screen.environment.as_mut().unwrap().variables;
    // Nomes neutros: só a marca de secreta identifica estas variáveis.
    for (name, value) in [("pasta", "pasta-oculta"), ("sufixo", "marca-oculta")] {
        variables.push(Variable {
            name: name.into(),
            value: value.into(),
            enabled: true,
            secret: true,
        });
    }
    let root = dir.0.to_string_lossy();
    let present = format!("{root}/{{{{pasta}}}}/presente.bin");
    let shown = format!("{root}/{MASK}/presente.bin");
    let absent = format!("{root}/{{{{pasta}}}}/ausente.bin");
    let shown_absent = PathBuf::from(format!("{root}/{MASK}/ausente.bin"));

    let mut multipart = edit(Some((0, 0)), form_at(&store, 0, 0));
    multipart.form.method = "POST".into();
    multipart.form.body_kind = BodyKind::FormData;
    multipart.form.multipart = vec![
        MultipartRow::file("a", &present, "{{sufixo}}.bin", "application/{{sufixo}}"),
        MultipartRow::file("b", &absent, "", ""),
        MultipartRow::file("c", format!("{root}/{{{{pasta}}}}"), "", ""),
    ];
    let preview = store.inspect(&multipart, &screen).unwrap().upload.unwrap();
    let Some([first, second, third]) = (match &preview {
        UploadPreview::Multipart(fields) => <&[_; 3]>::try_from(fields.as_slice()).ok(),
        UploadPreview::File { .. } => None,
    }) else {
        panic!("três campos esperados: {preview:?}");
    };
    assert_eq!(
        first,
        &UploadPreviewField::File {
            name: "a".into(),
            path: shown.clone(),
            file_name: Some(format!("{MASK}.bin")),
            content_type: Some(format!("application/{MASK}")),
            size: Some(3),
            issue: None,
        }
    );
    assert!(matches!(
        second,
        UploadPreviewField::File { issue: Some(UploadPathIssue::NotFound(path)), .. }
            if *path == shown_absent
    ));
    assert!(matches!(
        third,
        UploadPreviewField::File { issue: Some(UploadPathIssue::NotRegularFile(path)), .. }
            if path.as_os_str() == format!("{root}/{MASK}").as_str()
    ));
    let text = format!("{preview:?}");
    assert!(!text.contains("oculta"), "{text}");

    let mut single = multipart;
    single.form.body_kind = BodyKind::Binary;
    single.form.file_path = present;
    assert_eq!(
        store.inspect(&single, &screen).unwrap().upload,
        Some(UploadPreview::File {
            path: shown,
            size: Some(3),
            issue: None,
        })
    );
    single.form.file_path = absent;
    let preview = store.inspect(&single, &screen).unwrap().upload;
    assert!(matches!(
        &preview,
        Some(UploadPreview::File { issue: Some(UploadPathIssue::NotFound(path)), .. })
            if *path == shown_absent
    ));
    assert!(!format!("{preview:?}").contains("oculta"), "{preview:?}");
}

#[test]
fn missing_file_line_number_counts_blank_rows() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let refusal = |store: &Store, tab: &Edit| match store.prepare(tab, &Screen::default()) {
        Ok(_) => panic!("envio deveria ser recusado"),
        Err(error) => error.detail,
    };

    for path in ["", "/caminho/que/nao/existe.txt"] {
        let mut tab = edit(Some((0, 0)), form_at(&store, 0, 0));
        tab.form.method = "POST".into();
        tab.form.body_kind = BodyKind::FormData;
        tab.form.multipart = vec![
            MultipartRow::text("", ""),
            MultipartRow::text("tag", "um"),
            MultipartRow::file("", "", "", ""),
            MultipartRow::file("doc", path, "", ""),
        ];
        let detail = refusal(&store, &tab);
        assert!(detail.contains("(linha 4)"), "{detail}");
    }

    // Um arquivo editado por fora pode trazer um campo em branco, que a tela também mostra.
    let mut saved = document();
    saved["collections"][0]["requests"][0]["upload"] = json!({
        "type": "multipart",
        "fields": [
            { "type": "text", "name": "", "value": "" },
            { "type": "file", "name": "doc", "path": "/caminho/que/nao/existe.txt" }
        ]
    });
    write(&dir.file(), &saved);
    store = open(&dir.file());
    let mut tab = edit(Some((0, 0)), form_at(&store, 0, 0));
    tab.form.method = "POST".into();
    assert_eq!(tab.form.multipart.len(), 2);
    let detail = refusal(&store, &tab);
    assert!(detail.contains("(linha 2)"), "{detail}");
}

#[test]
fn sensitive_multipart_fields_are_listed_for_masking() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let store = open(&dir.file());
    let mut tab = edit(Some((0, 0)), form_at(&store, 0, 0));
    tab.form.method = "POST".into();
    tab.form.body_kind = BodyKind::FormData;
    tab.form.multipart = vec![
        MultipartRow::text("password", "chave-do-formulario"),
        MultipartRow::text("conta", "conta-visivel"),
    ];
    let prepared = store.prepare(&tab, &Screen::default()).ok().unwrap();

    // O histórico e a tela Detalhes mascaram com as credenciais do envio, inclusive o campo sensível.
    let mask = masker(&prepared.credentials);
    assert_eq!(
        mask(r#"{"message":"conta-visivel enviou chave-do-formulario"}"#),
        r#"{"message":"conta-visivel enviou ••••"}"#
    );
    assert_eq!(
        mask("Basic realm=\"chave-do-formulario\""),
        "Basic realm=\"••••\""
    );
}

#[test]
fn streaming_upload_can_be_cancelled() {
    let dir = TempDir::new();
    let big_file = dir.0.join("grande.bin");
    fs::File::create(&big_file)
        .and_then(|file| file.set_len(8 * 1024 * 1024))
        .unwrap();

    write(&dir.file(), &document());
    let store = open(&dir.file());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (accepted_tx, accepted_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (_stream, _) = listener.accept().unwrap();
        let _ = accepted_tx.send(());
        // Mantém a conexão aberta sem ler nem responder até o teste terminar.
        let _ = done_rx.recv_timeout(Duration::from_secs(5));
    });

    let mut file_edit = edit(Some((0, 0)), form_at(&store, 0, 0));
    file_edit.form.method = "POST".into();
    file_edit.form.url = format!("http://{addr}/lento");
    file_edit.form.params.clear();
    file_edit.form.body_kind = BodyKind::Binary;
    file_edit.form.file_path = big_file.to_string_lossy().into_owned();
    let prepared = store.prepare(&file_edit, &Screen::default()).ok().unwrap();

    let cancel = CancelHandle::new();
    let cancel_trigger = cancel.clone();
    thread::spawn(move || {
        let _ = accepted_rx.recv_timeout(Duration::from_secs(2));
        cancel_trigger.cancel();
    });

    let result = block_on(live_http::send(
        prepared.request,
        prepared.upload,
        cancel,
        network(),
    ));
    let _ = done_tx.send(());
    let _ = server.join();

    let err = match result.1 {
        Ok(_) => panic!("envio cancelado deveria falhar"),
        Err(error) => error,
    };
    assert_eq!(err.title, "Envio cancelado");
}
