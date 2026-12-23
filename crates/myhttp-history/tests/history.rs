use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Barrier;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use myhttp_core::{Collection, Draft, Environment, Request, Workspace};
use myhttp_history::{
    Entry, ErrorFilter, ErrorKind, Execution, Filter, History, HistoryError, HttpVersion, Outcome,
    Retention,
};
use myhttp_secrets::Redactor;
use serde_json::{Value, json};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn request(fields: Value) -> Request {
    let mut base = json!({
        "id": "r1", "name": "Listar", "method": "GET", "url": "https://example.invalid/a",
        "headers": "", "params": "", "body_type": "Nenhum", "body": "",
        "auth_type": "Herdar", "auth_name": "", "auth_value": "", "folder": ""
    });
    base.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value(base).unwrap()
}

fn collection(id: &str, fields: Value) -> Collection {
    let mut base = json!({"id": id, "name": "API", "requests": [], "variables": {}});
    base.as_object_mut()
        .unwrap()
        .extend(fields.as_object().unwrap().clone());
    serde_json::from_value(base).unwrap()
}

fn response(status: u16) -> Outcome {
    Outcome::Response {
        status,
        version: HttpVersion::Http2,
        size: 42,
    }
}

fn record(
    history: &History,
    collection_id: &str,
    method: &str,
    outcome: Outcome,
    now: SystemTime,
) -> u64 {
    let collection = collection(collection_id, json!({}));
    let request = request(json!({"method": method}));
    history
        .record(
            Execution {
                collection: &collection,
                request: &request,
                environment: None,
                url: &request.url,
                sent_at: now,
                outcome,
                duration: Duration::from_millis(15),
            },
            &Redactor::default(),
            now,
        )
        .unwrap()
}

fn entries(history: &History) -> Vec<Entry> {
    history.list(&Filter::default()).unwrap()
}

fn ids(history: &History) -> Vec<u64> {
    entries(history).iter().map(|entry| entry.id).collect()
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn entrada_guarda_os_dados_do_envio_em_arquivo_privado() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("novo/historico.json");
    let history = History::new(&path);
    assert!(entries(&history).is_empty());
    assert_eq!(history.retention().unwrap(), Retention::default());
    assert_eq!(Retention::default().max_entries, 500);
    assert_eq!(Retention::default().max_age, 30 * DAY);
    assert!(!path.exists());

    record(&history, "c", " post ", response(201), at(1));
    record(
        &history,
        "c",
        "GET",
        Outcome::Failure(ErrorKind::Timeout),
        at(2),
    );

    let [failure, success] = &entries(&history)[..] else {
        panic!("duas entradas");
    };
    assert_eq!(success.at(), at(1));
    assert_eq!(success.collection_id, "c");
    assert_eq!(success.collection_name, "API");
    assert_eq!(success.request_id, "r1");
    assert_eq!(success.request_name, "Listar");
    assert_eq!(success.method, "POST");
    assert_eq!(success.url, "https://example.invalid/a");
    assert_eq!(success.status, Some(201));
    assert_eq!(success.error, None);
    assert_eq!(success.duration_ms, 15);
    assert_eq!(success.size, Some(42));
    assert_eq!(success.http_version.as_deref(), Some("HTTP/2"));
    assert!(!success.body_omitted && !success.redacted);
    assert_eq!(failure.status, None);
    assert_eq!(failure.error.as_deref(), Some("timeout"));
    assert_eq!((failure.size, failure.http_version.as_ref()), (None, None));

    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&dir.path().join("novo/historico.json.lock")), 0o600);
}

