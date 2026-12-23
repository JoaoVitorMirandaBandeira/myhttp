use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use myhttp_core::{PreparedRequest, Workspace};
use myhttp_runner::{
    DataSet, Plan, PlanError, Progress, Report, Sender, Step, StepStatus, run, run_with_progress,
};
use myhttp_secrets::{MapEnv, MemorySecretStore, SecretResolver};
use myhttp_transport::{CancelHandle, HttpResponse, HttpVersion, ResponseTiming, TransportError};
use serde_json::{Value, json};

const LATENCY: Duration = Duration::from_millis(50);

/// Envio falso: guarda as URLs que sairiam e responde sem rede.
struct Recorder {
    status: u16,
    body: &'static str,
    urls: Mutex<Vec<String>>,
    requests: Mutex<Vec<PreparedRequest>>,
}

impl Recorder {
    fn new(status: u16) -> Self {
        Self::with_body(status, "{}")
    }

    fn with_body(status: u16, body: &'static str) -> Self {
        Self {
            status,
            body,
            urls: Mutex::new(Vec::new()),
            requests: Mutex::new(Vec::new()),
        }
    }

    fn urls(&self) -> Vec<String> {
        self.urls.lock().unwrap().clone()
    }

    fn requests(&self) -> Vec<PreparedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

impl Sender for Recorder {
    fn send(
        &self,
        request: &PreparedRequest,
        _cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
        self.urls.lock().unwrap().push(request.url.to_string());
        self.requests.lock().unwrap().push(request.clone());
        Ok(HttpResponse {
            status: self.status,
            reason: None,
            version: HttpVersion::Http11,
            final_url: request.url.clone(),
            redirects: Vec::new(),
            headers: Vec::new(),
            body: self.body.as_bytes().to_vec(),
            content_type: None,
            timing: ResponseTiming {
                ttfb: LATENCY,
                total: LATENCY,
            },
        })
    }
}

fn resolver() -> SecretResolver {
    SecretResolver::new(
        Box::new(MemorySecretStore::new()),
        Box::new(MapEnv(BTreeMap::new())),
    )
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

fn continuing(steps: Vec<Step>) -> Plan {
    Plan {
        on_error: myhttp_runner::ErrorPolicy::Continue,
        ..plan(steps)
    }
}

fn execute(plan: &Plan, workspace: &Workspace, sender: &dyn Sender) -> Report {
    run(plan, workspace, &resolver(), sender, &CancelHandle::new()).unwrap()
}

fn statuses(report: &Report) -> Vec<Vec<StepStatus>> {
    report
        .iterations
        .iter()
        .map(|iteration| iteration.steps.iter().map(|step| step.status).collect())
        .collect()
}

#[test]
fn env_written_by_a_script_reaches_later_steps_and_iterations() {
    let ws = workspace(
        json!({"base": "https://api.test", "modo": "inicial"}),
        vec![
            request("c", "{{base}}/c?m={{modo}}", json!({})),
            request(
                "a",
                "{{base}}/a",
                json!({"script_before": "env.modo = 'novo';"}),
            ),
            request("b", "{{base}}/b?m={{modo}}", json!({})),
        ],
    );
    let data = DataSet::from_csv(b"linha\n1\n2\n").unwrap();
    let plan = Plan {
        data: Some(data),
        ..plan(vec![step("c"), step("a"), step("b")])
    };
    let sender = Recorder::new(200);
    let report = execute(&plan, &ws, &sender);
    assert_eq!(
        sender.urls(),
        [
            "https://api.test/c?m=inicial",
            "https://api.test/a",
            "https://api.test/b?m=novo",
            "https://api.test/c?m=novo",
            "https://api.test/a",
            "https://api.test/b?m=novo",
        ]
    );
    assert_eq!(report.iterations.len(), 2);
    assert!(!report.cancelled);
}

#[test]
fn request_and_data_values_still_win_over_the_env_written_by_scripts() {
    let ws = workspace(
        json!({"base": "https://api.test", "modo": "ambiente"}),
        vec![
            request(
                "r",
                "{{base}}/r?m={{modo}}",
                json!({"variables": {"modo": "requisicao"}}),
            ),
            request(
                "s",
                "{{base}}/s?m={{modo}}",
                json!({"script_before": "env.modo = 'script';"}),
            ),
        ],
    );
    let sender = Recorder::new(200);
    execute(&plan(vec![step("s"), step("r")]), &ws, &sender);
    assert_eq!(
        sender.urls(),
        [
            "https://api.test/s?m=script",
            "https://api.test/r?m=requisicao"
        ]
    );

    let sender = Recorder::new(200);
    let data = DataSet::from_csv(b"modo\ndados\n").unwrap();
    let plan = Plan {
        data: Some(data),
        ..plan(vec![step("s")])
    };
    execute(&plan, &ws, &sender);
    assert_eq!(sender.urls(), ["https://api.test/s?m=dados"]);
}

#[test]
fn writing_env_without_an_environment_is_an_error_and_sends_nothing() {
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![request(
            "a",
            "{{base}}/a",
            json!({"script_before": "env.modo = 'x';"}),
        )],
    );
    let plan = Plan {
        steps: vec![step("a")],
        ..Plan::default()
    };
    let sender = Recorder::new(200);
    let report = execute(&plan, &ws, &sender);
    assert!(sender.urls().is_empty());
    assert_eq!(statuses(&report), [[StepStatus::Failed]]);
    let message = report.iterations[0].steps[0]
        .script_before
        .as_ref()
        .and_then(|script| script.error.clone())
        .unwrap();
    assert!(message.contains("Escolha um ambiente para o script gravar variáveis."));
}

#[test]
fn a_before_error_blocks_the_send_and_drops_env_while_an_after_error_keeps_it() {
    let ws = workspace(
        json!({"base": "https://api.test", "modo": "inicial"}),
        vec![
            request(
                "a",
                "{{base}}/a",
                json!({"script_before": "env.modo = 'descartado'; throw new Error('antes');"}),
            ),
            request("b", "{{base}}/b?m={{modo}}", json!({})),
            request(
                "c",
                "{{base}}/c",
                json!({"script_after": "env.modo = 'depois'; throw new Error('depois');"}),
            ),
            request("d", "{{base}}/d?m={{modo}}", json!({})),
        ],
    );
    let sender = Recorder::new(200);
    let report = execute(
        &continuing(vec![step("a"), step("b"), step("c"), step("d")]),
        &ws,
        &sender,
    );
    assert_eq!(
        sender.urls(),
        [
            "https://api.test/b?m=inicial",
            "https://api.test/c",
            "https://api.test/d?m=depois",
        ]
    );
    assert_eq!(
        statuses(&report),
        [[
            StepStatus::Failed,
            StepStatus::Sent,
            StepStatus::Failed,
            StepStatus::Sent,
        ]]
    );
    let steps = &report.iterations[0].steps;
    assert_eq!(steps[0].http_status, None);
    assert!(steps[0].error.is_none(), "o erro de antes fica no script");
    assert!(
        steps[0]
            .script_before
            .as_ref()
            .and_then(|script| script.error.as_deref())
            .is_some_and(|message| message.contains("antes"))
    );
    assert!(steps[2].script_after.as_ref().unwrap().error.is_some());
}

#[test]
fn cancelling_interrupts_a_running_script_and_the_following_steps() {
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![
            request(
                "a",
                "{{base}}/a",
                json!({"script_before": "while (true) {}"}),
            ),
            request("b", "{{base}}/b", json!({})),
        ],
    );
    let cancel = CancelHandle::new();
    let trigger = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        trigger.cancel();
    });
    let sender = Recorder::new(200);
    let started = Instant::now();
    let report = run(
        &plan(vec![step("a"), step("b")]),
        &ws,
        &resolver(),
        &sender,
        &cancel,
    )
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(sender.urls().is_empty());
    assert!(report.cancelled);
    assert_eq!(
        statuses(&report),
        [[StepStatus::Failed, StepStatus::NotExecuted]]
    );
    let message = report.iterations[0].steps[0]
        .script_before
        .as_ref()
        .and_then(|script| script.error.clone())
        .unwrap();
    assert_eq!(message, "O script foi cancelado.");
}

