//! Histórico: o que vai para o arquivo, o desfecho de cada envio e a reabertura.

use std::{
    cell::RefCell,
    rc::Rc,
    time::{Duration, SystemTime},
};

use myhttp_history::{ErrorKind, Filter, History, HttpVersion, Outcome};
use myhttp_secrets::SecretValue;

use super::{
    super::history::{Dispatch, Recording, environment_warning, load_history, prune_history},
    *,
};

#[test]
fn a_resposta_guardada_volta_com_status_cabecalhos_e_corpo() {
    let dir = TempDir::new();
    let history = History::new(dir.file());
    history.set_keep_responses(true).unwrap();
    let collection: myhttp_core::Collection = serde_json::from_value(serde_json::json!({
        "id": "c", "name": "API", "requests": [], "variables": {}
    }))
    .unwrap();
    let request: myhttp_core::Request = serde_json::from_value(serde_json::json!({
        "id": "r", "name": "Listar", "method": "GET", "url": "https://example.invalid/a",
        "headers": "", "params": "", "body_type": "Nenhum", "body": "",
        "auth_type": "Herdar", "auth_name": "", "auth_value": "", "folder": ""
    }))
    .unwrap();
    let now = SystemTime::now();
    let headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
    history
        .record_with_response(
            myhttp_history::Execution {
                collection: &collection,
                request: &request,
                environment: None,
                url: &request.url,
                sent_at: now,
                outcome: Outcome::Response {
                    status: 201,
                    version: HttpVersion::Http11,
                    size: 8,
                },
                duration: Duration::from_millis(9),
            },
            &myhttp_history::Redactor::default(),
            Some(myhttp_history::ResponseCopy::new(
                201,
                &headers,
                b"{\"id\":7}",
            )),
            now,
        )
        .unwrap();

    let entry = history.list(&Filter::default()).unwrap().remove(0);
    let saved = history.saved_response(entry.id).unwrap().unwrap();
    let exchange = crate::store::saved_exchange(&entry, saved);
    assert_eq!(exchange.status, 201);
    assert_eq!(exchange.body(), b"{\"id\":7}");
    assert_eq!(exchange.http_version, "HTTP/1.1");
    assert_eq!(exchange.duration_ms, 9);
    assert!(exchange.is_json);
    assert_eq!(exchange.transport.final_url.as_str(), "https://example.invalid/a");
}

const SECRETS_IN_PLAIN_TEXT: [&str; 4] = [
    "valor-secreto",
    "chave-da-pasta",
    "token-no-cabecalho",
    "corpo-sigiloso",
];

/// A requisição `r2` herda uma API key de query da pasta, leva uma variável secreta de
/// nome comum no caminho, um token literal no cabeçalho e um corpo.
fn sensitive_store() -> (TempDir, Store) {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let mut next = store.workspace().clone();
    let collection = &mut next.collections[0];
    collection.folders[0].auth_type = AuthType::ApiQuery;
    collection.folders[0].auth_name = "chave".into();
    collection.folders[0].auth_value = "chave-da-pasta".into();
    let request = &mut collection.requests[0];
    request.method = "POST".into();
    request.url = "{{baseUrl}}/itens/{{codigo}}".into();
    request.params = String::new();
    request.headers = "Authorization: Bearer token-no-cabecalho".into();
    request.auth_type = AuthType::Inherit;
    request.body_type = BodyType::Json;
    request.body = "{\"senha\":\"corpo-sigiloso\"}".into();
    request
        .variables
        .insert("propria".into(), "da-requisicao".into());
    let environment = &mut next.environments[0];
    environment
        .variables
        .insert("codigo".into(), "valor-secreto".into());
    environment
        .extra
        .insert(SECRETS.to_owned(), json!(["codigo"]));
    store.write(next).unwrap();
    (dir, store)
}

fn screen(store: &Store) -> Screen {
    Screen {
        environment_slot: Some(0),
        environment: store.workspace().environments.first().map(env_form),
        scopes: Vec::new(),
    }
}

