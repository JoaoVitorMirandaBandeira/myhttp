use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

/// Tem caracteres que o JSON e o XML escapam.
const SECRET: &str = "s3gr&do<\"42'>-9f8e7d";
const VARIABLE: &str = "MYHTTP_TEST_RUN_TOKEN";

/// Servidor em loopback. `/lento` nunca responde; `/erro` devolve 500; os demais devolvem 200 e
/// ecoam o token recebido no cabeçalho e no corpo.
struct Server {
    url: String,
    received: Arc<Mutex<Vec<String>>>,
}

impl Server {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let received = Arc::new(Mutex::new(Vec::new()));
        let log = received.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let log = log.clone();
                std::thread::spawn(move || {
                    let mut stream = stream.unwrap();
                    let mut request = String::new();
                    let mut reader = BufReader::new(&stream);
                    loop {
                        let start = request.len();
                        let read = reader.read_line(&mut request).unwrap();
                        if read == 0 || &request[start..] == "\r\n" {
                            break;
                        }
                    }
                    log.lock().unwrap().push(request.clone());
                    if request.starts_with("GET /lento") {
                        std::thread::sleep(Duration::from_secs(60));
                        return;
                    }
                    let status = if request.starts_with("GET /erro") {
                        500
                    } else {
                        200
                    };
                    let token = request
                        .lines()
                        .find_map(|line| line.strip_prefix("authorization: Bearer "))
                        .unwrap_or("nenhum");
                    let body = json!({"eco": token, "id": 7}).to_string();
                    let response = format!(
                        "HTTP/1.1 {status} X\r\nConnection: close\r\nX-Eco: {token}\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    stream.write_all(response.as_bytes()).unwrap();
                });
            }
        });
        Self { url, received }
    }

    fn received(&self) -> Vec<String> {
        self.received.lock().unwrap().clone()
    }
}

struct Project {
    directory: tempfile::TempDir,
    server: Server,
}

impl Project {
    fn new() -> Self {
        let server = Server::new();
        let project = Self {
            directory: tempfile::tempdir().unwrap(),
            server,
        };
        let request = |id: &str, url: &str, auth: &str| {
            json!({
                "id": id, "name": format!("Nome <{id}> & cia"), "method": "GET", "url": url,
                "headers": "", "params": "", "body_type": "Nenhum", "body": "",
                "auth_type": if auth.is_empty() { "Nenhuma" } else { "Bearer" },
                "auth_name": "", "auth_value": auth, "folder": ""
            })
        };
        let environment = |id: &str, name: &str, prefix: &str| {
            json!({"id": id, "name": name, "variables": {
                "base": project.server.url,
                "prefixo": prefix,
                "token": format!("myhttp-secret://env/{VARIABLE}")
            }})
        };
        project.write(
            "workspace.json",
            &json!({
                "version": 2,
                "active_environment": "a",
                "environments": [
                    environment("a", "Homologação", "um"),
                    environment("b", "Produção", "dois"),
                    environment("c", "Repetido", "tres"),
                    environment("d", "Repetido", "quatro"),
                ],
                "collections": [{"id": "col", "name": "Testes", "variables": {}, "requests": [
                    request("ok", "{{base}}/{{prefixo}}/ok", "{{token}}"),
                    request("proximo", "{{base}}/item/{{item}}/{{linha}}", ""),
                    request("erro", "{{base}}/erro", ""),
                    request("lento", "{{base}}/lento", ""),
                    request("fora", "http://127.0.0.1:1/", ""),
                    request("indefinida", "{{base}}/{{ausente}}", ""),
                ]}]
            })
            .to_string(),
        );
        project
    }

    fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }

    fn write(&self, name: &str, content: &str) {
        std::fs::write(self.path(name), content).unwrap();
    }

    fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.path(name)).unwrap()
    }

    fn plan(&self, plan: Value) {
        self.write("plano.json", &plan.to_string());
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"));
        command
            .current_dir(self.directory.path())
            .args(["--workspace", "workspace.json"])
            .args(args)
            .env(VARIABLE, SECRET);
        command
    }

    fn run(&self, extra: &[&str]) -> Output {
        self.command(&["run", "plano.json"])
            .args(extra)
            .output()
            .unwrap()
    }

    fn reports(&self) -> (Value, String) {
        let report = serde_json::from_str(&self.read("r.json")).unwrap();
        let xml = self.read("r.xml");
        assert_well_formed(&xml);
        (report, xml)
    }
}

