use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use myhttp_core::{AuthType, PreparedRequest, Workspace};
use myhttp_runner::{
    Assertion, DataSet, ErrorPolicy, Extraction, HttpSender, Plan, PlanError, Report, Review,
    Sender, Source, Step, StepStatus, VariableOrigin, review, run,
};
use myhttp_secrets::{MapEnv, MemorySecretStore, SecretResolver};
use myhttp_transport::{
    CancelHandle, HttpResponse, HttpVersion, ResponseTiming, TransportError, TransportOptions,
};
use serde_json::{Value, json};

const SECRET: &str = "segredo-do-ambiente-9f8e7d";

struct Reply {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

fn reply(status: u16, body: impl Into<String>) -> Option<Reply> {
    Some(Reply {
        status,
        headers: Vec::new(),
        body: body.into(),
    })
}

/// Servidor HTTP em loopback. Guarda cada requisição recebida por inteiro; sem resposta do
/// tratador, a conexão fica aberta.
struct Server {
    url: String,
    received: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn new(handler: impl Fn(&str) -> Option<Reply> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = received.clone();
        let handler = Arc::new(handler);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (log, handler) = (log.clone(), handler.clone());
                std::thread::spawn(move || serve(stream.unwrap(), &log, &*handler));
            }
        });
        Self { url, received }
    }

    fn received(&self) -> Vec<String> {
        self.received.lock().unwrap().clone()
    }
}

fn serve(mut stream: TcpStream, log: &Mutex<Vec<String>>, handler: &dyn Fn(&str) -> Option<Reply>) {
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    let request = loop {
        let read = stream.read(&mut chunk).unwrap();
        bytes.extend_from_slice(&chunk[..read]);
        let text = String::from_utf8_lossy(&bytes);
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let length = head
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                .map_or(0, |(_, value)| value.trim().parse().unwrap());
            if body.len() >= length {
                break text.into_owned();
            }
        }
        if read == 0 {
            return;
        }
    };
    log.lock().unwrap().push(request.clone());
    let Some(reply) = handler(&request) else {
        std::thread::sleep(Duration::from_secs(60));
        return;
    };
    let mut response = format!(
        "HTTP/1.1 {} X\r\nConnection: close\r\nContent-Length: {}\r\n",
        reply.status,
        reply.body.len()
    );
    for (name, value) in reply.headers {
        response.push_str(&format!("{name}: {value}\r\n"));
    }
    response.push_str("\r\n");
    response.push_str(&reply.body);
    stream.write_all(response.as_bytes()).unwrap();
}

fn request(id: &str, url: &str, fields: Value) -> Value {
    let mut request = json!({
        "id": id, "name": id, "method": "GET", "url": url, "headers": "", "params": "",
        "body_type": "Nenhum", "body": "", "auth_type": "Herdar", "auth_name": "",
        "auth_value": "", "folder": ""
    });
    for (name, value) in fields.as_object().unwrap() {
        request[name] = value.clone();
    }
    request
}

fn workspace(variables: Value, requests: Vec<Value>) -> Workspace {
    Workspace::from_json(
        &serde_json::to_vec(&json!({
            "version": 2,
            "collections": [
                {"id": "c", "name": "c", "requests": requests, "variables": {}}
            ],
            "environments": [{"id": "e", "name": "Teste", "variables": variables}]
        }))
        .unwrap(),
    )
    .unwrap()
}

fn step(id: &str) -> Step {
    Step {
        request_id: id.into(),
        ..Step::default()
    }
}

fn plan(steps: Vec<Step>) -> Plan {
    Plan {
        steps,
        environment: "e".into(),
        ..Plan::default()
    }
}

fn from_json(variable: &str, path: &str, sensitive: bool) -> Extraction {
    Extraction {
        variable: variable.into(),
        source: Source::Json { path: path.into() },
        sensitive,
    }
}

fn json_equals(path: &str, value: Value) -> Assertion {
    Assertion::JsonEquals {
        path: path.into(),
        value,
    }
}

fn resolver() -> SecretResolver {
    SecretResolver::new(
        Box::new(MemorySecretStore::new()),
        Box::new(MapEnv(BTreeMap::from([(
            "MYHTTP_TOKEN".to_owned(),
            SECRET.to_owned(),
        )]))),
    )
}

fn execute(plan: &Plan, workspace: &Workspace, cancel: &CancelHandle) -> Report {
    let sender = HttpSender::new(TransportOptions::default()).unwrap();
    run(plan, workspace, &resolver(), &sender, cancel).unwrap()
}

fn statuses(report: &Report) -> Vec<Vec<StepStatus>> {
    report
        .iterations
        .iter()
        .map(|iteration| iteration.steps.iter().map(|step| step.status).collect())
        .collect()
}

