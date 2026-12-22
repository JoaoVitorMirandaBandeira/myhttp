use std::path::Path;
use std::process::Command;

#[test]
fn diagnostic_reports_metadata_without_exposing_values() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../myhttp-core/tests/fixtures/workspace-v1.json");
    let output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(fixture)
        .args(["check", "request"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let message = String::from_utf8(output.stdout).unwrap();
    assert!(message.contains("PATCH · 3 cabeçalho(s)"));
    assert!(!message.contains("segredo-de-teste"));
    assert!(!message.contains("localhost"));
    assert!(!message.contains("João"));
}

#[test]
fn migrate_command_creates_a_backup_and_check_accepts_v2() {
    let fixture = include_bytes!("../../myhttp-core/tests/fixtures/workspace-v1.json");
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace.json");
    std::fs::write(&workspace, fixture).unwrap();
    let engine = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(&workspace)
            .args(args)
            .output()
            .unwrap()
    };

    let output = engine(&["migrate"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("migrado para v2"));
    assert_eq!(
        std::fs::read(directory.path().join("workspace.json.v1.bak")).unwrap(),
        fixture
    );
    let output = engine(&["check", "request"]);
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("PATCH · 3 cabeçalho(s)"));
}

#[test]
fn send_command_executes_loopback_http_and_redacts_secrets() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = String::new();
        let mut reader = BufReader::new(&stream);
        loop {
            let start = request.len();
            let read = reader.read_line(&mut request).unwrap();
            if read == 0 || &request[start..] == "\r\n" {
                break;
            }
        }
        assert!(request.contains("Bearer valor-local-123"));
        let body = b"{\"ok\":true}";
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(response.as_bytes()).unwrap();
        stream.write_all(body).unwrap();
    });

    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace.json");
    let secret = "valor-local-123";
    let workspace_json = serde_json::json!({
        "version": 2,
        "active_environment": "local",
        "environments": [
            {
                "id": "local",
                "name": "Local",
                "variables": {
                    "base": format!("http://{addr}"),
                    "token": "myhttp-secret://env/MYHTTP_TEST_TOKEN"
                }
            }
        ],
        "collections": [
            {
                "id": "col-1",
                "name": "Testes",
                "variables": {},
                "requests": [
                    {
                        "id": "ping",
                        "name": "Ping",
                        "method": "GET",
                        "url": "{{base}}/ping",
                        "headers": "",
                        "params": "",
                        "body_type": "Nenhum",
                        "body": "",
                        "auth_type": "Bearer",
                        "auth_name": "",
                        "auth_value": "{{token}}",
                        "folder": ""
                    }
                ]
            }
        ]
    });
    std::fs::write(
        &workspace,
        serde_json::to_vec_pretty(&workspace_json).unwrap(),
    )
    .unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(&workspace)
        .args(["send", "ping", "--json"])
        .env("MYHTTP_TEST_TOKEN", secret)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    server.join().unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stdout.contains(secret));
    assert!(!stderr.contains(secret));
    let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(parsed["status"], 200);
    assert_eq!(parsed["version"], "HTTP/1.1");
    assert_eq!(parsed["body_bytes"], 11);
    assert_eq!(parsed["auth_challenge"], false);
}

#[test]
fn migrated_headers_are_resolved_when_sending() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;

    use myhttp_secrets::{MemorySecretStore, SecretRef, SecretStore, apply_workspace_migration};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace.json");
    let doc = serde_json::json!({
        "version": 2,
        "environments": [],
        "collections": [{"id": "c", "name": "Testes", "variables": {}, "requests": [{
            "id": "ping", "name": "Ping", "method": "GET",
            "url": format!("http://{addr}/ping"),
            "headers": "Authorization: Bearer sintetico-token\nCookie: sessao=sintetico-cookie",
            "params": "", "body_type": "Nenhum", "body": "",
            "auth_type": "Nenhuma", "auth_name": "", "auth_value": "", "folder": ""
        }]}]
    });
    std::fs::write(&workspace, doc.to_string()).unwrap();

    let store = MemorySecretStore::new();
    let outcome = apply_workspace_migration(&workspace, None, &store).unwrap();
    assert_eq!(outcome.migrated_count, 2);

    // O teste não usa o cofre do sistema: cada referência vira `env` com o valor que foi guardado.
    let mut migrated: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&workspace).unwrap()).unwrap();
    let slot = migrated
        .pointer_mut("/collections/0/requests/0/headers")
        .unwrap();
    let mut headers = slot.as_str().unwrap().to_owned();
    assert!(!headers.contains("sintetico-"));
    let mut variables = Vec::new();
    for (index, line) in slot.as_str().unwrap().lines().enumerate() {
        let reference = line.split_once(": ").unwrap().1;
        let SecretRef::Keyring { id } = SecretRef::parse(reference).unwrap() else {
            panic!("referência fora do cofre");
        };
        let name = format!("MYHTTP_TEST_HEADER_{index}");
        headers = headers.replace(reference, &format!("myhttp-secret://env/{name}"));
        variables.push((name, store.get(&id).unwrap().unwrap().expose().to_owned()));
    }
    assert_eq!(variables[0].1, "Bearer sintetico-token");
    *slot = headers.into();
    std::fs::write(&workspace, migrated.to_string()).unwrap();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = String::new();
        let mut reader = BufReader::new(&stream);
        loop {
            let start = request.len();
            let read = reader.read_line(&mut request).unwrap();
            if read == 0 || &request[start..] == "\r\n" {
                break;
            }
        }
        // O servidor devolve o token sem o esquema, que também não pode aparecer na saída.
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain; eco=sintetico-token\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
        request
    });
    let output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(&workspace)
        .args(["send", "ping", "--json"])
        .envs(variables)
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let request = server.join().unwrap();
    assert!(request.contains("authorization: Bearer sintetico-token\r\n"));
    assert!(request.contains("cookie: sessao=sintetico-cookie\r\n"));
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("[REDACTED]"));
    assert!(!stdout.contains("sintetico-"));
}