const REPORTS: [&str; 4] = ["--report-json", "r.json", "--report-junit", "r.xml"];

fn step(id: &str, status: u16) -> Value {
    json!({"request_id": id, "assertions": [{"type": "status", "expected": status}]})
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[track_caller]
fn assert_code(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        text(&output.stdout),
        text(&output.stderr)
    );
}

/// Só as entidades que o relatório emite. Vale para atributos e para o texto dos elementos.
#[track_caller]
fn assert_known_entities(value: &str) {
    for entity in value.split('&').skip(1) {
        let known = [
            "amp;", "lt;", "gt;", "quot;", "apos;", "#9;", "#10;", "#13;",
        ];
        assert!(known.iter().any(|name| entity.starts_with(name)), "{value}");
    }
}

/// Verificação mínima de XML: elementos balanceados, atributos entre aspas e só entidades conhecidas.
fn assert_well_formed(xml: &str) {
    let mut rest = xml
        .strip_prefix("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n")
        .unwrap();
    let mut open = Vec::new();
    while let Some(start) = rest.find('<') {
        let between = &rest[..start];
        if open.last() == Some(&"system-out") {
            // Só o `system-out` tem texto; ele também precisa de entidades conhecidas.
            assert_known_entities(between);
        } else {
            assert!(between.trim().is_empty(), "texto solto: {rest}");
        }
        let end = start + rest[start..].find('>').unwrap();
        let tag = &rest[start + 1..end];
        assert!(!tag.contains('<'), "{tag}");
        assert_eq!(tag.matches('"').count() % 2, 0, "{tag}");
        for value in tag.split('"').skip(1).step_by(2) {
            assert_known_entities(value);
        }
        if let Some(name) = tag.strip_prefix('/') {
            assert_eq!(open.pop(), Some(name));
        } else if !tag.ends_with('/') {
            open.push(tag.split(' ').next().unwrap());
        }
        rest = &rest[end + 1..];
    }
    assert!(open.is_empty() && rest.trim().is_empty());
}

#[test]
fn successful_run_chains_data_and_writes_valid_reports() {
    let project = Project::new();
    project.plan(json!({
        "environment": "a",
        "steps": [
            {
                "request_id": "ok",
                "assertions": [{"type": "status", "expected": 200}],
                "extractions": [{"variable": "item", "source": {"type": "json", "path": "$.id"}}]
            },
            {"request_id": "proximo", "assertions": [], "extractions": []}
        ]
    }));
    project.write("dados.CSV", "linha\nx\ny\n");
    // Um relatório antigo maior é substituído por inteiro.
    project.write("r.json", &"sobra ".repeat(2000));

    let output = project.run(&[&["--data", "dados.CSV"][..], &REPORTS].concat());

    assert_code(&output, 0);
    let stdout = text(&output.stdout);
    assert!(stdout.contains("Iteração 2"), "{stdout}");
    assert!(stdout.contains("Resultado: 4 com sucesso, 0 com falha, 0 não executada(s)."));
    let (report, xml) = project.reports();
    assert_eq!(report["cancelled"], false);
    assert_eq!(report["iterations"][1]["steps"][1]["status"], "enviado");
    assert!(xml.contains("<testsuites tests=\"4\" failures=\"0\" errors=\"0\" skipped=\"0\""));
    let received = project.server.received();
    assert!(received[0].starts_with("GET /um/ok "), "{}", received[0]);
    assert!(received[1].starts_with("GET /item/7/x "), "{}", received[1]);
    assert!(received[3].starts_with("GET /item/7/y "), "{}", received[3]);
}