#[test]
fn filtros_se_combinam() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::new(dir.path().join("h.json"));
    let ok = record(&history, "a", "GET", response(200), at(1));
    let missing = record(&history, "a", "GET", response(404), at(2));
    let other = record(&history, "b", "GET", response(404), at(3));
    let post = record(&history, "a", "POST", response(500), at(4));
    let timeout = record(
        &history,
        "a",
        "GET",
        Outcome::Failure(ErrorKind::Timeout),
        at(5),
    );
    let dns = record(
        &history,
        "b",
        "GET",
        Outcome::Failure(ErrorKind::Dns),
        at(6),
    );

    let found = |filter: Filter| -> Vec<u64> {
        history
            .list(&filter)
            .unwrap()
            .iter()
            .map(|entry| entry.id)
            .collect()
    };
    assert_eq!(
        found(Filter::default()),
        [dns, timeout, post, other, missing, ok]
    );
    let combined = Filter {
        collection_id: Some("a".into()),
        method: Some("get".into()),
        status: Some(400..=499),
        error: None,
    };
    assert_eq!(found(combined), [missing]);
    assert_eq!(
        found(Filter {
            status: Some(404..=404),
            ..Filter::default()
        }),
        [other, missing]
    );
    assert_eq!(
        found(Filter {
            error: Some(ErrorFilter::Any),
            ..Filter::default()
        }),
        [dns, timeout]
    );
    assert_eq!(
        found(Filter {
            collection_id: Some("a".into()),
            error: Some(ErrorFilter::Kind(ErrorKind::Timeout)),
            ..Filter::default()
        }),
        [timeout]
    );
    assert!(
        found(Filter {
            status: Some(100..=599),
            error: Some(ErrorFilter::Any),
            ..Filter::default()
        })
        .is_empty()
    );
}

#[test]
fn retencao_por_idade_e_quantidade() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let start = at(0);
    let first = record(&history, "c", "GET", response(200), start);
    let second = record(&history, "c", "GET", response(200), start + DAY);

    // Exatamente na idade máxima ainda fica; um milissegundo depois sai.
    let third = record(&history, "c", "GET", response(200), start + 30 * DAY);
    assert_eq!(ids(&history), [third, second, first]);
    let fourth = record(
        &history,
        "c",
        "GET",
        response(200),
        start + 30 * DAY + Duration::from_millis(1),
    );
    assert_eq!(ids(&history), [fourth, third, second]);

    let limited = Retention {
        max_entries: 2,
        max_age: 30 * DAY,
    };
    history.set_retention(limited, start + 30 * DAY).unwrap();
    assert_eq!(ids(&history), [fourth, third]);

    // A configuração fica no arquivo e vale para outra instância.
    let reopened = History::new(&path);
    assert_eq!(reopened.retention().unwrap(), limited);
    let fifth = record(&reopened, "c", "GET", response(200), start + 31 * DAY);
    assert_eq!(ids(&history), [fifth, fourth]);

    // Com o relógio atrasado, o corte continua sendo pelo momento, não pela ordem de chegada.
    record(&reopened, "c", "GET", response(200), start + 29 * DAY);
    assert_eq!(ids(&history), [fifth, fourth]);

    history
        .set_retention(
            Retention {
                max_entries: 500,
                max_age: DAY,
            },
            start + 40 * DAY,
        )
        .unwrap();
    assert!(entries(&history).is_empty());

    history
        .set_retention(
            Retention {
                max_entries: 0,
                max_age: DAY,
            },
            start,
        )
        .unwrap();
    record(&history, "c", "GET", response(200), start);
    assert!(entries(&history).is_empty());
}

#[test]
fn limpeza_total_por_colecao_e_por_entrada() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::new(dir.path().join("h.json"));
    let first = record(&history, "a", "GET", response(200), at(1));
    let second = record(&history, "b", "GET", response(200), at(2));
    let third = record(&history, "a", "GET", response(200), at(3));
    let fourth = record(&history, "b", "GET", response(200), at(4));

    assert!(history.remove(fourth, at(5)).unwrap());
    assert!(!history.remove(fourth, at(5)).unwrap());
    assert_eq!(ids(&history), [third, second, first]);

    history.remove_collection("a", at(5)).unwrap();
    assert_eq!(ids(&history), [second]);

    let retention = Retention {
        max_entries: 7,
        max_age: DAY,
    };
    history.set_retention(retention, at(5)).unwrap();
    history.clear().unwrap();
    assert!(entries(&history).is_empty());
    assert_eq!(history.retention().unwrap(), retention);
    assert!(record(&history, "a", "GET", response(200), at(6)) > fourth);

    // As limpezas também são gravações e aplicam a retenção.
    history.remove_collection("outra", at(6) + 2 * DAY).unwrap();
    assert!(entries(&history).is_empty());
}