#[test]
fn values_a_script_reads_or_writes_under_sensitive_names_never_reach_the_report() {
    let ws = workspace(
        json!({"base": "https://api.test", "api_token": "segredo-lido-1234"}),
        vec![request(
            "a",
            "{{base}}/a",
            json!({
                "script_before": "console.log('lido ' + env.api_token); env.api_token = 'gravado-9999'; console.log('depois ' + env.api_token); teste('ok', true);"
            }),
        )],
    );
    let sender = Recorder::new(200);
    let report = execute(&plan(vec![step("a")]), &ws, &sender);
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("segredo-lido-1234"), "{json}");
    assert!(!json.contains("gravado-9999"), "{json}");
    assert!(json.contains("[REDACTED]"), "{json}");
    let script = report.iterations[0].steps[0]
        .script_before
        .as_ref()
        .unwrap();
    assert!(script.logs.iter().all(|line| line.contains("[REDACTED]")));
    assert_eq!(script.tests[0].name, "ok");
    assert!(script.tests[0].passed);
}

#[test]
fn a_failed_test_fails_the_step_but_the_request_is_sent() {
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![
            request(
                "a",
                "{{base}}/a",
                json!({"script_after": "teste('passa', true); teste('falha', false);"}),
            ),
            request("b", "{{base}}/b", json!({"script_before": "   \n  "})),
        ],
    );
    let sender = Recorder::new(200);
    let report = execute(&continuing(vec![step("a"), step("b")]), &ws, &sender);
    assert_eq!(sender.urls().len(), 2);
    assert_eq!(statuses(&report), [[StepStatus::Failed, StepStatus::Sent]]);
    let script = report.iterations[0].steps[0].script_after.as_ref().unwrap();
    assert_eq!(script.tests.len(), 2);
    assert!(!script.tests[1].passed);
    let blank = &report.iterations[0].steps[1];
    assert!(blank.script_before.is_none() && blank.script_after.is_none());
}