#[test]
fn environment_option_replaces_the_plan_environment_by_name_or_id() {
    let project = Project::new();
    project.plan(json!({"environment": "inexistente", "steps": [step("ok", 200)]}));

    for wanted in ["Produção", "b", "d"] {
        assert_code(&project.run(&["--environment", wanted]), 0);
    }
    let received = project.server.received();
    assert!(received[0].starts_with("GET /dois/ok "));
    assert!(received[1].starts_with("GET /dois/ok "));
    assert!(received[2].starts_with("GET /quatro/ok "));

    for wanted in ["", "Outro", "Repetido"] {
        assert_code(&project.run(&["--environment", wanted]), 2);
    }
    assert_code(&project.run(&[]), 2);
    assert_eq!(project.server.received().len(), 3);
}

#[test]
fn failures_exit_with_one_and_appear_in_the_reports() {
    let project = Project::new();
    project.plan(json!({
        "environment": "a",
        "steps": [step("erro", 200), step("fora", 200), step("ok", 200)],
        "on_error": "continuar"
    }));
    let output = project.run(&REPORTS);
    assert_code(&output, 1);
    assert!(text(&output.stdout).contains("status: esperado 200; recebido 500"));
    let (report, xml) = project.reports();
    assert_eq!(report["iterations"][0]["steps"][0]["status"], "falhou");
    assert!(xml.contains("tests=\"3\" failures=\"1\" errors=\"1\" skipped=\"0\""));

    // Com a política padrão, o restante não é executado.
    project.plan(json!({"environment": "a", "steps": [step("erro", 200), step("ok", 200)]}));
    assert_code(&project.run(&REPORTS), 1);
    assert!(project.reports().1.contains("<skipped/>"));

    // Segredo ausente do ambiente do processo: a etapa falha sem enviar.
    let sent = project.server.received().len();
    project.plan(json!({"environment": "a", "steps": [step("ok", 200)]}));
    let output = project
        .command(&["run", "plano.json"])
        .env_remove(VARIABLE)
        .output()
        .unwrap();
    assert_code(&output, 1);
    assert!(text(&output.stdout).contains(VARIABLE));
    assert_eq!(project.server.received().len(), sent);
}

#[test]
fn usage_plan_and_file_errors_exit_with_two_before_sending() {
    let project = Project::new();
    let valid = json!({"environment": "a", "steps": [step("ok", 200)]});
    let workspace = project.read("workspace.json");

    let invalid = [
        // Um tipo errado faria o `serde_json` citar o valor.
        json!({"steps": SECRET}).to_string(),
        "{".into(),
        json!({"steps": []}).to_string(),
        json!({"steps": [{"request_id": "nao-existe"}]}).to_string(),
        json!({"steps": [{"request_id": "ok", "assertion": [{"type": "status"}]}]}).to_string(),
        json!({"steps": [{"request_id": "ok", "assertions": [
            {"type": "status", "expected": 200, "maximo": 1}
        ]}]})
        .to_string(),
        json!({"steps": [{"request_id": "ok"}], "data": "dados.csv"}).to_string(),
    ];
    for plan in invalid {
        project.write("plano.json", &plan);
        let output = project.run(&REPORTS);
        assert_code(&output, 2);
        assert!(!text(&output.stderr).contains("s3gr"), "{plan}");
    }

    project.plan(valid);
    project.write("dados.txt", "linha\nx\n");
    project.write("dados.csv", "linha\n");
    std::os::unix::fs::symlink("workspace.json", project.path("atalho")).unwrap();
    std::fs::hard_link(project.path("workspace.json"), project.path("duro")).unwrap();
    let cases: &[&[&str]] = &[
        &["--data", "dados.txt"],
        &["--data", "dados.csv"],
        &["--data", "ausente.json"],
        &["--report-json", "workspace.json"],
        &["--report-junit", "./workspace.json"],
        &["--report-json", "atalho"],
        &["--report-json", "duro"],
        &["--report-json", "plano.json"],
        &["--report-json", "r.json", "--report-junit", "./r.json"],
        &["--report-json", "nao/existe/r.json"],
        &["--review", "--report-json", "r.json"],
        &["--opcao-inexistente"],
    ];
    let plan = project.read("plano.json");
    for case in cases {
        assert_code(&project.run(case), 2);
    }
    assert_eq!(project.read("workspace.json"), workspace);
    assert_eq!(project.read("plano.json"), plan);

    let output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .current_dir(project.directory.path())
        .args(["run", "plano.json"])
        .output()
        .unwrap();
    assert_code(&output, 2);
    assert_code(&project.command(&["run"]).output().unwrap(), 2);
    assert_code(&project.command(&["run", "nada.json"]).output().unwrap(), 2);
    assert!(project.server.received().is_empty());
}