#[test]
fn credenciais_e_corpo_nao_chegam_ao_arquivo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection(
        "c",
        json!({
            "auth_type": "Bearer",
            "auth_value": "sintetico-colecao",
            "variables": {"token": "sintetico-var-colecao"},
            "folders": [
                {"id": "f1", "path": "H", "auth_type": "API key no header", "auth_name": "X-Pasta"},
                {"id": "f2", "path": "H / Q", "auth_type": "API key na URL", "auth_name": "chave"}
            ]
        }),
    );
    let request = request(json!({
        "folder": "H / Q",
        "method": "POST",
        "url": "https://usuario:sintetico-userinfo@example.invalid/{{rota}}?api_key=sintetico-url&chave=sintetico-pasta-url#access_token=sintetico-fragmento",
        "headers": "Authorization: Bearer sintetico-cabecalho\nCookie: sintetico-cookie\nX-Pasta: sintetico-pasta-header\n# X-Api-Key: sintetico-desativado\nX-Neutro: sintetico-conhecido\nAccept: application/json",
        "params": "token=sintetico-param\nchave=sintetico-pasta-param\nq=visivel",
        "body_type": "JSON",
        "body": "{\"qualquer\": \"sintetico-corpo\"}",
        "auth_type": "Basic",
        "auth_name": "sintetico-usuario",
        "auth_value": "sintetico-senha",
        "variables": {"senha": "sintetico-variavel"},
        "desconhecido": "sintetico-extra"
    }));
    let redactor = Redactor::new(["sintetico-conhecido".into(), "sintetico-caminho".into()]);

    history
        .record(
            Execution {
                collection: &collection,
                request: &request,
                environment: None,
                url: "https://usuario:sintetico-userinfo@example.invalid/sintetico-caminho?chave=sintetico-enviado&api_key=sintetico-enviado2&q=visivel",
                sent_at: at(1),
                outcome: response(200),
                duration: Duration::ZERO,
            },
            &redactor,
            at(1),
        )
        .unwrap();

    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("sintetico-"), "{raw}");
    let entry = entries(&history).remove(0);
    assert_eq!(
        entry.url,
        "https://example.invalid/[REDACTED]?chave=&api_key=&q=visivel"
    );
    assert!(entry.body_omitted && entry.redacted);
    let draft = entry.draft();
    assert_eq!(
        draft.headers,
        "X-Neutro: [REDACTED]\nAccept: application/json"
    );
    assert_eq!(draft.params, "token=\nchave=\nq=visivel");
    assert_eq!(
        draft.url,
        "https://example.invalid/{{rota}}?api_key=&chave=#access_token="
    );
    assert_eq!(draft.body, "");
    assert_eq!(draft.auth_name, "");
    assert_eq!(draft.auth_value, "");
    assert!(draft.extra.is_empty());
    assert!(!format!("{entry:?}").contains("example.invalid"));
}

#[test]
fn scripts_do_not_reach_the_history_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection("c", json!({}));
    let mut request = request(json!({"url": "https://example.invalid/a"}));
    request.script_before = "// sintetico-script-antes".to_owned();
    request.script_after = "// sintetico-script-depois".to_owned();

    history
        .record(
            Execution {
                collection: &collection,
                request: &request,
                environment: None,
                url: &request.url,
                sent_at: at(1),
                outcome: response(200),
                duration: Duration::ZERO,
            },
            &Redactor::default(),
            at(1),
        )
        .unwrap();

    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("sintetico-script"), "{raw}");
    let draft = entries(&history).remove(0).draft();
    assert!(draft.script_before.is_empty());
    assert!(draft.script_after.is_empty());
}

#[test]
fn sobra_de_usuario_sai_e_nome_de_api_key_fica() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection("c", json!({}));

    for (kind, name) in [
        ("Bearer", "sintetico-sobra"),
        ("Nenhuma", "sintetico-sobra"),
        ("API key no header", "X-Chave"),
    ] {
        let request = request(json!({
            "auth_type": kind, "auth_name": name, "headers": "Accept: */*\n\nX-Um: 1"
        }));
        history
            .record(
                Execution {
                    collection: &collection,
                    request: &request,
                    environment: None,
                    url: &request.url,
                    sent_at: at(1),
                    outcome: response(200),
                    duration: Duration::ZERO,
                },
                &Redactor::default(),
                at(1),
            )
            .unwrap();
        let entry = entries(&history).remove(0);
        let draft = entry.draft();
        assert_eq!(draft.headers, request.headers);
        if kind == "API key no header" {
            assert_eq!(draft.auth_name, name);
            assert!(!entry.redacted);
        } else {
            assert_eq!(draft.auth_name, "");
            assert!(entry.redacted);
        }
    }
    assert!(!fs::read_to_string(&path).unwrap().contains("sintetico-"));
}