/// Registra o envio de `r2` como a janela faz.
fn record(store: &Store, history: &History, outcome: Outcome) {
    let tab = edit(Some((0, 0)), form_at(store, 0, 0));
    let screen = screen(store);
    let sent = store.prepare(&tab, &screen).ok().unwrap();
    let dispatch = Dispatch {
        url: sent.request.url.to_string(),
        credentials: sent.credentials,
        redactor: sent.redactor,
        sent_at: SystemTime::now(),
    };
    assert!(dispatch.url.contains("valor-secreto"), "{}", dispatch.url);
    assert!(dispatch.url.contains("chave-da-pasta"), "{}", dispatch.url);
    store
        .history_snapshot(&tab, &screen, "e1")
        .unwrap()
        .record(
            history,
            &dispatch,
            outcome,
            Duration::from_millis(12),
            None,
            SystemTime::now(),
        )
        .unwrap();
}

const OK: Outcome = Outcome::Response {
    status: 201,
    version: HttpVersion::Http11,
    size: 2,
};

#[test]
fn the_history_file_has_no_credentials_secrets_or_body() {
    let (dir, store) = sensitive_store();
    let path = dir.0.join("dados/history.json");
    let history = History::new(&path);
    record(&store, &history, OK);

    let written = fs::read_to_string(&path).unwrap();
    for secret in SECRETS_IN_PLAIN_TEXT {
        assert!(!written.contains(secret), "{secret} em {written}");
    }
    let entries = history.list(&Filter::default()).unwrap();
    let entry = &entries[0];
    assert_eq!(entry.method, "POST");
    assert_eq!(entry.status, Some(201));
    assert_eq!(entry.duration_ms, 12);
    assert_eq!(entry.collection_id, "c1");
    // A janela usa um ID próprio para preparar; o gravado é o do arquivo.
    assert_eq!(entry.environment_id.as_deref(), Some("e1"));
    assert_eq!(entry.environment_name.as_deref(), Some("Local"));
    assert!(entry.body_omitted);
    assert!(entry.redacted);
    assert!(entry.url.contains("/itens/"), "{}", entry.url);
}

#[test]
fn a_vault_value_in_the_path_never_reaches_the_history_file() {
    const REFERENCE: &str = "myhttp-secret://keyring/codigo";
    let (dir, mut store) = sensitive_store();
    let mut next = store.workspace().clone();
    // Nome neutro e sem a marca de secreta: só o envio preparado conhece o valor.
    let environment = &mut next.environments[0];
    environment
        .variables
        .insert("codigo".into(), REFERENCE.into());
    environment.extra.remove(SECRETS);
    store.write(next).unwrap();
    let tab = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen(&store);

    // O segundo valor vai codificado na URL.
    for (case, (secret, in_url)) in [
        ("lido-do-cofre", "lido-do-cofre"),
        ("lição-do-cofre", "li%C3%A7%C3%A3o-do-cofre"),
    ]
    .into_iter()
    .enumerate()
    {
        // Sem as credenciais, resta o redator do envio; com elas, é o que a janela faz.
        for with_credentials in [false, true] {
            let sent = store
                .outgoing(&tab, &screen)
                .ok()
                .unwrap()
                .prepare(|_| Ok(SecretValue::new(secret)))
                .ok()
                .unwrap();
            let dispatch = Dispatch {
                url: sent.request.url.to_string(),
                credentials: if with_credentials {
                    sent.credentials
                } else {
                    Vec::new()
                },
                redactor: sent.redactor,
                sent_at: SystemTime::now(),
            };
            assert!(dispatch.url.contains(in_url), "{}", dispatch.url);
            let path = dir.0.join(format!("cofre-{case}-{with_credentials}.json"));
            store
                .history_snapshot(&tab, &screen, "e1")
                .unwrap()
                .record(
                    &History::new(&path),
                    &dispatch,
                    OK,
                    Duration::from_millis(12),
                    None,
                    SystemTime::now(),
                )
                .unwrap();

            let written = fs::read_to_string(&path).unwrap();
            for plain in [secret, in_url] {
                assert!(!written.contains(plain), "{plain} em {written}");
            }
            assert!(written.contains("/itens/"), "{written}");
        }
    }
}