#[test]
fn report_destination_must_be_a_regular_file() {
    let project = Project::new();
    project.plan(json!({"environment": "a", "steps": [step("ok", 200)]}));

    // Aqui o stdout e o stderr do comando são pipes.
    for target in ["/dev/null", "/dev/stdout", "/dev/stderr"] {
        for option in ["--report-json", "--report-junit"] {
            assert_code(&project.run(&[option, target]), 2);
        }
    }
    assert!(project.server.received().is_empty());
}

#[test]
fn report_cannot_be_the_file_that_receives_the_command_output() {
    let project = Project::new();
    project.plan(json!({"environment": "a", "steps": [step("ok", 200)]}));
    let log = || {
        std::fs::OpenOptions::new()
            .append(true)
            .open(project.path("saida.log"))
            .unwrap()
    };

    // Redirecionados para um arquivo, `/dev/stdout` e `/dev/stderr` são arquivos regulares.
    for target in ["/dev/stdout", "saida.log"] {
        project.write("saida.log", "anterior\n");
        let status = project
            .command(&["run", "plano.json", "--report-junit", target])
            .stdout(log())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(2), "{target}");
        assert_eq!(project.read("saida.log"), "anterior\n", "{target}");
    }

    project.write("saida.log", "anterior\n");
    let status = project
        .command(&["run", "plano.json", "--report-json", "/dev/stderr"])
        .stderr(log())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(2));
    assert!(project.read("saida.log").starts_with("anterior\n"));
    assert!(project.server.received().is_empty());
}

#[test]
fn empty_lists_are_tolerated_only_for_assertions_and_extractions_of_a_step() {
    let project = Project::new();
    let step = json!({"request_id": "ok"});
    let invalid = [
        json!({"environment": "a", "steps": [{"request_id": "ok", "assertion": []}]}),
        json!({"environment": "a", "steps": [step], "assertions": []}),
        json!({"environment": "a", "steps": [step], "extractions": []}),
        json!({"environment": "a", "steps": [step], "data": []}),
        json!({"environment": "a", "steps": [{"request_id": "ok", "extractions": [{
            "variable": "item",
            "source": {"type": "json", "path": "$.id", "assertions": []}
        }]}]}),
    ];
    for plan in invalid {
        project.plan(plan.clone());
        let output = project.run(&[]);
        assert_eq!(output.status.code(), Some(2), "{plan}");
        assert!(text(&output.stderr).contains("Campo desconhecido no plano"));
    }
    assert!(project.server.received().is_empty());
}