#[test]
fn data_rows_drive_iterations_and_override_every_variable() {
    let server = Server::new(|_| reply(200, r#"{"nome":"extraído"}"#));
    let workspace = workspace(
        json!({"id": "do-ambiente"}),
        vec![request(
            "r",
            &format!("{}/usuarios/{{{{id}}}}", server.url),
            json!({
                "method": "POST",
                "body_type": "Formulário",
                "body": "nome={{nome}}",
                "variables": {"nome": "da requisição", "id": "da requisição"}
            }),
        )],
    );
    let mut first = step("r");
    first.extractions = vec![from_json("nome", "$.nome", false)];
    let mut plan = plan(vec![first, step("r")]);
    plan.data = Some(DataSet::from_csv(include_bytes!("fixtures/usuarios.csv")).unwrap());

    let report = execute(&plan, &workspace, &CancelHandle::new());

    assert_eq!(statuses(&report), [[StepStatus::Sent; 2]; 2]);
    let received = server.received();
    assert_eq!(received.len(), 4);
    for (request, (id, name)) in received.iter().zip([
        (1, "Silva%2C+Ana"),
        (1, "Silva%2C+Ana"),
        (2, "Bruno+%22B%22+Souza%0Asegunda+linha"),
        (2, "Bruno+%22B%22+Souza%0Asegunda+linha"),
    ]) {
        assert!(request.starts_with(&format!("POST /usuarios/{id} ")));
        assert!(request.ends_with(&format!("nome={name}")), "{request}");
    }
}

#[test]
fn json_data_fixture_is_sent_in_order() {
    let server = Server::new(|_| reply(204, ""));
    let workspace = workspace(
        json!({}),
        vec![request(
            "r",
            &format!("{}/u", server.url),
            json!({"params": "id={{id}}\nativo={{ativo}}"}),
        )],
    );
    let mut plan = plan(vec![step("r")]);
    plan.data = Some(DataSet::from_json(include_bytes!("fixtures/usuarios.json")).unwrap());

    let report = execute(&plan, &workspace, &CancelHandle::new());

    assert_eq!(report.iterations.len(), 2);
    let received = server.received();
    assert!(received[0].starts_with("GET /u?id=9007199254740993&ativo=true "));
    assert!(received[1].starts_with("GET /u?id=2&ativo=false "));
}

#[test]
fn server_and_data_values_are_sent_literally() {
    let server = Server::new(|request| {
        if request.starts_with("GET /primeiro") {
            reply(
                200,
                r#"{"a":"{{oculto}}","b":"myhttp-secret://env/MYHTTP_TOKEN"}"#,
            )
        } else {
            reply(200, "ok")
        }
    });
    let workspace = workspace(
        json!({"oculto": "nao-deve-sair"}),
        vec![
            request("primeiro", &format!("{}/primeiro", server.url), json!({})),
            request(
                "segundo",
                &format!("{}/segundo", server.url),
                json!({
                    "method": "POST", "body_type": "Texto", "body": "{{a}}|{{b}}|{{c}}",
                    "headers": "X-A: {{a}}\nX-B: {{b}}"
                }),
            ),
        ],
    );
    let mut first = step("primeiro");
    first.extractions = vec![from_json("a", "$.a", false), from_json("b", "$.b", false)];
    let mut plan = plan(vec![first, step("segundo")]);
    plan.data = Some(DataSet::from_csv(b"c\n{{oculto}}\n").unwrap());

    let report = execute(&plan, &workspace, &CancelHandle::new());

    assert_eq!(statuses(&report), [[StepStatus::Sent; 2]]);
    let second = &server.received()[1];
    assert!(second.ends_with("{{oculto}}|myhttp-secret://env/MYHTTP_TOKEN|{{oculto}}"));
    assert!(second.contains("x-b: myhttp-secret://env/MYHTTP_TOKEN\r\n"));
    assert!(!second.contains("nao-deve-sair"));
    assert!(!second.contains(SECRET));
}

#[test]
fn secrets_never_reach_the_report() {
    // Longo o bastante para atravessar tanto o limite da mensagem quanto o do texto retido.
    let token = format!("tok-{}-fim", "Z9".repeat(6000));
    let session = "sessao-\"com aspas\"-123456";
    let login = json!({"access": token, "session": session}).to_string();
    let echo = json!({
        "short": format!("{}{SECRET}", "x".repeat(190)),
        "long": format!("{}{token}", "y".repeat(190)),
        "list": [session, "senha-da-ana"],
        "access_token": "resposta-sensivel-nao-extraida",
        "basic": "senha-basic-42",
    })
    .to_string();
    let server = Server::new(move |request| {
        if request.starts_with("GET /login") {
            reply(200, login.clone())
        } else {
            let mut answer = reply(200, echo.clone())?;
            answer.headers = vec![
                ("X-Echo".into(), SECRET.into()),
                ("Set-Cookie".into(), "id=cookie-secreto".into()),
            ];
            Some(answer)
        }
    });
    let workspace = workspace(
        json!({"chave": "myhttp-secret://env/MYHTTP_TOKEN"}),
        vec![
            request("login", &format!("{}/login", server.url), json!({})),
            request(
                "eco",
                &format!("{}/eco", server.url),
                json!({"auth_type": "Basic", "auth_name": "ana", "auth_value": "senha-basic-42",
                       "headers": "X-Key: {{chave}}"}),
            ),
        ],
    );
    let checks = |id: &str| {
        let mut current = step(id);
        current.assertions = vec![
            json_equals("$.short", json!(SECRET)),
            json_equals("$.long", json!("outro")),
            json_equals("$.list", json!([])),
            json_equals("$.basic", json!("x")),
            json_equals("$.access_token", json!("esperado-sensivel")),
            json_equals("$", json!(null)),
            Assertion::HeaderEquals {
                name: "X-Echo".into(),
                value: "x".into(),
            },
            Assertion::HeaderExists {
                name: "Set-Cookie".into(),
            },
        ];
        current
    };
    let mut login_step = step("login");
    login_step.extractions = vec![
        from_json("t", "$.access", true),
        from_json("s", "$.session", true),
    ];
    // Na própria etapa que extrai, antes de o relatório saber que é sensível.
    login_step.assertions = vec![
        json_equals("$.access", json!("x")),
        json_equals("$.session", json!("x")),
    ];
    let mut plan = plan(vec![checks("eco"), login_step, checks("eco")]);
    plan.on_error = ErrorPolicy::Continue;
    plan.data = Some(DataSet::from_csv(include_bytes!("fixtures/usuarios.csv")).unwrap());

    let report = execute(&plan, &workspace, &CancelHandle::new());

    assert!(server.received()[0].contains(SECRET));
    let text = serde_json::to_string(&report).unwrap();
    for leak in [
        "segredo-do",
        "tok-Z9",
        "Z9Z9",
        "sessao-",
        "com aspas",
        "senha-da-ana",
        "senha-basic",
        "resposta-sensivel",
        "esperado-sensivel",
        "cookie-secreto",
    ] {
        assert!(!text.contains(leak), "vazou {leak}");
    }
    assert!(text.contains("[REDACTED]"));
    for check in report
        .iterations
        .iter()
        .flat_map(|iteration| &iteration.steps)
        .flat_map(|step| &step.assertions)
    {
        assert!(check.message.chars().count() < 600, "{}", check.message);
    }
}

#[test]
fn authentication_credentials_are_masked_when_echoed() {
    let server = Server::new(|_| {
        reply(
            200,
            r#"{"a":"chave-acentuada-ção","b":"chave na URL 1234"}"#,
        )
    });
    let workspace = workspace(
        json!({}),
        vec![
            request(
                "bearer",
                &format!("{}/a", server.url),
                json!({"auth_type": "Bearer", "auth_value": "chave-acentuada-ção"}),
            ),
            request(
                "query",
                &format!("{}/b", server.url),
                json!({"auth_type": "API key na URL", "auth_name": "k",
                       "auth_value": "chave na URL 1234"}),
            ),
        ],
    );
    let echo = |id: &str, path: &str| {
        let mut current = step(id);
        current.assertions = vec![json_equals(path, json!("x"))];
        current
    };
    let mut plan = plan(vec![echo("bearer", "$.a"), echo("query", "$.b")]);
    plan.on_error = ErrorPolicy::Continue;

    let report = execute(&plan, &workspace, &CancelHandle::new());

    for step in &report.iterations[0].steps {
        assert_eq!(step.http_status, Some(200));
        assert!(
            step.assertions[0]
                .message
                .ends_with("recebido \"[REDACTED]\""),
            "{}",
            step.assertions[0].message
        );
    }
}

#[test]
fn inherited_credential_headers_are_sent_and_masked_when_echoed() {
    let server = Server::new(|_| reply(200, r#"{"a":"chave-herdada-77"}"#));
    // A chave vem da coleção, sem nada na própria requisição.
    let collection = json!({
        "version": 2,
        "collections": [{
            "id": "c", "name": "c", "variables": {},
            "headers": "X-Api-Key: chave-herdada-77",
            "requests": [request("herdado", &format!("{}/a", server.url), json!({}))]
        }],
        "environments": [{"id": "e", "name": "Teste", "variables": {}}]
    });
    let ws = Workspace::from_json(&serde_json::to_vec(&collection).unwrap()).unwrap();
    let mut current = step("herdado");
    current.assertions = vec![json_equals("$.a", json!("x"))];
    let mut plan = plan(vec![current]);
    plan.on_error = ErrorPolicy::Continue;

    let report = execute(&plan, &ws, &CancelHandle::new());

    assert!(server.received()[0].contains("chave-herdada-77"));
    let step = &report.iterations[0].steps[0];
    assert_eq!(step.http_status, Some(200));
    assert!(
        step.assertions[0]
            .message
            .ends_with("recebido \"[REDACTED]\""),
        "{}",
        step.assertions[0].message
    );
    assert!(
        !serde_json::to_string(&report)
            .unwrap()
            .contains("chave-herdada-77")
    );
}

#[test]
fn existence_checks_do_not_copy_the_response() {
    let passing = check(
        &fake(r#"{"conteudo":"do-corpo"}"#),
        vec![
            Assertion::JsonExists { path: "$".into() },
            Assertion::HeaderExists {
                name: "x-item".into(),
            },
        ],
    );
    assert_eq!(
        passing,
        [
            (
                true,
                "JSON $ existe: esperado presente; recebido presente".into()
            ),
            (
                true,
                "cabeçalho x-item existe: esperado presente; recebido presente".into()
            ),
        ]
    );
}

#[test]
fn sensitive_extraction_with_a_scheme_also_masks_the_token() {
    let server = Server::new(|request| {
        if request.starts_with("GET /login") {
            let mut answer = reply(200, "{}")?;
            answer.headers = vec![("X-Grant".into(), "Bearer abc-987654".into())];
            Some(answer)
        } else {
            reply(200, r#"{"eco":"abc-987654"}"#)
        }
    });
    let workspace = workspace(
        json!({}),
        vec![
            request("login", &format!("{}/login", server.url), json!({})),
            request("eco", &format!("{}/eco", server.url), json!({})),
        ],
    );
    let mut login = step("login");
    login.extractions = vec![Extraction {
        variable: "g".into(),
        source: Source::Header {
            name: "x-grant".into(),
        },
        sensitive: true,
    }];
    let mut echo = step("eco");
    echo.assertions = vec![json_equals("$.eco", json!("x"))];

    let report = execute(&plan(vec![login, echo]), &workspace, &CancelHandle::new());

    assert_eq!(
        report.iterations[0].steps[1].assertions[0].message,
        "JSON $.eco igual: esperado \"x\"; recebido \"[REDACTED]\""
    );
}

#[test]
fn failed_extraction_is_not_replaced_and_values_last_one_iteration() {
    let server = Server::new(|request| {
        if request.starts_with("GET /a?id=1 ") {
            reply(200, r#"{"v":"primeiro"}"#)
        } else {
            reply(200, "não é JSON")
        }
    });
    let workspace = workspace(
        json!({"v": "valor-antigo"}),
        vec![
            request("a", &format!("{}/a?id={{{{id}}}}", server.url), json!({})),
            request("b", &format!("{}/b?v={{{{v}}}}", server.url), json!({})),
        ],
    );
    let mut first = step("a");
    first.extractions = vec![from_json("v", "$.v", false)];
    let mut plan = plan(vec![first, step("b")]);
    plan.on_error = ErrorPolicy::Continue;
    plan.data = Some(DataSet::from_csv(b"id\n1\n2\n").unwrap());

    let report = execute(&plan, &workspace, &CancelHandle::new());

    assert_eq!(
        statuses(&report),
        [
            [StepStatus::Sent, StepStatus::Sent],
            [StepStatus::Failed, StepStatus::Failed]
        ]
    );
    let first = &report.iterations[0].steps[0];
    assert_eq!(first.extractions[0].message, "variável v: primeiro");
    let failed = &report.iterations[1].steps;
    assert_eq!(failed[0].http_status, Some(200));
    assert!(failed[0].extractions[0].message.contains("não é JSON"));
    assert!(
        failed[1]
            .error
            .as_deref()
            .unwrap()
            .contains("extração que falhou")
    );
    let received = server.received();
    assert_eq!(received.len(), 3);
    assert!(received[1].starts_with("GET /b?v=primeiro "));
}

#[test]
fn stop_policy_ends_the_whole_run() {
    let server = Server::new(|_| reply(500, "erro"));
    let workspace = workspace(
        json!({}),
        vec![request("r", &format!("{}/r", server.url), json!({}))],
    );
    let mut first = step("r");
    first.assertions = vec![Assertion::Status { expected: 200 }];
    let mut plan = plan(vec![first, step("r")]);
    plan.data = Some(DataSet::from_csv(b"n\n1\n2\n").unwrap());

    let report = execute(&plan, &workspace, &CancelHandle::new());

    assert!(!report.cancelled);
    assert_eq!(
        statuses(&report),
        [
            [StepStatus::Failed, StepStatus::NotExecuted],
            [StepStatus::NotExecuted; 2]
        ]
    );
    assert_eq!(
        report.iterations[0].steps[0].assertions[0].message,
        "status: esperado 200; recebido 500"
    );
    assert_eq!(server.received().len(), 1);
}

#[test]
fn cancelling_interrupts_the_current_send_and_the_following_steps() {
    let cancel = CancelHandle::new();
    let handle = cancel.clone();
    let server = Server::new(move |_| {
        handle.cancel();
        None
    });
    let workspace = workspace(
        json!({}),
        vec![request("r", &format!("{}/r", server.url), json!({}))],
    );
    let mut plan = plan(vec![step("r"), step("r")]);
    plan.on_error = ErrorPolicy::Continue;
    plan.data = Some(DataSet::from_csv(b"n\n1\n2\n").unwrap());

    let started = Instant::now();
    let report = execute(&plan, &workspace, &cancel);

    assert!(started.elapsed() < Duration::from_secs(20));
    assert!(report.cancelled);
    assert_eq!(
        statuses(&report),
        [
            [StepStatus::Failed, StepStatus::NotExecuted],
            [StepStatus::NotExecuted; 2]
        ]
    );
    let error = report.iterations[0].steps[0].error.as_deref().unwrap();
    assert!(error.contains("cancelada"), "{error}");
    assert_eq!(server.received().len(), 1);
}

/// Responde sem rede e, se pedido, cancela logo depois de responder.
struct Fake {
    body: &'static str,
    latency: Duration,
    cancel_after: Option<CancelHandle>,
}

impl Sender for Fake {
    fn send(
        &self,
        request: &PreparedRequest,
        _cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
        if let Some(cancel) = &self.cancel_after {
            cancel.cancel();
        }
        Ok(HttpResponse {
            status: 201,
            reason: None,
            version: HttpVersion::Http11,
            final_url: request.url.clone(),
            redirects: Vec::new(),
            headers: vec![
                ("x-item".into(), "um".into()),
                ("X-Item".into(), "dois".into()),
            ],
            body: self.body.as_bytes().to_vec(),
            content_type: None,
            timing: ResponseTiming {
                ttfb: self.latency,
                total: self.latency,
            },
        })
    }
}

fn fake(body: &'static str) -> Fake {
    Fake {
        body,
        latency: Duration::from_millis(50),
        cancel_after: None,
    }
}

fn local_workspace() -> Workspace {
    workspace(
        json!({}),
        vec![request("r", "http://127.0.0.1:1/", json!({}))],
    )
}

fn check(sender: &Fake, assertions: Vec<Assertion>) -> Vec<(bool, String)> {
    let mut only = step("r");
    only.assertions = assertions;
    let report = run(
        &plan(vec![only]),
        &local_workspace(),
        &resolver(),
        sender,
        &CancelHandle::new(),
    )
    .unwrap();
    report.iterations[0].steps[0]
        .assertions
        .iter()
        .map(|check| (check.passed, check.message.clone()))
        .collect()
}

#[test]
fn each_assertion_reports_expected_and_received() {
    let header = |name: &str, value: &str| Assertion::HeaderEquals {
        name: name.into(),
        value: value.into(),
    };
    let contains = |path: &str, value: Value| Assertion::JsonContains {
        path: path.into(),
        value,
    };
    let exists = |path: &str| Assertion::JsonExists { path: path.into() };
    let body = "\u{feff}{\"itens\":[{\"id\":7,\"nome\":\"caneta\"}],\"nada\":null}";
    let passing = check(
        &fake(body),
        vec![
            Assertion::Status { expected: 201 },
            Assertion::StatusRange { min: 200, max: 201 },
            Assertion::HeaderExists {
                name: "X-ITEM".into(),
            },
            header("x-item", "dois"),
            Assertion::HeaderContains {
                name: "x-item".into(),
                value: "oi".into(),
            },
            exists("$.nada"),
            json_equals("$.itens[0].id", json!(7)),
            contains("$.itens[0].nome", json!("ane")),
            contains("$.itens", json!({"id": 7, "nome": "caneta"})),
            contains("$.itens[0]", json!({"id": 7})),
            Assertion::MaxLatency { ms: 50 },
        ],
    );
    assert!(passing.iter().all(|(passed, _)| *passed), "{passing:?}");

    let failing = check(
        &fake(body),
        vec![
            Assertion::Status { expected: 200 },
            Assertion::StatusRange { min: 400, max: 499 },
            Assertion::HeaderExists {
                name: "x-outro".into(),
            },
            header("x-item", "três"),
            exists("$.itens[1].id"),
            exists("$.itens[0].id.x"),
            json_equals("$.itens[0].id", json!("7")),
            contains("$.itens[0].id", json!(7)),
            Assertion::MaxLatency { ms: 49 },
        ],
    );
    assert!(failing.iter().all(|(passed, _)| !*passed), "{failing:?}");
    let messages: Vec<&str> = failing
        .iter()
        .map(|(_, message)| message.as_str())
        .collect();
    assert_eq!(
        messages[1],
        "status: esperado entre 400 e 499; recebido 201"
    );
    assert_eq!(
        messages[2],
        "cabeçalho x-outro existe: esperado presente; recebido ausente"
    );
    assert_eq!(
        messages[3],
        "cabeçalho x-item igual: esperado \"três\"; recebido \"um\", \"dois\""
    );
    assert!(messages[4].ends_with("recebido caminho ausente na resposta"));
    assert_eq!(
        messages[6],
        "JSON $.itens[0].id igual: esperado \"7\"; recebido 7"
    );
    assert_eq!(
        messages[8],
        "latência: esperado no máximo 49 ms; recebido 50.0 ms"
    );

    let not_json = check(&fake("<html>"), vec![exists("$")]);
    assert_eq!(
        not_json[0],
        (
            false,
            "JSON $ existe: esperado presente; recebido a resposta não é JSON".into()
        )
    );
}

#[test]
fn cancelling_between_steps_keeps_the_finished_result() {
    let cancel = CancelHandle::new();
    let mut sender = fake("{}");
    sender.cancel_after = Some(cancel.clone());
    let report = run(
        &plan(vec![step("r"), step("r")]),
        &local_workspace(),
        &resolver(),
        &sender,
        &cancel,
    )
    .unwrap();
    assert!(report.cancelled);
    assert_eq!(
        statuses(&report),
        [[StepStatus::Sent, StepStatus::NotExecuted]]
    );
}

#[test]
fn invalid_plans_are_rejected_before_any_send() {
    let workspace = local_workspace();
    let with = |change: &dyn Fn(&mut Step)| {
        let mut second = step("r");
        change(&mut second);
        plan(vec![step("r"), second])
    };
    let mut unknown_environment = plan(vec![step("r")]);
    unknown_environment.environment = "x".into();
    let cases = [
        (plan(Vec::new()), PlanError::Empty),
        (unknown_environment, PlanError::EnvironmentNotFound),
        (
            with(&|s| s.request_id = "x".into()),
            PlanError::RequestNotFound { step: 2 },
        ),
        (
            with(&|s| s.assertions = vec![json_equals("itens[0]", json!(1))]),
            PlanError::Path { step: 2 },
        ),
        (
            with(&|s| s.extractions = vec![from_json("v", "$.a[-1]", false)]),
            PlanError::Path { step: 2 },
        ),
        (
            with(&|s| s.extractions = vec![from_json("{{v}}", "$", false)]),
            PlanError::Variable { step: 2 },
        ),
        (
            with(&|s| s.assertions = vec![Assertion::StatusRange { min: 3, max: 2 }]),
            PlanError::StatusRange { step: 2 },
        ),
        (
            with(&|s| s.assertions = vec![Assertion::HeaderExists { name: "a b".into() }]),
            PlanError::Header { step: 2 },
        ),
    ];
    let sender = fake("{}");
    for (plan, expected) in cases {
        let result = run(
            &plan,
            &workspace,
            &resolver(),
            &sender,
            &CancelHandle::new(),
        );
        assert_eq!(result, Err(expected));
    }
}

#[test]
fn review_shows_order_values_and_policy_without_secrets() {
    let workspace = workspace(
        json!({"base": "http://api.interno", "api_token": "texto-claro-123",
               "chave": "myhttp-secret://env/MYHTTP_TOKEN"}),
        vec![
            request(
                "login",
                "{{base}}/login?password=literal-999&u={{usuario}}",
                json!({}),
            ),
            request(
                "perfil",
                "{{base}}/{{sessao}}",
                json!({"headers": "A: {{api_token}}\nB: {{chave}}"}),
            ),
        ],
    );
    let mut login = step("login");
    login.extractions = vec![from_json("sessao", "$.s", true)];
    let mut plan = plan(vec![login, step("perfil")]);
    plan.data = Some(DataSet::from_csv(b"usuario,senha\nana,abc12345\n").unwrap());

    let summary = review(&plan, &workspace).unwrap();

    assert_eq!(summary.environment.as_deref(), Some("Teste"));
    assert_eq!(summary.on_error, ErrorPolicy::Stop);
    assert_eq!(summary.iterations, 1);
    assert_eq!(summary.steps[0].request_id, "login");
    assert_eq!(
        summary.steps[0].url,
        "{{base}}/login?password=&u={{usuario}}"
    );
    assert_eq!(summary.data_rows[0]["usuario"], "ana");
    assert_eq!(summary.data_rows[0]["senha"], "[REDACTED]");
    let variables: Vec<_> = summary.steps[1]
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.origin, v.value.as_deref()))
        .collect();
    assert_eq!(
        variables,
        [
            ("api_token", VariableOrigin::Environment, Some("[REDACTED]")),
            (
                "base",
                VariableOrigin::Environment,
                Some("http://api.interno")
            ),
            (
                "chave",
                VariableOrigin::Environment,
                Some("myhttp-secret://env/MYHTTP_TOKEN")
            ),
            ("sessao", VariableOrigin::Extraction, None),
        ]
    );

    plan.steps.swap(0, 1);
    let summary = review(&plan, &workspace).unwrap();
    assert!(
        summary.steps[0]
            .problem
            .as_deref()
            .unwrap()
            .contains("sessao")
    );
}

#[test]
fn graphql_is_reviewed_and_sent_as_an_envelope_without_plain_variables_as_credentials() {
    let server = Server::new(|_| reply(200, "ok"));
    let workspace = workspace(
        json!({"filtro": "ativos", "pagina": "3", "acesso": "token-literal-555"}),
        vec![request(
            "r",
            &format!("{}/graphql", server.url),
            json!({
                "method": "POST",
                "auth_type": "Bearer",
                "auth_value": "{{acesso}}",
                "graphql": {
                    "query": "{ viewer(filtro: \"{{filtro}}\") { id } }",
                    "variables": "{\"pagina\": {{pagina}}}"
                }
            }),
        )],
    );
    let plan = plan(vec![step("r")]);

    let summary = review(&plan, &workspace).unwrap();

    assert_eq!(summary.steps[0].problem, None);
    let variables: Vec<_> = summary.steps[0]
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.value.as_deref()))
        .collect();
    // Só a credencial da autenticação sai mascarada; o que está só na consulta e nas variáveis não.
    assert_eq!(
        variables,
        [
            ("acesso", Some("[REDACTED]")),
            ("filtro", Some("ativos")),
            ("pagina", Some("3")),
        ]
    );

    let report = execute(&plan, &workspace, &CancelHandle::new());

    assert_eq!(statuses(&report), [[StepStatus::Sent]]);
    let received = server.received();
    let (head, body) = received[0].split_once("\r\n\r\n").unwrap();
    assert!(head.starts_with("POST /graphql "), "{head}");
    assert!(
        head.contains("authorization: Bearer token-literal-555\r\n"),
        "{head}"
    );
    let body: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        body,
        json!({
            "query": "{ viewer(filtro: \"ativos\") { id } }",
            "variables": {"pagina": 3}
        })
    );
}

#[test]
fn review_masks_variables_used_by_authentication() {
    let mut workspace = workspace(
        json!({"chave": "{{interna}}", "interna": "token-literal-777", "usuario": "ana",
               "solo": "usuario-token-999", "base": "http://api.interno"}),
        vec![
            request(
                "publica",
                "{{base}}/{{interna}}",
                json!({"auth_type": "Nenhuma"}),
            ),
            request("herdada", "{{base}}", json!({})),
            request(
                "senha",
                "{{base}}",
                json!({"auth_type": "Basic", "auth_name": "{{usuario}}",
                       "auth_value": "{{coluna}}{{indefinida}}"}),
            ),
            request(
                "sem-senha",
                "{{base}}",
                json!({"auth_type": "Basic", "auth_name": "{{solo}}"}),
            ),
        ],
    );
    workspace.collections[0].auth_type = AuthType::Bearer;
    workspace.collections[0].auth_value = "{{chave}}".into();
    let mut plan = plan(vec![
        step("publica"),
        step("herdada"),
        step("senha"),
        step("sem-senha"),
    ]);
    plan.data = Some(DataSet::from_csv(b"coluna\nda-coluna-888\n").unwrap());

    let summary = review(&plan, &workspace).unwrap();

    let text = serde_json::to_string(&summary).unwrap();
    for leak in ["token-literal-777", "da-coluna-888", "usuario-token-999"] {
        assert!(!text.contains(leak), "vazou {leak}");
    }
    assert_eq!(summary.data_rows[0]["coluna"], "[REDACTED]");
    // Só o que alimenta a credencial é mascarado.
    assert!(text.contains("http://api.interno"));
}

#[test]
fn review_keeps_the_basic_user_visible() {
    let workspace = workspace(
        json!({"usuario": "ana", "s": "s3nh4-literal"}),
        vec![request(
            "r",
            "http://127.0.0.1:1/",
            json!({"auth_type": "Basic", "auth_name": "{{usuario}}", "auth_value": "{{s}}"}),
        )],
    );

    let summary = review(&plan(vec![step("r")]), &workspace).unwrap();

    let values: Vec<_> = summary.steps[0]
        .variables
        .iter()
        .map(|v| (v.name.as_str(), v.value.as_deref()))
        .collect();
    assert_eq!(
        values,
        [("s", Some("[REDACTED]")), ("usuario", Some("ana"))]
    );
}

#[test]
fn review_ends_on_a_variable_chain_deeper_than_the_core_allows() {
    let mut variables: serde_json::Map<String, Value> = (0..39)
        .map(|index| {
            (
                format!("v{index}"),
                format!("{{{{v{}}}}}", index + 1).into(),
            )
        })
        .collect();
    variables.insert("v39".into(), "literal".into());
    let workspace = workspace(
        variables.into(),
        vec![request(
            "r",
            "http://127.0.0.1:1/",
            json!({"auth_type": "Bearer", "auth_value": "{{v0}}"}),
        )],
    );
    // Numa outra thread, para que uma regressão falhe em vez de travar os testes.
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || sender.send(review(&plan(vec![step("r")]), &workspace)));

    let summary = receiver
        .recv_timeout(Duration::from_secs(10))
        .expect("a prévia não terminou")
        .unwrap();

    let problem = summary.steps[0].problem.as_deref().unwrap();
    assert!(problem.contains("circular ou profunda"), "{problem}");
    // Referência circular não é variável indefinida: nenhum script a resolve.
    assert_eq!(summary.steps[0].issues[0].variable, None);
}

#[test]
fn review_issues_name_only_the_undefined_variables() {
    let requests = || vec![request("r", "http://127.0.0.1:1/{{token}}", json!({}))];
    let summary = review(&plan(vec![step("r")]), &workspace(json!({}), requests())).unwrap();
    let reviewed = &summary.steps[0];
    assert_eq!(reviewed.issues.len(), 1);
    assert_eq!(reviewed.issues[0].variable.as_deref(), Some("token"));
    // `problem` continua com o mesmo texto, para o engine e o relatório.
    assert_eq!(
        reviewed.problem.as_deref(),
        Some(reviewed.issues[0].message.as_str())
    );
    assert!(reviewed.issues[0].message.contains("token"), "{reviewed:?}");
    // O JSON da revisão continua igual: a lista de problemas não sai nele.
    let exported = serde_json::to_value(reviewed).unwrap();
    assert!(exported.get("issues").is_none(), "{exported}");
    assert!(exported.get("problem").is_some(), "{exported}");

    // Chave de faker desconhecida não é variável que um script poderia definir.
    let fake = vec![request(
        "r",
        "http://127.0.0.1:1/{{faker.nao_existe}}",
        json!({}),
    )];
    let summary = review(&plan(vec![step("r")]), &workspace(json!({}), fake)).unwrap();
    assert!(summary.steps[0].problem.is_some());
    assert_eq!(summary.steps[0].issues[0].variable, None);
}

#[test]
fn review_tells_which_rows_lack_a_data_column() {
    let requests = || vec![request("r", "http://127.0.0.1:1/{{id}}", json!({}))];
    let mut plan = plan(vec![step("r")]);
    plan.data = Some(DataSet::from_json(br#"[{"id":1},{},{"id":3}]"#).unwrap());
    let variables =
        |summary: &Review| -> Vec<(String, VariableOrigin, Option<String>, Vec<usize>)> {
            summary.steps[0]
                .variables
                .iter()
                .map(|v| {
                    (
                        v.name.clone(),
                        v.origin,
                        v.value.clone(),
                        v.missing_rows.clone(),
                    )
                })
                .collect()
        };

    // Sem outra definição, a linha que não tem a coluna não pode ser preparada.
    let summary = review(&plan, &workspace(json!({}), requests())).unwrap();
    assert_eq!(
        variables(&summary),
        [("id".into(), VariableOrigin::Data, None, vec![2])]
    );
    let problem = summary.steps[0].problem.as_deref().unwrap();
    assert!(problem.starts_with("Iteração 2: "), "{problem}");

    // Com uma definição no ambiente, a prévia mostra também o que ela usa.
    let fallback = workspace(json!({"id": "{{padrao}}", "padrao": "7"}), requests());
    let summary = review(&plan, &fallback).unwrap();
    assert_eq!(
        variables(&summary),
        [
            ("id".into(), VariableOrigin::Data, None, vec![2]),
            (
                "padrao".into(),
                VariableOrigin::Environment,
                Some("7".into()),
                Vec::new()
            ),
        ]
    );
    assert_eq!(summary.steps[0].problem, None);
}

#[test]
fn extracted_cookie_value_is_masked_on_its_own() {
    let server = Server::new(|request| {
        let mut answer = reply(200, r#"{"eco":"valor-do-cookie-123"}"#)?;
        if request.starts_with("GET /login") {
            answer.headers = vec![(
                "Set-Cookie".into(),
                "id=\"valor-do-cookie-123\"; Path=/; HttpOnly".into(),
            )];
        }
        Some(answer)
    });
    let workspace = workspace(
        json!({}),
        vec![
            request("login", &format!("{}/login", server.url), json!({})),
            request("eco", &format!("{}/eco", server.url), json!({})),
        ],
    );
    let mut login = step("login");
    login.extractions = vec![Extraction {
        variable: "c".into(),
        source: Source::Header {
            name: "set-cookie".into(),
        },
        sensitive: false,
    }];
    login.assertions = vec![json_equals("$.eco", json!("x"))];
    let mut echo = step("eco");
    echo.assertions = vec![json_equals("$.eco", json!("x"))];
    let mut plan = plan(vec![login, echo]);
    plan.on_error = ErrorPolicy::Continue;

    let report = execute(&plan, &workspace, &CancelHandle::new());

    for step in &report.iterations[0].steps {
        assert_eq!(
            step.assertions[0].message,
            "JSON $.eco igual: esperado \"x\"; recebido \"[REDACTED]\""
        );
    }
}

#[test]
fn repeated_extraction_that_fails_leaves_the_variable_unavailable() {
    let server = Server::new(|_| reply(200, r#"{"v":"primeiro"}"#));
    let workspace = workspace(
        json!({}),
        vec![
            request("a", &format!("{}/a", server.url), json!({})),
            request("b", &format!("{}/b?v={{{{v}}}}", server.url), json!({})),
        ],
    );
    let mut first = step("a");
    first.extractions = vec![
        from_json("v", "$.v", false),
        from_json("v", "$.ausente", false),
    ];
    let mut plan = plan(vec![first, step("b")]);
    plan.on_error = ErrorPolicy::Continue;

    let report = execute(&plan, &workspace, &CancelHandle::new());

    assert_eq!(
        statuses(&report),
        [[StepStatus::Failed, StepStatus::Failed]]
    );
    let error = report.iterations[0].steps[1].error.as_deref().unwrap();
    assert!(error.contains("extração que falhou"), "{error}");
    assert_eq!(server.received().len(), 1);
}

#[test]
fn plan_round_trips_without_data() {
    let mut first = step("r");
    first.assertions = vec![Assertion::Status { expected: 200 }];
    first.extractions = vec![from_json("v", "$.v", true)];
    let mut original = plan(vec![first]);
    original.on_error = ErrorPolicy::Continue;
    original.data = Some(DataSet::from_csv(b"senha\nabc12345\n").unwrap());

    let text = serde_json::to_string(&original).unwrap();

    assert!(!text.contains("abc12345"));
    let restored: Plan = serde_json::from_str(&text).unwrap();
    assert_eq!(restored.steps, original.steps);
    assert_eq!(restored.on_error, ErrorPolicy::Continue);
    assert!(restored.data.is_none());
}