#[test]
fn graphql_body_is_unavailable_to_scripts_and_nothing_is_sent() {
    // Como na janela: ler ou gravar `req.body` numa requisição GraphQL é erro do script.
    for text in ["console.log(req.body);", "req.body = '{\"x\": 1}';"] {
        let workspace = workspace(
            json!({}),
            vec![request(
                "g",
                "http://example.invalid/graphql",
                json!({
                    "method": "POST",
                    "graphql": {"query": "{ viewer { id } }", "variables": "{}"},
                    "script_before": text
                }),
            )],
        );
        let sender = Recorder::new(200);

        let report = execute(&plan(vec![step("g")]), &workspace, &sender);

        assert_eq!(statuses(&report), [[StepStatus::Failed]], "{text}");
        assert!(sender.urls().is_empty(), "{text}");
        let message = report.iterations[0].steps[0]
            .script_before
            .as_ref()
            .and_then(|script| script.error.clone())
            .unwrap();
        assert!(
            message.contains("Corpo indisponível em GraphQL"),
            "{message}"
        );
    }
}

#[test]
fn graphql_script_that_fails_to_write_body_still_sends_the_envelope_with_its_header_change() {
    // A gravação falha dentro do script, que a captura. O cabeçalho muda e segue; o corpo é o
    // envelope original, com a consulta e as variáveis como foram escritas.
    let workspace = workspace(
        json!({}),
        vec![request(
            "g",
            "http://example.invalid/graphql",
            json!({
                "method": "POST",
                "graphql": {"query": "{ viewer { id } }", "variables": "{\"pagina\": 2}"},
                "script_before": "try { req.body = '{\"x\": 1}'; } catch (e) {} req.headers['X-Teste'] = 'ok';"
            }),
        )],
    );
    let sender = Recorder::new(200);

    let report = execute(&plan(vec![step("g")]), &workspace, &sender);

    assert_eq!(statuses(&report), [[StepStatus::Sent]]);
    let sent = sender.requests();
    assert_eq!(sent.len(), 1);
    let body: Value = serde_json::from_slice(sent[0].body.as_deref().unwrap()).unwrap();
    assert_eq!(
        body,
        json!({"query": "{ viewer { id } }", "variables": {"pagina": 2}})
    );
    assert!(
        sent[0]
            .headers
            .iter()
            .any(|(name, value)| name.as_str() == "x-teste" && value.as_bytes() == b"ok"),
        "{:?}",
        sent[0].headers
    );
}