#[test]
fn segredo_codificado_na_url_enviada_nao_e_gravado() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection("c", json!({}));
    let request = request(json!({"url": "https://example.invalid/{{segredo}}?q={{outro}}"}));
    let redactor = Redactor::new(["abc def".into(), "gh+ij kl".into()]);

    for url in [
        "https://example.invalid/abc%20def?q=1",
        "https://example.invalid/x?q=abc+def",
        "https://example.invalid/gh+ij%20kl",
    ] {
        history
            .record(
                Execution {
                    collection: &collection,
                    request: &request,
                    environment: None,
                    url,
                    sent_at: at(1),
                    outcome: response(200),
                    duration: Duration::ZERO,
                },
                &redactor,
                at(1),
            )
            .unwrap();
    }

    // Sem como mascarar com segurança, fica a URL do workspace.
    for entry in entries(&history) {
        assert_eq!(entry.url, request.url);
    }
}

#[test]
fn segredo_codificado_na_url_do_workspace_nao_e_gravado() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    // O valor de "token" coincide com o nome da variável usada na URL, que não revela nada.
    let collection = collection("c", json!({"variables": {"token": "segredo"}}));
    let redactor = Redactor::new(["demo/abc".into()]);
    let encoded = "https://example.invalid/demo%2Fabc";
    let template = "https://example.invalid/{{segredo}}";
    let harmless = "https://example.invalid/x";

    for (saved, sent, url, draft) in [
        (encoded, encoded, "[REDACTED]", "[REDACTED]"),
        (encoded, harmless, harmless, "[REDACTED]"),
        (template, encoded, template, template),
    ] {
        let request = request(json!({ "url": saved }));
        history
            .record(
                Execution {
                    collection: &collection,
                    request: &request,
                    environment: None,
                    url: sent,
                    sent_at: at(1),
                    outcome: response(200),
                    duration: Duration::ZERO,
                },
                &redactor,
                at(1),
            )
            .unwrap();
        let entry = entries(&history).remove(0);
        assert_eq!(entry.url, url);
        assert_eq!(entry.draft().url, draft);
        assert_eq!(entry.redacted, saved == encoded);
    }
    assert!(!fs::read_to_string(&path).unwrap().contains("demo"));
}

#[test]
fn credencial_em_texto_claro_expandida_na_url_nao_e_gravada() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection(
        "c",
        json!({
            "variables": {"token": "sintetico-colecao"},
            "auth_type": "API key na URL", "auth_name": "chave", "auth_value": "{{api_key}}"
        }),
    );
    let environment: Environment = serde_json::from_value(json!({
        "id": "e", "name": "Local",
        "variables": {"senha": "sintetico ambiente/1", "api_key": "sintetico+/="}
    }))
    .unwrap();
    let send = |template: &str, url: &str| {
        let request = request(json!({ "url": template }));
        history
            .record(
                Execution {
                    collection: &collection,
                    request: &request,
                    environment: Some(&environment),
                    url,
                    sent_at: at(1),
                    outcome: response(200),
                    duration: Duration::ZERO,
                },
                &Redactor::default(),
                at(1),
            )
            .unwrap();
        entries(&history).remove(0).url
    };

    let path_template = "https://example.invalid/bot{{token}}/send";
    assert_eq!(
        send(
            path_template,
            "https://example.invalid/botsintetico-colecao/send"
        ),
        path_template
    );
    let query_template = "https://example.invalid/?q={{senha}}";
    assert_eq!(
        send(
            query_template,
            "https://example.invalid/?q=sintetico+ambiente%2F1"
        ),
        query_template
    );
    // O parâmetro sensível já é esvaziado, então o restante da URL enviada continua útil.
    assert_eq!(
        send(
            "https://{{host}}/itens",
            "https://example.invalid/itens?chave=sintetico%2B%2F%3D"
        ),
        "https://example.invalid/itens?chave="
    );
    assert!(!fs::read_to_string(&path).unwrap().contains("sintetico"));
}

