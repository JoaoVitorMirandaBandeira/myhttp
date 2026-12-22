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
fn all_export_paths_sanitize_sensitive_upload_text_fields() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace.json");
    let exported_files = directory.path().join("exportados");
    let doc = serde_json::json!({
        "version": 2,
        "active_environment": "",
        "environments": [],
        "collections": [{
            "id": "c",
            "name": "Uploads",
            "variables": {},
            "requests": [{
                "id": "r",
                "name": "Enviar",
                "method": "POST",
                "url": "https://example.invalid/upload",
                "headers": "",
                "params": "",
                "body_type": "Nenhum",
                "body": "",
                "upload": {
                    "type": "multipart",
                    "fields": [
                        {"type": "text", "name": "password", "value": "sintetico-upload"},
                        {"type": "text", "name": "token",
                         "value": "myhttp-secret://env/REF_TOKEN"},
                        {"type": "file", "name": "anexo", "path": "/caminho/anexo.bin"}
                    ]
                },
                "auth_type": "Nenhuma",
                "auth_name": "",
                "auth_value": "",
                "folder": ""
            }]
        }]
    });
    std::fs::write(&workspace, doc.to_string()).unwrap();
    let before = std::fs::read(&workspace).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(&workspace)
            .args(args)
            .output()
            .unwrap()
    };

    let output = run(&["secrets", "sanitize-export"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("sintetico-upload"));
    let sanitized: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let fields = sanitized["collections"][0]["requests"][0]["upload"]["fields"]
        .as_array()
        .unwrap();
    assert_eq!(fields[0]["name"], "password");
    assert_eq!(fields[0]["value"], "");
    assert_eq!(fields[1]["value"], "myhttp-secret://env/REF_TOKEN");
    assert_eq!(fields[2]["path"], "/caminho/anexo.bin");

    let output = run(&["export-files", exported_files.to_str().unwrap()]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("sintetico-upload"));
    fn all_text(directory: &Path) -> String {
        std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    all_text(&path)
                } else {
                    std::fs::read_to_string(path).unwrap()
                }
            })
            .collect()
    }
    let exported = all_text(&exported_files);
    assert!(!exported.contains("sintetico-upload"));
    assert!(exported.contains("myhttp-secret://env/REF_TOKEN"));

    let output = run(&["export-insomnia"]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains("sintetico-upload"));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("sintetico-upload"));
    assert!(
        stderr.contains("Perda: valores sensíveis removidos: 1."),
        "{stderr}"
    );

    assert_eq!(std::fs::read(&workspace).unwrap(), before);
}

#[test]
fn secrets_apply_without_approval_or_with_unknown_id_writes_nothing() {
    let fixture = include_bytes!("../../myhttp-core/tests/fixtures/workspace-v1.json");
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace.json");
    std::fs::write(&workspace, fixture).unwrap();
    // Nenhum dos casos chega a abrir o cofre do sistema.
    let apply = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(&workspace)
            .args(["secrets", "apply"])
            .args(args)
            .output()
            .unwrap()
    };

    let output = apply(&[]);
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.contains("Nada foi gravado"), "{stdout}");
    assert!(!stdout.contains("segredo-de-teste"));

    let output = apply(&["nao-existe"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("fora do plano"), "{stderr}");
    assert!(!stderr.contains("segredo-de-teste"));

    assert!(!apply(&["nao-existe", "--all"]).status.success());
    assert_eq!(std::fs::read(&workspace).unwrap(), fixture);
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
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

fn read_http_request(stream: &mut std::net::TcpStream) -> (String, Vec<u8>) {
    use std::io::Read;

    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 4096];
    let header_end = loop {
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0, "requisição HTTP incompleta");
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
                .then(|| value.trim().parse::<usize>().unwrap())
        })
        .unwrap_or(0);
    while buffer.len() < header_end + content_length {
        let read = stream.read(&mut chunk).unwrap();
        assert!(read > 0, "corpo HTTP truncado");
        buffer.extend_from_slice(&chunk[..read]);
    }
    let body = buffer[header_end..header_end + content_length].to_vec();
    (head, body)
}