#[test]
fn a_script_that_only_changes_the_path_keeps_params_encoded() {
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![request(
            "a",
            "{{base}}/a",
            json!({
                "params": "q={{termo}}",
                "variables": {"termo": "a&b"},
                "script_before": "req.url = req.url.replace('/a', '/novo');"
            }),
        )],
    );
    let sender = Recorder::new(200);
    execute(&plan(vec![step("a")]), &ws, &sender);
    assert_eq!(sender.urls(), ["https://api.test/novo?q=a%26b"]);
}

#[test]
fn progress_reports_each_executed_step_without_texts() {
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![
            request(
                "a",
                "{{base}}/a",
                json!({"script_after": "teste('passa', true); teste('falha', false);"}),
            ),
            request("b", "{{base}}/b", json!({})),
        ],
    );
    let sender = Recorder::new(201);
    let mut events = Vec::new();
    run_with_progress(
        &plan(vec![step("a"), step("b")]),
        &ws,
        &resolver(),
        &sender,
        &CancelHandle::new(),
        &mut |event| events.push(event),
    )
    .unwrap();
    assert_eq!(
        events,
        [
            Progress::Started {
                iteration: 1,
                step: 1,
            },
            Progress::Finished {
                iteration: 1,
                step: 1,
                status: StepStatus::Failed,
                http_status: Some(201),
                latency_ms: Some(50),
                tests_passed: 1,
                tests_total: 2,
            },
        ]
    );
}

#[test]
fn a_folder_plan_follows_the_tree_with_subfolders_first() {
    let ws = Workspace::from_json(
        &serde_json::to_vec(&json!({
            "version": 2,
            "collections": [{
                "id": "c",
                "name": "c",
                "folders": [{"id": "f1", "path": "Admin"}],
                "requests": [
                    request("r1", "https://api.test/1", json!({})),
                    request("r2", "https://api.test/2", json!({"folder": "Admin / Sub"})),
                    request("r3", "https://api.test/3", json!({"folder": "Admin"})),
                    request("r4", "https://api.test/4", json!({"folder": "Outra"})),
                    request("r5", "https://api.test/5", json!({"folder": "Admin / Sub"})),
                ],
                "variables": {}
            }],
            "environments": []
        }))
        .unwrap(),
    )
    .unwrap();
    let ids = |plan: Result<Plan, PlanError>| -> Vec<String> {
        plan.unwrap()
            .steps
            .into_iter()
            .map(|step| step.request_id)
            .collect()
    };
    assert_eq!(
        ids(Plan::from_folder(&ws, "c", "")),
        ["r2", "r5", "r3", "r4", "r1"]
    );
    assert_eq!(
        ids(Plan::from_folder(&ws, "c", "Admin")),
        ["r2", "r5", "r3"]
    );
    assert_eq!(
        ids(Plan::from_folder(&ws, "c", "Admin / Sub")),
        ["r2", "r5"]
    );
    assert_eq!(
        Plan::from_folder(&ws, "c", "Nada").unwrap_err(),
        PlanError::FolderNotFound
    );
    assert_eq!(
        Plan::from_folder(&ws, "x", "").unwrap_err(),
        PlanError::CollectionNotFound
    );
}