#[test]
fn a_graphql_query_and_variables_stay_out_of_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::new(dir.path().join("h.json"));
    let original = request(json!({
        "method": "POST",
        "url": "https://example.invalid/graphql",
        "graphql": {
            "query": "{ viewer { email } }",
            "variables": "{\"nota\": \"sintetico-variavel\"}"
        }
    }));
    let collection = collection("c", json!({"requests": [original]}));
    history
        .record(
            Execution {
                collection: &collection,
                request: &original,
                environment: None,
                url: "https://example.invalid/graphql",
                sent_at: at(1),
                outcome: response(200),
                duration: Duration::ZERO,
            },
            &Redactor::default(),
            at(1),
        )
        .unwrap();

    let entry = entries(&history).remove(0);
    // Sem o corpo, o histórico marca que havia um, e o rascunho não o traz de volta.
    assert!(entry.body_omitted);
    let draft = entry.draft();
    assert!(draft.graphql.is_none());
    assert!(draft.body.is_empty());
    let stored = fs::read_to_string(dir.path().join("h.json")).unwrap();
    assert!(!stored.contains("viewer") && !stored.contains("sintetico-variavel"));
}

#[test]
fn repetir_devolve_rascunho_com_variaveis_sem_sobrescrever_a_original() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::new(dir.path().join("h.json"));
    let original = request(json!({
        "url": "{{base}}/itens?token={{token}}",
        "headers": "Authorization: Bearer {{token}}\r\nX-Api-Key: myhttp-secret://env/CHAVE\r\nAccept: */*",
        "params": "api_key={{chave}}\npagina=1",
        "body_type": "Texto",
        "body": "corpo original",
        "auth_type": "Basic",
        "auth_name": "{{usuario}}",
        "auth_value": "{{senha}}",
        "variables": {"token": "{{outro}}", "pagina": "2"}
    }));
    let collection = collection("c", json!({"requests": [original]}));
    history
        .record(
            Execution {
                collection: &collection,
                request: &original,
                environment: None,
                url: "https://example.invalid/itens",
                sent_at: at(1),
                outcome: response(200),
                duration: Duration::ZERO,
            },
            &Redactor::default(),
            at(1),
        )
        .unwrap();

    let entry = entries(&history).remove(0);
    assert!(entry.body_omitted && !entry.redacted);
    let draft = entry.draft();
    let mut expected = original.clone();
    expected.id.clear();
    expected.body.clear();
    assert!(draft == expected);

    let mut workspace = Workspace {
        collections: vec![collection],
        ..Workspace::default()
    };
    workspace
        .save_draft(Draft {
            id: "d".into(),
            collection_id: Some("c".into()),
            request: draft,
        })
        .unwrap();
    workspace.apply_draft("d").unwrap();
    let requests = &workspace.collections[0].requests;
    assert_eq!(requests.len(), 2);
    assert!(requests[0] == original);
}

#[test]
fn parametro_com_nome_vindo_de_variavel_sensivel_e_limpo() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection(
        "c",
        json!({
            "variables": {
                "parametro": "access_token",
                "indireto": "{{parametro}}",
                "cabecalho": "X-API-Key",
                "regra": "chave",
                "sobreposto": "pagina",
                "local": "propria",
                "neutro": "pagina"
            },
            "folders": [
                {"id": "f", "path": "H", "auth_type": "API key na URL", "auth_name": "chave"}
            ]
        }),
    );
    let environment: Environment = serde_json::from_value(json!({
        "id": "e", "name": "Local", "variables": {"sobreposto": "senha"}
    }))
    .unwrap();
    let request = request(json!({
        "folder": "H",
        "auth_type": "API key na URL",
        "auth_name": "propria",
        "url": "https://example.invalid/a?{{parametro}}=sintetico-1&{{neutro}}=1#/rota?{{indireto}}=sintetico-2",
        "params": "{{parametro}}=sintetico-3\n# {{indireto}}=sintetico-4\n{{cabecalho}}=sintetico-5\n{{regra}}=sintetico-6\n{{sobreposto}}=sintetico-7\npre_{{parametro}}=sintetico-8\n{{local}}=sintetico-9\n{{parametro}}={{valor}}\n{{neutro}}=2"
    }));
    history
        .record(
            Execution {
                collection: &collection,
                request: &request,
                environment: Some(&environment),
                url: "https://example.invalid/a?access_token=sintetico-1&pagina=1",
                sent_at: at(1),
                outcome: response(200),
                duration: Duration::ZERO,
            },
            &Redactor::default(),
            at(1),
        )
        .unwrap();

    assert!(!fs::read_to_string(&path).unwrap().contains("sintetico"));
    let entry = entries(&history).remove(0);
    assert!(entry.redacted);
    let draft = entry.draft();
    assert_eq!(
        draft.url,
        "https://example.invalid/a?{{parametro}}=&{{neutro}}=1#/rota?{{indireto}}="
    );
    assert_eq!(
        draft.params,
        "{{parametro}}=\n# {{indireto}}=\n{{cabecalho}}=\n{{regra}}=\n{{sobreposto}}=\npre_{{parametro}}=\n{{local}}=\n{{parametro}}={{valor}}\n{{neutro}}=2"
    );
}