#[test]
fn send_command_streams_multipart_and_single_file_uploads_to_local_server() {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let server = std::thread::spawn(move || {
        let mut received = Vec::new();
        for _ in 0..3 {
            let (mut stream, _) = listener.accept().unwrap();
            let (head, body) = read_http_request(&mut stream);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
            received.push((head, body));
        }
        received
    });

    let directory = tempfile::tempdir().unwrap();
    let empty_file = directory.path().join("vazio.txt");
    let data_file = directory.path().join("dados.bin");
    std::fs::write(&empty_file, b"").unwrap();
    std::fs::write(&data_file, b"conteudo-binario-de-teste").unwrap();

    let workspace = directory.path().join("workspace.json");
    let secret = "segredo-multipart-123";
    let workspace_json = serde_json::json!({
        "version": 2,
        "active_environment": "local",
        "environments": [
            {
                "id": "local",
                "name": "Local",
                "variables": {
                    "base": format!("http://{addr}"),
                    "dir": directory.path().to_string_lossy(),
                    "campo": "anexo",
                    "mime": "text/plain; charset=utf-8",
                    "token": "myhttp-secret://env/MYHTTP_UPLOAD_SECRET"
                }
            }
        ],
        "collections": [
            {
                "id": "col-1",
                "name": "Uploads",
                "variables": {},
                "requests": [
                    {
                        "id": "mp",
                        "name": "Multipart",
                        "method": "POST",
                        "url": "{{base}}/multipart",
                        "headers": "",
                        "params": "",
                        "body_type": "Nenhum",
                        "body": "",
                        "upload": {
                            "type": "multipart",
                            "fields": [
                                {"type": "text", "name": "tag", "value": "um"},
                                {"type": "text", "name": "tag", "value": "{{token}}"},
                                {
                                    "type": "file",
                                    "name": "{{campo}}",
                                    "path": "{{dir}}/vazio.txt",
                                    "file_name": "vazio-{{campo}}.txt",
                                    "content_type": "{{mime}}"
                                },
                                {
                                    "type": "file",
                                    "name": "{{campo}}",
                                    "path": data_file.to_string_lossy()
                                }
                            ]
                        },
                        "auth_type": "Nenhuma",
                        "auth_name": "",
                        "auth_value": "",
                        "folder": ""
                    },
                    {
                        "id": "single",
                        "name": "Arquivo",
                        "method": "PUT",
                        "url": "{{base}}/arquivo",
                        "headers": "Content-Type: application/octet-stream",
                        "params": "",
                        "body_type": "Nenhum",
                        "body": "",
                        "upload": {"type": "file", "path": "{{dir}}/dados.bin"},
                        "auth_type": "Nenhuma",
                        "auth_name": "",
                        "auth_value": "",
                        "folder": ""
                    },
                    {
                        "id": "empty-single",
                        "name": "Arquivo vazio",
                        "method": "PUT",
                        "url": "{{base}}/vazio",
                        "headers": "Content-Type: text/plain",
                        "params": "",
                        "body_type": "Nenhum",
                        "body": "",
                        "upload": {"type": "file", "path": empty_file.to_string_lossy()},
                        "auth_type": "Nenhuma",
                        "auth_name": "",
                        "auth_value": "",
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

    let check = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(&workspace)
        .args(["check", "mp"])
        .env("MYHTTP_UPLOAD_SECRET", secret)
        .output()
        .unwrap();
    assert!(check.status.success());
    let check_stdout = String::from_utf8(check.stdout).unwrap();
    assert!(check_stdout.contains("4 campo(s) multipart"));
    assert!(!check_stdout.contains(secret));
    assert!(!check_stdout.contains("dados.bin"));

    for id in ["mp", "single", "empty-single"] {
        let output = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(&workspace)
            .args(["send", id, "--json"])
            .env("MYHTTP_UPLOAD_SECRET", secret)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{id}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(!stdout.contains(secret));
        let parsed: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(parsed["status"], 200);
    }

    let received = server.join().unwrap();

    // 1. Multipart com campos repetidos, nome/MIME resolvidos, arquivo vazio e arquivo binário.
    let (mp_head, mp_body) = &received[0];
    let boundary = mp_head
        .lines()
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-type") {
                value.trim().strip_prefix("multipart/form-data; boundary=")
            } else {
                None
            }
        })
        .expect("cabeçalho Content-Type multipart");
    let expected_mp = format!(
        "--{boundary}\r\nContent-Disposition: form-data; name=\"tag\"\r\n\r\num\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"tag\"\r\n\r\n{secret}\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"anexo\"; filename=\"vazio-anexo.txt\"\r\nContent-Type: text/plain; charset=utf-8\r\n\r\n\r\n\
         --{boundary}\r\nContent-Disposition: form-data; name=\"anexo\"; filename=\"dados.bin\"\r\nContent-Type: application/octet-stream\r\n\r\nconteudo-binario-de-teste\r\n\
         --{boundary}--\r\n"
    );
    assert_eq!(mp_body, expected_mp.as_bytes());

    // 2. Arquivo único não vazio.
    assert!(received[1].0.starts_with("PUT /arquivo HTTP/1.1\r\n"));
    assert!(
        received[1]
            .0
            .to_ascii_lowercase()
            .contains("content-type: application/octet-stream\r\n")
    );
    assert_eq!(received[1].1, b"conteudo-binario-de-teste");

    // 3. Arquivo único vazio.
    assert!(received[2].0.starts_with("PUT /vazio HTTP/1.1\r\n"));
    assert!(received[2].1.is_empty());

    // Exportação para Insomnia avisa a perda e não lê o disco.
    let export = Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
        .arg("--workspace")
        .arg(&workspace)
        .args(["export-insomnia"])
        .output()
        .unwrap();
    assert!(export.status.success());
    let export_stdout = String::from_utf8(export.stdout).unwrap();
    let export_stderr = String::from_utf8(export.stderr).unwrap();
    assert!(export_stderr.contains("upload"));
    assert!(!export_stdout.contains("conteudo-binario-de-teste"));
}

#[test]
fn check_rejects_missing_upload_files_and_invalid_mime_without_reading_content() {
    let directory = tempfile::tempdir().unwrap();
    let workspace = directory.path().join("workspace.json");
    let present = directory.path().join("presente.bin");
    let missing = directory.path().join("ausente.bin");
    std::fs::write(&present, b"conteudo-sintetico").unwrap();
    let request = |id: &str, upload: serde_json::Value| {
        serde_json::json!({
            "id": id,
            "name": id,
            "method": "POST",
            "url": "http://127.0.0.1:9/upload",
            "headers": "",
            "params": "",
            "body_type": "Nenhum",
            "body": "",
            "upload": upload,
            "auth_type": "Nenhuma",
            "auth_name": "",
            "auth_value": "",
            "folder": ""
        })
    };
    let doc = serde_json::json!({
        "version": 2,
        "environments": [],
        "collections": [{
            "id": "c",
            "name": "Uploads",
            "variables": {},
            "requests": [
                request("missing", serde_json::json!({
                    "type": "file",
                    "path": missing.to_string_lossy()
                })),
                request("bad-mime", serde_json::json!({
                    "type": "multipart",
                    "fields": [{
                        "type": "file",
                        "name": "anexo",
                        "path": present.to_string_lossy(),
                        "content_type": "nao-e-mime"
                    }]
                })),
                request("valid", serde_json::json!({
                    "type": "multipart",
                    "fields": [{
                        "type": "file",
                        "name": "anexo",
                        "path": present.to_string_lossy(),
                        "content_type": "text/plain"
                    }]
                }))
            ]
        }]
    });
    std::fs::write(&workspace, serde_json::to_vec(&doc).unwrap()).unwrap();
    let check = |id: &str| {
        Command::new(env!("CARGO_BIN_EXE_myhttp-engine"))
            .arg("--workspace")
            .arg(&workspace)
            .args(["check", id])
            .output()
            .unwrap()
    };

    let output = check("missing");
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("não encontrado"), "{stderr}");
    assert!(!stderr.contains("conteudo-sintetico"));

    let output = check("bad-mime");
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("MIME inválido"), "{stderr}");

    let output = check("valid");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("pronta."));
}