/// Workspace com a lista de segredos do ambiente, como a janela a grava.
fn workspace_with_secret_flags(
    variables: Value,
    secrets: Value,
    requests: Vec<Value>,
) -> Workspace {
    Workspace::from_json(
        &serde_json::to_vec(&json!({
            "version": 2,
            "collections": [
                {"id": "c", "name": "c", "requests": requests, "variables": {}}
            ],
            "environments": [{
                "id": "e",
                "name": "Teste",
                "variables": variables,
                "desktop_secret_variables": secrets
            }]
        }))
        .unwrap(),
    )
    .unwrap()
}

/// Resposta com `id` extraível, para testar a precedência de uma extração sobre `env`.
#[test]
fn an_extraction_wins_over_the_env_written_by_a_script() {
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![
            request("e", "{{base}}/e", json!({})),
            request(
                "s",
                "{{base}}/s?i={{item}}",
                json!({"script_before": "env.item = 'script';"}),
            ),
        ],
    );
    let mut first = step("e");
    first.extractions.push(myhttp_runner::Extraction {
        variable: "item".into(),
        source: myhttp_runner::Source::Json {
            path: "$.id".into(),
        },
        sensitive: false,
    });
    let sender = Recorder::with_body(200, r#"{"id": "extraido"}"#);
    execute(&plan(vec![first, step("s")]), &ws, &sender);
    assert_eq!(
        sender.urls(),
        ["https://api.test/e", "https://api.test/s?i=extraido"]
    );
}

#[test]
fn a_value_a_script_overwrites_or_discards_stays_out_of_the_report() {
    let ws = workspace(
        json!({"base": "https://api.test", "api_token": "inicial"}),
        vec![request(
            "a",
            "{{base}}/a",
            json!({
                "script_before": "env.api_token = 'descartado-5555'; throw new Error('erro com descartado-5555');"
            }),
        )],
    );
    let sender = Recorder::new(200);
    let report = execute(&plan(vec![step("a")]), &ws, &sender);
    assert!(sender.urls().is_empty());
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("descartado-5555"), "{json}");
    assert!(json.contains("[REDACTED]"), "{json}");
}

#[test]
fn a_variable_that_started_as_a_vault_reference_masks_what_a_script_writes_to_it() {
    let ws = workspace(
        json!({"base": "https://api.test", "modo": "myhttp-secret://env/MYHTTP_TESTE_TOKEN"}),
        vec![request(
            "a",
            "{{base}}/a",
            json!({
                "script_before": "env.modo = 'literal-8888'; console.log('gravado ' + env.modo); teste('ok', true);"
            }),
        )],
    );
    let resolver = SecretResolver::new(
        Box::new(MemorySecretStore::new()),
        Box::new(MapEnv(BTreeMap::from([(
            "MYHTTP_TESTE_TOKEN".to_owned(),
            "segredo-ref-7777".to_owned(),
        )]))),
    );
    let sender = Recorder::new(200);
    let report = run(
        &plan(vec![step("a")]),
        &ws,
        &resolver,
        &sender,
        &CancelHandle::new(),
    )
    .unwrap();
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("literal-8888"), "{json}");
    assert!(json.contains("[REDACTED]"), "{json}");
}

#[test]
fn a_variable_the_environment_marks_as_secret_masks_what_scripts_read_from_it() {
    let ws = workspace_with_secret_flags(
        json!({"base": "https://api.test", "modo": "segredo-marcado-6666"}),
        json!(["modo"]),
        vec![request(
            "a",
            "{{base}}/a",
            json!({"script_before": "console.log('valor ' + env.modo);"}),
        )],
    );
    let sender = Recorder::new(200);
    let report = execute(&plan(vec![step("a")]), &ws, &sender);
    let json = serde_json::to_string(&report).unwrap();
    assert!(!json.contains("segredo-marcado-6666"), "{json}");
    assert_eq!(sender.urls().len(), 1);
}