#[test]
fn reopening_builds_another_request_and_keeps_the_original() {
    let (dir, mut store) = sensitive_store();
    let history = History::new(dir.0.join("history.json"));
    record(&store, &history, OK);
    let entry = history.list(&Filter::default()).unwrap().remove(0);
    let original = store.workspace().collections[0].requests.clone();

    let reopened = store.reopen_history(&entry);
    assert_eq!(reopened.request.id, "");
    assert_eq!(reopened.request.folder, "Contas");
    assert_eq!(reopened.request.variables["propria"], "da-requisicao");
    assert_eq!(reopened.collection_id.as_deref(), Some("c1"));
    assert_eq!(reopened.warnings.len(), 2, "{:?}", reopened.warnings);

    // A aba nova, salva, vira outra requisição.
    let mut tab = edit(None, form_from_request(&reopened.request));
    tab.collection_id = reopened.collection_id;
    tab.base = Some(reopened.request);
    let slot = store.save_edit(&tab, Active::Keep).unwrap();
    let requests = &store.workspace().collections[0].requests;
    assert_eq!(slot.slot, (0, original.len()));
    assert_eq!(requests[..original.len()], original[..]);
    assert_ne!(requests[original.len()].id, original[0].id);
    assert_eq!(requests[original.len()].folder, "Contas");

    store
        .change(&Change::Delete(NodeRef::Collection("c1".into())))
        .unwrap();
    let orphan = store.reopen_history(&entry);
    assert_eq!(orphan.collection_id, None);
    assert_eq!(orphan.request.folder, "");
    assert!(
        orphan.warnings.iter().any(|text| text.contains("Primeira")),
        "{:?}",
        orphan.warnings
    );
}

#[test]
fn a_recording_delivers_once_and_counts_as_cancelled_when_dropped() {
    let delivered = Rc::new(RefCell::new(Vec::new()));
    let recording = || {
        let delivered = delivered.clone();
        Recording::new(move |outcome, duration, _| {
            delivered.borrow_mut().push((outcome, duration))
        })
    };
    recording().finish_with_response(OK, Some(Duration::from_millis(7)), None);
    assert_eq!(*delivered.borrow(), [(OK, Duration::from_millis(7))]);

    delivered.borrow_mut().clear();
    drop(recording());
    let outcomes: Vec<_> = delivered.borrow().iter().map(|item| item.0).collect();
    assert_eq!(outcomes, [Outcome::Failure(ErrorKind::Cancelled)]);
}

#[test]
fn reading_filters_and_opening_prunes_what_expired() {
    let (dir, store) = sensitive_store();
    let history = History::new(dir.0.join("history.json"));
    record(&store, &history, OK);
    record(&store, &history, Outcome::Failure(ErrorKind::Dns));

    let failures = Filter {
        error: Some(myhttp_history::ErrorFilter::Any),
        ..Filter::default()
    };
    let listing = load_history(&history, &failures).unwrap();
    assert_eq!(listing.all.len(), 2);
    assert_eq!(listing.shown.len(), 1);
    assert_eq!(listing.shown[0].error.as_deref(), Some("dns"));

    let later = SystemTime::now() + listing.retention.max_age + Duration::from_secs(60);
    prune_history(&history, later).unwrap();
    assert!(history.list(&Filter::default()).unwrap().is_empty());

    // Um arquivo no lugar do diretório: a falha volta como erro.
    let blocked = History::new(dir.file().join("history.json"));
    assert!(prune_history(&blocked, later).is_err());
}

#[test]
fn each_workspace_has_its_own_file_in_the_data_directory() {
    let dir = TempDir::new();
    let data = Some(dir.0.join("dados").into_os_string());
    let store = Store::open(Some(dir.file()));
    let before = store.history_file(data.clone(), None).unwrap();
    assert!(before.starts_with(dir.0.join("dados/myhttp/history")));

    // O mesmo nome depois de o workspace passar a existir.
    write(&dir.file(), &document());
    assert_eq!(
        open(&dir.file()).history_file(data.clone(), None),
        Some(before.clone())
    );

    let other = Store::open(Some(dir.0.join("outro.json")));
    assert_ne!(other.history_file(data, None), Some(before));
    assert_eq!(store.history_file(None, None), None);
}

#[test]
fn a_different_active_environment_is_reported() {
    let local = Some(("e1", "Local"));
    assert_eq!(environment_warning(local, Some(("e1", "Renomeado"))), None);
    assert_eq!(environment_warning(None, None), None);
    // Sem ID, um ambiente ainda não salvo é comparado pelo nome.
    assert_eq!(
        environment_warning(Some(("", "Novo")), Some(("", "Novo"))),
        None
    );
    let warning = environment_warning(local, Some(("e2", "Produção"))).unwrap();
    assert!(
        warning.contains("Local") && warning.contains("Produção"),
        "{warning}"
    );
    assert!(environment_warning(local, None).is_some());
    assert!(environment_warning(None, local).is_some());
}
