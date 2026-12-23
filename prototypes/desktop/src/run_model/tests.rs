use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    thread,
    time::Duration,
};

use myhttp_core::{AuthType, Request, Workspace};
use myhttp_runner::{Assertion, ErrorPolicy, Plan, Progress, Report, Step, StepStatus};
use myhttp_secrets::{MapEnv, MemorySecretStore, SECRET_REF_PREFIX, SecretResolver, SecretValue};
use myhttp_transport::CancelHandle;

use super::*;
use crate::{
    network::Network,
    store::{env_form, new_request},
};

/// Servidor em loopback com as rotas dos testes. Cada conexão atende várias requisições.
fn server() -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { break };
            thread::spawn(move || serve(&mut stream));
        }
    });
    base
}

fn serve(stream: &mut TcpStream) {
    let mut buffer = Vec::new();
    let mut chunk = [0; 1024];
    loop {
        while let Some(end) = buffer.windows(4).position(|window| window == b"\r\n\r\n") {
            let head: Vec<u8> = buffer.drain(..end + 4).collect();
            let response = respond(&String::from_utf8_lossy(&head));
            if stream.write_all(response.as_bytes()).is_err() {
                return;
            }
        }
        match stream.read(&mut chunk) {
            Ok(read @ 1..) => buffer.extend_from_slice(&chunk[..read]),
            _ => return,
        }
    }
}

/// `/login` define um cookie; `/perfil` só responde 200 com ele; `/eco` devolve o cabeçalho
/// `X-Segredo`; `/lenta` demora para o teste cancelar no meio do envio.
fn respond(head: &str) -> String {
    let path = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("/");
    let header = |name: &str| {
        head.lines().find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.trim()
                .eq_ignore_ascii_case(name)
                .then(|| value.trim().to_owned())
        })
    };
    match path {
        "/login" => reply(200, "Set-Cookie: sessao=abc123; Path=/\r\n", ""),
        "/perfil" if header("cookie").is_some_and(|cookie| cookie.contains("sessao=abc123")) => {
            reply(200, "", "")
        }
        "/perfil" => reply(401, "", ""),
        "/eco" => {
            let value = header("x-segredo").unwrap_or_default();
            reply(
                200,
                "Content-Type: application/json\r\n",
                &format!("{{\"valor\":\"{value}\"}}"),
            )
        }
        "/lenta" => {
            thread::sleep(Duration::from_secs(3));
            reply(200, "", "")
        }
        _ => reply(404, "", ""),
    }
}