/// Um script que mexe só na consulta: `req.url` ganha um parâmetro no fim.
fn query_change(params: &str, own_url: &str) -> (Vec<String>, Report) {
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![request(
            "a",
            own_url,
            json!({
                "params": params,
                "script_before": "req.url = req.url + '&x=1';"
            }),
        )],
    );
    let sender = Recorder::new(200);
    let report = execute(&plan(vec![step("a")]), &ws, &sender);
    (sender.urls(), report)
}

#[test]
fn a_query_change_keeps_encoded_parameters_as_they_were() {
    let (urls, report) = query_change("q=a+b", "{{base}}/a");
    assert_eq!(report.iterations[0].steps[0].status, StepStatus::Sent);
    assert!(urls[0].contains("q=a%2Bb"), "{}", urls[0]);
    assert!(urls[0].contains("x=1"), "{}", urls[0]);

    let (urls, _) = query_change("q=a&b", "{{base}}/a");
    assert!(urls[0].contains("q=a%26b"), "{}", urls[0]);

    let (urls, report) = query_change("q=100%", "{{base}}/a");
    assert_eq!(report.iterations[0].steps[0].status, StepStatus::Sent);
    assert!(urls[0].contains("q=100%25"), "{}", urls[0]);
}

#[test]
fn a_query_change_keeps_what_the_url_already_had() {
    let (urls, report) = query_change("", "{{base}}/a?flag");
    assert_eq!(report.iterations[0].steps[0].status, StepStatus::Sent);
    assert!(
        urls[0].contains("flag") && urls[0].contains("x=1"),
        "{}",
        urls[0]
    );

    let (urls, report) = query_change("", "{{base}}/a?q=a%0Ab");
    assert_eq!(report.iterations[0].steps[0].status, StepStatus::Sent);
    assert!(urls[0].contains("q=a%0Ab"), "{}", urls[0]);
}

#[test]
fn an_invalid_method_from_a_script_stops_before_the_env_is_written() {
    let ws = workspace(
        json!({"base": "https://api.test", "modo": "inicial"}),
        vec![
            request(
                "a",
                "{{base}}/a",
                json!({"script_before": "req.method = 'GE T'; env.modo = 'novo';"}),
            ),
            request("b", "{{base}}/b?m={{modo}}", json!({})),
        ],
    );
    let sender = Recorder::new(200);
    let report = execute(&continuing(vec![step("a"), step("b")]), &ws, &sender);
    assert_eq!(sender.urls(), ["https://api.test/b?m=inicial"]);
    assert_eq!(statuses(&report), [[StepStatus::Failed, StepStatus::Sent]]);
    let error = report.iterations[0].steps[0].error.clone().unwrap();
    assert!(error.contains("método inválido"), "{error}");
}

#[test]
fn a_long_test_name_does_not_count_as_a_lost_test() {
    let name = "x".repeat(5000);
    let script = format!("teste('{name}', true);");
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![request("a", "{{base}}/a", json!({"script_after": script}))],
    );
    let sender = Recorder::new(200);
    let report = execute(&plan(vec![step("a")]), &ws, &sender);
    assert_eq!(statuses(&report), [[StepStatus::Sent]]);
    let script = report.iterations[0].steps[0].script_after.as_ref().unwrap();
    assert!(!script.tests_truncated);
    assert!(script.tests[0].passed);
}

#[test]
fn a_short_value_under_a_sensitive_looking_name_is_not_masked_in_the_report() {
    // "author" parece segredo pelo nome, mas "Ana" é só um palpite: não pode trocar o relatório.
    let ws = workspace(
        json!({"base": "https://api.test", "author": "Ana"}),
        vec![request(
            "a",
            "{{base}}/a",
            json!({
                "script_before": "console.log('autora ' + env.author); teste('Ana lida', env.author === 'Ana');"
            }),
        )],
    );
    let sender = Recorder::new(200);
    let report = execute(&plan(vec![step("a")]), &ws, &sender);
    let script = report.iterations[0].steps[0]
        .script_before
        .as_ref()
        .unwrap();
    assert_eq!(script.logs, ["autora Ana"]);
    assert_eq!(script.tests[0].name, "Ana lida");
    assert_eq!(sender.urls().len(), 1);
}