#[test]
fn cabecalho_herdado_com_variavel_ausente_nao_torna_parametro_sensivel() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    // O cabeçalho herdado tem uma variável ausente, mas a requisição o substitui.
    let collection = collection(
        "c",
        json!({"variables": {"nome": "pagina"}, "headers": "X-A: {{sumiu}}"}),
    );
    let request = request(json!({"params": "{{nome}}=1", "headers": "X-A: ok"}));
    history
        .record(
            Execution {
                collection: &collection,
                request: &request,
                environment: None,
                url: "https://example.invalid/a?pagina=1",
                sent_at: at(1),
                outcome: response(200),
                duration: Duration::ZERO,
            },
            &Redactor::default(),
            at(1),
        )
        .unwrap();

    let entry = entries(&history).remove(0);
    // `nome` vale `pagina`, um nome comum: o parâmetro fica como foi escrito.
    assert_eq!(entry.draft().params, "{{nome}}=1");
}

#[test]
fn entrada_guarda_o_ambiente_do_envio() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    record(&history, "c", "GET", response(200), at(1));
    let collection = collection("c", json!({}));
    let environment: Environment = serde_json::from_value(json!({
        "id": "producao", "name": "Produção sintetico", "variables": {}
    }))
    .unwrap();
    let request = request(json!({}));
    history
        .record(
            Execution {
                collection: &collection,
                request: &request,
                environment: Some(&environment),
                url: &request.url,
                sent_at: at(2),
                outcome: response(200),
                duration: Duration::ZERO,
            },
            &Redactor::new(["sintetico".into()]),
            at(2),
        )
        .unwrap();

    let [with, without] = &entries(&history)[..] else {
        panic!("duas entradas");
    };
    assert_eq!(with.environment_id.as_deref(), Some("producao"));
    assert_eq!(
        with.environment_name.as_deref(),
        Some("Produção [REDACTED]")
    );
    assert_eq!(
        (&without.environment_id, &without.environment_name),
        (&None, &None)
    );

    // Um arquivo gravado antes destes campos continua sendo lido.
    let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    for entry in file["entries"].as_array_mut().unwrap() {
        let fields = entry.as_object_mut().unwrap();
        fields.remove("environment_id");
        fields.remove("environment_name");
    }
    fs::write(&path, file.to_string()).unwrap();
    let old = entries(&history);
    assert_eq!(old.len(), 2);
    assert!(old.iter().all(|entry| entry.environment_id.is_none()));
}

#[test]
fn retencao_usa_o_momento_do_registro_e_nao_o_do_envio() {
    let dir = tempfile::tempdir().unwrap();
    let history = History::new(dir.path().join("h.json"));
    let retention = Retention {
        max_entries: 500,
        max_age: DAY,
    };
    history.set_retention(retention, at(0)).unwrap();
    record(&history, "c", "GET", response(200), at(0));

    // Pelo momento do envio a primeira ainda ficaria; pelo do registro, já venceu.
    let collection = collection("c", json!({}));
    let request = request(json!({}));
    let sent_at = at(0) + DAY / 2;
    let second = history
        .record(
            Execution {
                collection: &collection,
                request: &request,
                environment: None,
                url: &request.url,
                sent_at,
                outcome: response(200),
                duration: DAY / 2,
            },
            &Redactor::default(),
            at(0) + DAY + Duration::from_millis(1),
        )
        .unwrap();

    assert_eq!(ids(&history), [second]);
    assert_eq!(entries(&history)[0].at(), sent_at);
}