fn reply(status: u16, headers: &str, body: &str) -> String {
    format!(
        "HTTP/1.1 {status} resposta\r\n{headers}Content-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

fn request(name: &str, url: String, headers: &str) -> Request {
    let mut request = new_request();
    request.name = name.to_owned();
    request.url = url;
    request.headers = headers.to_owned();
    request.auth_type = AuthType::None;
    request
}

/// Coleção "API" com as requisições dadas, na ordem. Devolve também os IDs criados.
fn workspace(requests: Vec<Request>) -> (Workspace, Vec<String>) {
    let mut workspace = Workspace::default();
    let collection = workspace.create_collection("API").unwrap();
    for request in requests {
        workspace.create_request(&collection, "", request).unwrap();
    }
    let ids = workspace.collections[0]
        .requests
        .iter()
        .map(|request| request.id.clone())
        .collect();
    (workspace, ids)
}

fn step(request_id: &str, assertions: Vec<Assertion>) -> Step {
    Step {
        request_id: request_id.to_owned(),
        assertions,
        extractions: Vec::new(),
    }
}

fn plan(steps: Vec<Step>) -> Plan {
    Plan {
        steps,
        ..Plan::default()
    }
}

fn status(report: &Report, step: usize) -> StepStatus {
    report.iterations[0].steps[step].status
}

/// Cofre de teste com um valor só nesta sessão, e a referência que o usa.
fn session_secret(resolver: &SecretResolver, id: &str, value: &str) -> String {
    resolver.set_session_secret(id, SecretValue::new(value));
    format!("{SECRET_REF_PREFIX}session/{id}")
}

fn empty_vault() -> SecretResolver {
    SecretResolver::new(Box::new(MemorySecretStore::new()), Box::<MapEnv>::default())
}

#[test]
fn cookie_from_one_step_reaches_the_next_one() {
    let base = server();
    let (workspace, ids) = workspace(vec![
        request("Entrar", format!("{base}/login"), ""),
        request("Perfil", format!("{base}/perfil"), ""),
    ]);
    let plan = plan(vec![
        step(&ids[0], Vec::new()),
        step(&ids[1], vec![Assertion::Status { expected: 200 }]),
    ]);
    let network = Arc::new(Network::open(None, None));
    let report = execute(
        &plan,
        &workspace,
        &empty_vault(),
        &network,
        &CancelHandle::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(status(&report, 0), StepStatus::Sent);
    assert_eq!(status(&report, 1), StepStatus::Sent);
}

#[test]
fn session_secret_stays_out_of_json_and_junit() {
    const SECRET: &str = "segredo-de-sessao-123";
    let base = server();
    let vault = empty_vault();
    let reference = session_secret(&vault, "teste-eco", SECRET);
    let mut echo = request("Eco", format!("{base}/eco"), "X-Segredo: {{segredo}}");
    echo.variables.insert("segredo".to_owned(), reference);
    let (workspace, ids) = workspace(vec![echo]);
    let plan = plan(vec![step(
        &ids[0],
        vec![Assertion::JsonEquals {
            path: "$.valor".to_owned(),
            value: serde_json::json!("outro"),
        }],
    )]);
    let report = execute(
        &plan,
        &workspace,
        &vault,
        &Arc::new(Network::open(None, None)),
        &CancelHandle::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(status(&report, 0), StepStatus::Failed);
    let json = Format::Json.encode(&report).unwrap();
    let junit = Format::JUnit.encode(&report).unwrap();
    for text in [&json, &junit] {
        assert!(!text.contains(SECRET), "{text}");
        assert!(text.contains("[REDACTED]"), "{text}");
    }
}

#[test]
fn cancelling_during_a_send_keeps_the_next_steps_unsent() {
    let base = server();
    let (workspace, ids) = workspace(vec![
        request("Lenta", format!("{base}/lenta"), ""),
        request("Perfil", format!("{base}/perfil"), ""),
    ]);
    let plan = plan(vec![step(&ids[0], Vec::new()), step(&ids[1], Vec::new())]);
    let cancel = CancelHandle::new();
    let handle = {
        let cancel = cancel.clone();
        thread::spawn(move || {
            execute(
                &plan,
                &workspace,
                &empty_vault(),
                &Arc::new(Network::open(None, None)),
                &cancel,
                &mut |_| {},
            )
        })
    };
    thread::sleep(Duration::from_millis(300));
    cancel.cancel();
    let report = handle.join().unwrap().unwrap();
    assert!(report.cancelled);
    assert_eq!(status(&report, 1), StepStatus::NotExecuted);
}

#[test]
fn unchecked_requests_leave_the_plan_and_keep_the_tree_order() {
    let (workspace, ids) = workspace(vec![
        request("Um", "http://a.test/1".to_owned(), ""),
        request("Dois", "http://a.test/2".to_owned(), ""),
        request("Três", "http://a.test/3".to_owned(), ""),
    ]);
    let node = NodeRef::Collection(workspace.collections[0].id.clone());
    let skipped = BTreeSet::from([ids[1].clone()]);
    let plan = build_plan(&workspace, &node, &skipped, "", ErrorPolicy::Stop, None).unwrap();
    let sent: Vec<&str> = plan
        .steps
        .iter()
        .map(|step| step.request_id.as_str())
        .collect();
    assert_eq!(sent, [ids[0].as_str(), ids[2].as_str()]);
    let names = plan_names(&plan, &listed_steps(&workspace, &node));
    assert_eq!(names, ["Um", "Três"]);
}

#[test]
fn a_plan_without_requests_is_refused() {
    let (workspace, ids) = workspace(vec![request("Um", "http://a.test".to_owned(), "")]);
    let node = NodeRef::Collection(workspace.collections[0].id.clone());
    let skipped = BTreeSet::from([ids[0].clone()]);
    let error = build_plan(&workspace, &node, &skipped, "", ErrorPolicy::Stop, None)
        .err()
        .unwrap();
    assert_eq!(error, "Marque pelo menos uma requisição.");
}

#[test]
fn unsaved_environment_gets_its_own_id_and_the_screen_values() {
    let saved = crate::store::demo_workspace();
    let mut form = env_form(&saved.environments[0]);
    for variable in &mut form.variables {
        if variable.name == "baseUrl" {
            variable.value = "http://tela.test".to_owned();
        }
    }
    let (edited, id) = execution_workspace(&saved, Some((Some(0), &form))).unwrap();
    assert_eq!(id, saved.environments[0].id);
    assert_eq!(
        edited.environments[0].variables["baseUrl"],
        "http://tela.test"
    );
    assert_eq!(
        saved.environments[0].variables["baseUrl"], "http://localhost:8080",
        "o arquivo não muda"
    );

    let mut new = env_form(&new_environment());
    new.name = "Rascunho".to_owned();
    let (with_new, new_id) = execution_workspace(&saved, Some((None, &new))).unwrap();
    assert!(!new_id.is_empty());
    assert_eq!(with_new.environments.len(), saved.environments.len() + 1);
    assert_eq!(with_new.environments.last().unwrap().id, new_id);
    assert!(saved.environments.iter().all(|item| item.id != new_id));
}

#[test]
fn no_environment_sends_an_empty_id_and_an_invalid_screen_stops_the_run() {
    let saved = crate::store::demo_workspace();
    let (_, id) = execution_workspace(&saved, None).unwrap();
    assert!(id.is_empty());
    let mut form = env_form(&saved.environments[0]);
    form.name = " ".to_owned();
    assert!(execution_workspace(&saved, Some((Some(0), &form))).is_err());
}

#[test]
fn grid_follows_progress_and_counts_each_state() {
    let mut grid = Grid::new(2, 2);
    assert_eq!(grid.counts().pending, 4);
    grid.apply(Progress::Started {
        iteration: 1,
        step: 1,
    });
    assert_eq!(grid.cell(0, 0), Some(Cell::Sending));
    grid.apply(Progress::Finished {
        iteration: 1,
        step: 1,
        status: StepStatus::Failed,
        http_status: Some(500),
        latency_ms: Some(42),
        tests_passed: 1,
        tests_total: 3,
    });
    grid.apply(Progress::Finished {
        iteration: 2,
        step: 1,
        status: StepStatus::Sent,
        http_status: Some(200),
        latency_ms: Some(7),
        tests_passed: 0,
        tests_total: 0,
    });
    // Aviso fora da grade não derruba a tabela.
    grid.apply(Progress::Started {
        iteration: 9,
        step: 9,
    });
    assert_eq!(
        grid.counts(),
        Counts {
            sent: 1,
            failed: 1,
            not_executed: 0,
            pending: 2,
        }
    );
    assert_eq!(grid.len(), 4);
}

#[test]
fn cell_text_names_the_state_in_words() {
    let failed = Cell::Done(Outcome {
        status: StepStatus::Failed,
        http_status: Some(500),
        latency_ms: Some(1234),
        tests_passed: 2,
        tests_total: 3,
    });
    assert_eq!(cell_text(failed), "Falhou · HTTP 500 · 1,23 s · testes 2/3");
    let skipped = Cell::Done(Outcome {
        status: StepStatus::NotExecuted,
        http_status: None,
        latency_ms: None,
        tests_passed: 0,
        tests_total: 0,
    });
    assert_eq!(cell_text(skipped), "Não executada");
    assert_eq!(cell_text(Cell::Waiting), "Aguardando");
    assert_eq!(duration_text(999), "999 ms");
}

#[test]
fn summary_shows_pending_only_while_running() {
    let counts = Counts {
        sent: 2,
        failed: 1,
        not_executed: 0,
        pending: 0,
    };
    assert_eq!(
        summary_text(&counts, 1500),
        "Enviadas: 2 · Falharam: 1 · Não executadas: 0 · Tempo: 1,50 s"
    );
    let running = Counts {
        pending: 3,
        ..counts
    };
    assert!(summary_text(&running, 0).ends_with("· Em andamento: 3"));
}

#[test]
fn data_files_are_read_by_extension_and_errors_show_no_values() {
    let csv = parse_data("dados.csv", Some("CSV"), b"nome\nCaneta\nCaderno\n").unwrap();
    assert_eq!(csv.dataset.rows().len(), 2);
    let json = parse_data("dados.json", Some("json"), br#"[{"nome": "Caneta"}]"#).unwrap();
    assert_eq!(json.dataset.rows().len(), 1);
    let refused = parse_data("dados.txt", Some("txt"), b"x").err().unwrap();
    assert_eq!(refused, "Escolha um arquivo .csv ou .json.");
    let broken = parse_data("dados.json", Some("json"), br#"[{"senha": "x"}, 3]"#)
        .err()
        .unwrap();
    assert!(!broken.contains("senha"), "{broken}");
}

#[test]
fn reports_are_saved_in_both_formats_with_their_names() {
    assert_eq!(Format::Json.file_name(), "relatorio.json");
    assert_eq!(Format::JUnit.file_name(), "relatorio.xml");
    let report = Report {
        cancelled: false,
        iterations: Vec::new(),
    };
    let json: serde_json::Value =
        serde_json::from_str(&Format::Json.encode(&report).unwrap()).unwrap();
    assert_eq!(json["cancelled"], false);
    assert!(Format::JUnit.encode(&report).unwrap().starts_with("<?xml"));
}

#[test]
fn a_run_stopped_by_an_error_counts_the_steps_it_did_not_send() {
    let base = server();
    let (workspace, ids) = workspace(vec![
        request("Falha", format!("{base}/nao-existe"), ""),
        request("Depois", format!("{base}/perfil"), ""),
    ]);
    let plan = plan(vec![
        step(&ids[0], vec![Assertion::Status { expected: 200 }]),
        step(&ids[1], Vec::new()),
    ]);
    let report = execute(
        &plan,
        &workspace,
        &empty_vault(),
        &Arc::new(Network::open(None, None)),
        &CancelHandle::new(),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        Grid::from_report(&report).counts(),
        Counts {
            sent: 0,
            failed: 1,
            not_executed: 1,
            pending: 0,
        }
    );
}

#[test]
fn a_finished_report_becomes_the_table() {
    let base = server();
    let (workspace, ids) = workspace(vec![request("Um", format!("{base}/perfil"), "")]);
    let node = NodeRef::Collection(workspace.collections[0].id.clone());
    let plan = build_plan(
        &workspace,
        &node,
        &BTreeSet::new(),
        "",
        ErrorPolicy::Stop,
        None,
    )
    .unwrap();
    assert_eq!(plan.steps[0].request_id, ids[0]);
    let report = execute(
        &plan,
        &workspace,
        &empty_vault(),
        &Arc::new(Network::open(None, None)),
        &CancelHandle::new(),
        &mut |_| {},
    )
    .unwrap();
    let grid = Grid::from_report(&report);
    assert_eq!(grid.len(), 1);
    assert_eq!(grid.counts().pending, 0);
}