#[test]
fn a_short_value_the_environment_marks_as_secret_stays_masked() {
    let ws = workspace_with_secret_flags(
        json!({"base": "https://api.test", "modo": "ab"}),
        json!(["modo"]),
        vec![request(
            "a",
            "{{base}}/a",
            json!({"script_before": "console.log('valor ' + env.modo);"}),
        )],
    );
    let sender = Recorder::new(200);
    let report = execute(&plan(vec![step("a")]), &ws, &sender);
    let script = report.iterations[0].steps[0]
        .script_before
        .as_ref()
        .unwrap();
    assert_eq!(script.logs, ["valor [REDACTED]"]);
}

#[test]
fn a_sensitive_variable_that_started_as_a_vault_reference_masks_short_values_written_to_it() {
    // A variável está só na requisição, fora do ambiente: o nome sensível e a referência inicial
    // ainda valem como segredo.
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![request(
            "a",
            "{{base}}/a",
            json!({
                "variables": {"token": "myhttp-secret://env/MYHTTP_TESTE_TOKEN"},
                "script_before": "env.token = 'ab'; console.log('gravado ' + env.token);"
            }),
        )],
    );
    let sender = Recorder::new(200);
    let report = execute(&plan(vec![step("a")]), &ws, &sender);
    let script = report.iterations[0].steps[0]
        .script_before
        .as_ref()
        .unwrap();
    assert_eq!(script.logs, ["gravado [REDACTED]"]);
}

#[test]
fn a_write_equal_to_an_extracted_value_reaches_the_next_iteration() {
    let ws = workspace(
        json!({"base": "https://api.test"}),
        vec![
            request(
                "r",
                "{{base}}/r",
                json!({"script_before": "req.url = req.url + '?t=' + (env.token ?? 'nada');"}),
            ),
            request("e", "{{base}}/e", json!({})),
            request(
                "s",
                "{{base}}/s",
                json!({"script_after": "env.token = 'abc';"}),
            ),
        ],
    );
    let mut extract = step("e");
    extract.extractions.push(myhttp_runner::Extraction {
        variable: "token".into(),
        source: myhttp_runner::Source::Json {
            path: "$.token".into(),
        },
        sensitive: false,
    });
    let data = DataSet::from_csv(b"linha\n1\n2\n").unwrap();
    let plan = Plan {
        data: Some(data),
        ..plan(vec![step("r"), extract, step("s")])
    };
    let sender = Recorder::with_body(200, r#"{"token": "abc"}"#);
    execute(&plan, &ws, &sender);
    assert_eq!(
        sender.urls(),
        [
            "https://api.test/r?t=nada",
            "https://api.test/e",
            "https://api.test/s",
            "https://api.test/r?t=abc",
            "https://api.test/e",
            "https://api.test/s",
        ]
    );
}

#[test]
fn a_method_with_a_variable_stops_before_the_env_is_written() {
    let ws = workspace(
        json!({"base": "https://api.test", "modo": "inicial"}),
        vec![
            request(
                "a",
                "{{base}}/a",
                json!({"script_before": "req.method = '{{m}}'; env.modo = 'novo';"}),
            ),
            request("b", "{{base}}/b?m={{modo}}", json!({})),
        ],
    );
    let sender = Recorder::new(200);
    let report = execute(&continuing(vec![step("a"), step("b")]), &ws, &sender);
    assert_eq!(sender.urls(), ["https://api.test/b?m=inicial"]);
    assert_eq!(statuses(&report), [[StepStatus::Failed, StepStatus::Sent]]);
    let error = report.iterations[0].steps[0].error.clone().unwrap();
    assert!(error.contains("método inválido"), "{error}");
}