#[test]
fn review_shows_the_iterations_without_a_data_column() {
    let project = Project::new();
    project.plan(json!({"environment": "a", "steps": [step("ok", 200)]}));
    let review = |data: &str| {
        project.write("dados.json", data);
        let output = project.run(&["--data", "dados.json", "--review"]);
        assert_code(&output, 0);
        text(&output.stdout)
    };

    let stdout = review(r#"[{"prefixo": "x"}, {"linha": "y"}, {"prefixo": "z"}]"#);
    assert!(
        stdout.contains("prefixo (dados; ausente na iteração 2), token (ambiente)"),
        "{stdout}"
    );

    let stdout = review(r#"[{"prefixo": "x"}, {}, {"prefixo": "z"}, {}]"#);
    assert!(
        stdout.contains("prefixo (dados; ausente nas iterações 2, 4), token"),
        "{stdout}"
    );

    let stdout = review(r#"[{"prefixo": "x"}]"#);
    assert!(stdout.contains("prefixo (dados), token"), "{stdout}");
    assert!(project.server.received().is_empty());
}

#[test]
fn review_describes_the_plan_without_sending_or_showing_values() {
    let project = Project::new();
    project.plan(json!({"environment": "a", "steps": [step("ok", 200)]}));
    let output = project.run(&["--review"]);
    assert_code(&output, 0);
    let stdout = text(&output.stdout);
    assert!(stdout.contains("nada foi enviado. Ambiente: Homologação"));
    assert!(stdout.contains("GET {{base}}/{{prefixo}}/ok"), "{stdout}");
    assert!(stdout.contains("token (ambiente)"), "{stdout}");
    assert!(!stdout.contains("s3gr") && !stdout.contains(&project.server.url));

    project.plan(json!({"environment": "a", "steps": [step("indefinida", 200)]}));
    let output = project.run(&["--review"]);
    assert_code(&output, 2);
    assert!(text(&output.stdout).contains("problema: "));
    assert!(project.server.received().is_empty());
}

#[test]
fn secrets_from_the_process_environment_stay_out_of_every_output() {
    let project = Project::new();
    project.plan(json!({
        "environment": "a",
        "steps": [{
            "request_id": "ok",
            "assertions": [
                {"type": "header_equals", "name": "X-Eco", "value": "outro"},
                {"type": "json_equals", "path": "$.eco", "value": "outro"}
            ],
            "extractions": [{"variable": "eco", "source": {"type": "json", "path": "$.eco"}}]
        }]
    }));

    let output = project.run(&REPORTS);

    assert_code(&output, 1);
    let sent = &project.server.received()[0];
    assert!(sent.contains(&format!("authorization: Bearer {SECRET}\r\n")));
    let (report, xml) = project.reports();
    let outputs = [
        text(&output.stdout),
        text(&output.stderr),
        report.to_string(),
        xml,
    ];
    for content in &outputs {
        assert!(
            !content.contains("s3gr") && !content.contains("9f8e7d"),
            "{content}"
        );
    }
    assert!(outputs[0].contains("[REDACTED]"));
    assert!(outputs[3].contains("[REDACTED]"));
}

#[test]
fn interrupt_cancels_the_run_and_still_writes_the_reports() {
    let project = Project::new();
    project.plan(json!({
        "environment": "a",
        "steps": [step("lento", 200), step("ok", 200)],
        "on_error": "continuar"
    }));
    let child = project
        .command(&["run", "plano.json"])
        .args(REPORTS)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started = Instant::now();
    while project.server.received().is_empty() {
        assert!(started.elapsed() < Duration::from_secs(20));
        std::thread::sleep(Duration::from_millis(10));
    }
    let killed = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(killed.success());
    let output = child.wait_with_output().unwrap();

    assert_code(&output, 130);
    assert!(text(&output.stdout).contains("Execução cancelada."));
    let (report, _) = project.reports();
    assert_eq!(report["cancelled"], true);
    assert_eq!(
        report["iterations"][0]["steps"][1]["status"],
        "nao_executado"
    );
    assert_eq!(project.server.received().len(), 1);
}

#[test]
fn list_shows_ids_and_send_accepts_an_environment() {
    let project = Project::new();
    let output = project.command(&["inspect", "--list"]).output().unwrap();
    assert_code(&output, 0);
    let stdout = text(&output.stdout);
    assert!(stdout.contains("  ok\tGET\tNome <ok> & cia\n"), "{stdout}");
    assert!(stdout.contains("  b\tProdução\n"), "{stdout}");
    assert!(!stdout.contains("{{base}}") && !stdout.contains("s3gr"));

    let send = |wanted: &str| {
        project
            .command(&["send", "ok", "--environment", wanted])
            .output()
            .unwrap()
    };
    assert_code(&send("Produção"), 0);
    assert!(project.server.received()[0].starts_with("GET /dois/ok "));
    assert_code(&send("Outro"), 1);
    assert_eq!(project.server.received().len(), 1);
}

#[test]
fn send_warns_and_run_executes_scripts() {
    let project = Project::new();
    let mut workspace: Value = serde_json::from_str(&project.read("workspace.json")).unwrap();
    workspace["collections"][0]["requests"][0]["script_after"] = json!("throw Error('privado')");
    project.write("workspace.json", &workspace.to_string());

    // O `send` continua sem executar scripts e avisa; a mensagem do script não aparece.
    let sent = project.command(&["send", "ok"]).output().unwrap();
    assert_code(&sent, 0);
    assert!(text(&sent.stderr).contains("não executa os scripts"));
    assert!(!text(&sent.stderr).contains("privado"));
    assert!(!text(&sent.stdout).contains("privado"));

    // O `run` executa o script de depois: a falha aparece na etapa, e a requisição já foi enviada.
    // A mensagem que o próprio script lança aparece no stdout; o stderr não traz nada disso.
    project.plan(json!({"environment": "a", "steps": [step("ok", 200)]}));
    let run = project.run(&[]);
    assert_code(&run, 1);
    assert!(!text(&run.stderr).contains("scripts"));
    assert!(!text(&run.stderr).contains("privado"));
    assert!(
        text(&run.stdout).contains("privado"),
        "{}",
        text(&run.stdout)
    );
    assert!(text(&run.stdout).contains("FALHOU"));

    project.plan(json!({"environment": "a", "steps": [step("erro", 500)]}));
    assert!(!text(&project.run(&[]).stderr).contains("scripts"));
}

#[test]
fn script_tests_show_in_the_terminal_and_in_both_reports() {
    let project = Project::new();
    let set_script_after = |script: &str| {
        let mut workspace: Value = serde_json::from_str(&project.read("workspace.json")).unwrap();
        workspace["collections"][0]["requests"][0]["script_after"] = json!(script);
        project.write("workspace.json", &workspace.to_string());
    };

    // Um teste passa e outro falha. Os nomes levam caracteres que o JSON e o XML escapam.
    set_script_after("teste('passa', true); teste('falha <&> \"x\"', false);");
    project.plan(json!({"environment": "a", "steps": [step("ok", 200)]}));
    let output = project.run(&REPORTS);
    assert_code(&output, 1);
    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("  1. FALHOU · Nome <ok> & cia · HTTP 200 · "),
        "{stdout}"
    );
    assert!(
        stdout.contains("teste não atendido: falha <&> \"x\""),
        "{stdout}"
    );
    assert!(
        stdout.contains("     testes: 1 de 2 atendido(s).\n"),
        "{stdout}"
    );
    assert!(
        stdout.ends_with("Resultado: 0 com sucesso, 1 com falha, 0 não executada(s).\n"),
        "{stdout}"
    );
    let (report, xml) = project.reports();
    assert_eq!(report["iterations"][0]["steps"][0]["status"], "falhou");
    assert!(
        xml.contains("<testsuites tests=\"1\" failures=\"1\" errors=\"0\" skipped=\"0\""),
        "{xml}"
    );
    let tests = &report["iterations"][0]["steps"][0]["script_after"]["tests"];
    assert_eq!(tests[0]["name"], "passa");
    assert_eq!(tests[0]["passed"], true);
    assert_eq!(tests[1]["name"], "falha <&> \"x\"");
    assert_eq!(tests[1]["passed"], false);
    assert!(
        xml.contains("<system-out>passa: passou&#10;falha &lt;&amp;&gt; &quot;x&quot;: não passou</system-out>"),
        "{xml}"
    );
    assert!(
        xml.contains(
            "<failure message=\"teste não atendido: falha &lt;&amp;&gt; &quot;x&quot;\"/>"
        ),
        "{xml}"
    );

    // Todos passam: a etapa é enviada, o código é 0 e o resumo conta os testes.
    set_script_after("teste('passa', true);");
    let output = project.run(&REPORTS);
    assert_code(&output, 0);
    let stdout = text(&output.stdout);
    assert!(
        stdout.contains("     testes: 1 de 1 atendido(s).\n"),
        "{stdout}"
    );
    assert!(
        stdout.ends_with("Resultado: 1 com sucesso, 0 com falha, 0 não executada(s).\n"),
        "{stdout}"
    );
    let (report, xml) = project.reports();
    assert_eq!(report["iterations"][0]["steps"][0]["status"], "enviado");
    assert!(
        xml.contains("<testsuites tests=\"1\" failures=\"0\" errors=\"0\" skipped=\"0\""),
        "{xml}"
    );
    assert!(
        xml.contains("<system-out>passa: passou</system-out>"),
        "{xml}"
    );
    assert!(!xml.contains("<failure"), "{xml}");
}