#[test]
fn secrets_plan_and_sanitize_export_hide_plaintext_credentials() {
    let fixture = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../myhttp-core/tests/fixtures/workspace-v1.json");

    let plan_output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(&fixture)
        .args(["secrets", "plan", "--json"])
        .output()
        .unwrap();
    assert!(
        plan_output.status.success(),
        "{}",
        String::from_utf8_lossy(&plan_output.stderr)
    );
    let plan_stdout = String::from_utf8(plan_output.stdout).unwrap();
    let plan_stderr = String::from_utf8(plan_output.stderr).unwrap();
    assert!(!plan_stdout.contains("segredo-de-teste"));
    assert!(!plan_stderr.contains("segredo-de-teste"));
    let plan: serde_json::Value = serde_json::from_str(&plan_stdout).unwrap();
    assert!(
        !plan["candidates"].as_array().unwrap().is_empty(),
        "deve identificar credenciais da fixture v1"
    );
    assert!(
        !plan["backup_guidance"]["steps"]
            .as_array()
            .unwrap()
            .is_empty()
    );

    let export_output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(&fixture)
        .args(["secrets", "sanitize-export"])
        .output()
        .unwrap();
    assert!(
        export_output.status.success(),
        "{}",
        String::from_utf8_lossy(&export_output.stderr)
    );
    let exported = String::from_utf8(export_output.stdout).unwrap();
    assert!(!exported.contains("segredo-de-teste"));
    let warning = String::from_utf8(export_output.stderr).unwrap();
    assert_eq!(warning.matches("não são limpos").count(), 1, "{warning}");
    let parsed_export: serde_json::Value = serde_json::from_str(&exported).unwrap();
    assert_eq!(
        parsed_export["collections"][0]["requests"][0]["auth_value"],
        "{{token}}"
    );
    assert_eq!(parsed_export["environments"][0]["variables"]["token"], "");
}

#[test]
fn check_resolves_inherited_auth_and_reports_missing_variables_without_values() {
    let mut doc: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../myhttp-core/tests/fixtures/workspace-v1.json"
    ))
    .unwrap();
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    doc["version"] = 2.into();
    let c = &mut doc["collections"][0];
    c["folders"] = serde_json::json!([{
        "id":"p", "path":"Catálogo", "auth_type":"Bearer", "auth_value":"{{token}}"
    }]);
    c["requests"][0]["auth_type"] = "Herdar".into();
    c["requests"][0]["headers"] = "Accept: application/json".into();
    c["requests"][0]["variables"] =
        serde_json::json!({"token":"myhttp-secret://env/MYHTTP_TEST_LOCAL"});
    let check = |doc: &serde_json::Value| {
        std::fs::write(&path, doc.to_string()).unwrap();
        Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(&path)
            .args(["check", "request"])
            .env("MYHTTP_TEST_LOCAL", "sintetico-local")
            .output()
            .unwrap()
    };
    let output = check(&doc);
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("3 cabeçalho(s)"));
    assert!(!stdout.contains("sintetico-local"));
    doc["collections"][0]["folders"][0]["auth_value"] = "sintetico-privado{{ausente}}".into();
    let output = check(&doc);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("autenticação") && stderr.contains("ausente"));
    assert!(!stderr.contains("sintetico-privado"));
}