#[test]
fn query_que_comeca_na_variavel_base_e_limpa() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection(
        "c",
        json!({"variables": {
            "base": "https://api.example.com/itens?limit=10",
            "parametro": "access_token"
        }}),
    );
    let sent = "https://api.example.com/itens?limit=10&access_token=sintetico-enviado";

    for (saved, draft) in [
        (
            "{{base}}&{{parametro}}=sintetico-1",
            "{{base}}&{{parametro}}=",
        ),
        (
            "{{base}}&{{parametro}}=sintetico-2#/rota?x=1",
            "{{base}}&{{parametro}}=#/rota?x=1",
        ),
        ("{{base}}&pagina=1", "{{base}}&pagina=1"),
        // O `&` da senha não inicia uma query: a credencial da autoridade sai inteira.
        (
            "{{esquema}}://usuario:sintetico&resto@example.invalid/a",
            "{{esquema}}://example.invalid/a",
        ),
    ] {
        let request = request(json!({ "url": saved }));
        history
            .record(
                Execution {
                    collection: &collection,
                    request: &request,
                    environment: None,
                    url: sent,
                    sent_at: at(1),
                    outcome: response(200),
                    duration: Duration::ZERO,
                },
                &Redactor::default(),
                at(1),
            )
            .unwrap();
        let entry = entries(&history).remove(0);
        assert_eq!(entry.draft().url, draft);
        assert_eq!(entry.redacted, saved != draft);
    }
    assert!(!fs::read_to_string(&path).unwrap().contains("sintetico"));
}

#[test]
fn idade_e_descarte_contam_do_registro_e_entrada_antiga_do_envio() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection("c", json!({}));
    let request = request(json!({}));
    let send = |sent_at: SystemTime, now: SystemTime| {
        history
            .record(
                Execution {
                    collection: &collection,
                    request: &request,
                    environment: None,
                    url: &request.url,
                    sent_at,
                    outcome: response(200),
                    duration: Duration::ZERO,
                },
                &Redactor::default(),
                now,
            )
            .unwrap()
    };
    let retention = |max_entries| Retention {
        max_entries,
        max_age: DAY,
    };
    history.set_retention(retention(1), at(0)).unwrap();

    // Enviada há mais que a idade máxima, mas registrada agora.
    let first = send(at(0), at(0) + 2 * DAY);
    assert_eq!(ids(&history), [first]);
    // Enviada antes da primeira e registrada depois: sai a primeira.
    let second = send(at(0) - DAY, at(1) + 2 * DAY);
    assert_eq!(ids(&history), [second]);

    // Sem o campo, como nos arquivos antigos, vale o momento do envio.
    let mut file: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    let fields = file["entries"][0].as_object_mut().unwrap();
    assert!(fields.remove("recorded_at_ms").is_some());
    fs::write(&path, file.to_string()).unwrap();
    history
        .set_retention(retention(1), at(1) + 2 * DAY)
        .unwrap();
    assert!(entries(&history).is_empty());
}

#[test]
fn arquivo_corrompido_ou_de_outra_versao_nao_e_sobrescrito() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let history = History::new(&path);
    let collection = collection("c", json!({}));
    let request = request(json!({}));
    let execution = Execution {
        collection: &collection,
        request: &request,
        environment: None,
        url: &request.url,
        sent_at: at(1),
        outcome: response(200),
        duration: Duration::ZERO,
    };

    for content in [
        "",
        "{\"version\":1,\"entries\":[",
        "{\"version\":1,\"segredo\":\"sintetico\"}",
        "{\"version\":99}",
    ] {
        fs::write(&path, content).unwrap();
        let errors = [
            history
                .record(execution, &Redactor::default(), at(1))
                .map(|_| ()),
            history.list(&Filter::default()).map(|_| ()),
            history.retention().map(|_| ()),
            history.set_retention(Retention::default(), at(1)),
            history.clear(),
            history.remove_collection("c", at(1)),
            history.remove(1, at(1)).map(|_| ()),
        ];
        for result in errors {
            let error = result.unwrap_err();
            if content.contains("99") {
                assert!(matches!(error, HistoryError::Version(99)));
            } else {
                assert!(matches!(error, HistoryError::Corrupted(_)));
            }
            assert!(!error.to_string().contains("sintetico"));
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), content);
    }
}

#[test]
fn gravacoes_simultaneas_nao_se_perdem() {
    const WRITERS: usize = 8;
    const WRITES: usize = 10;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("h.json");
    let barrier = Barrier::new(WRITERS);

    thread::scope(|scope| {
        for _ in 0..WRITERS {
            scope.spawn(|| {
                let history = History::new(&path);
                barrier.wait();
                for _ in 0..WRITES {
                    record(&history, "c", "GET", response(200), at(1));
                }
            });
        }
    });

    let unique: BTreeSet<u64> = ids(&History::new(&path)).into_iter().collect();
    assert_eq!(unique.len(), WRITERS * WRITES);
}
