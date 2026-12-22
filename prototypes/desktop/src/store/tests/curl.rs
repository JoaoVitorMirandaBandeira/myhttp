//! Cópia como cURL a partir do formulário.

use myhttp_core::{Upload, UploadField, import_curl};

use super::{super::curl::Copied, *};

const SECRET: &str = "s3ntinela";

/// A requisição `r1` sem variáveis nem autenticação, e um ambiente com `host`.
fn plain() -> (TempDir, Store) {
    let dir = TempDir::new();
    let mut value = document();
    let request = &mut value["collections"][0]["requests"][0];
    request["url"] = "https://api.exemplo.test/itens".into();
    request["headers"] = "".into();
    request["params"] = "".into();
    request["auth_type"] = "Nenhuma".into();
    value["environments"][0]["variables"] = json!({ "host": "exemplo.test" });
    write(&dir.file(), &value);
    let store = open(&dir.file());
    (dir, store)
}

fn screen(store: &Store) -> Screen {
    Screen {
        environment_slot: Some(0),
        environment_slot: Some(0),
        environment: store.workspace().environments.first().map(env_form),
        scopes: Vec::new(),
    }
}

fn copy(store: &Store, form: Form) -> Copied {
    store
        .copy_curl(&edit(Some((0, 0)), form), &screen(store))
        .expect("cópia")
}

fn row(key: &str, value: &str) -> Row {
    Row::new(key, value)
}

fn has(warnings: &[String], text: &str) -> bool {
    warnings.iter().any(|warning| warning.contains(text))
}

#[test]
fn the_command_comes_from_the_unsaved_screen() {
    let (_dir, store) = plain();
    let before = store.workspace().clone();
    let mut form = form_at(&store, 0, 0);
    form.method = "PUT".into();
    form.url = "https://{{host}}/novo?pagina=2".into();
    form.params = vec![row("pagina", "2")];
    form.headers = vec![row("X-Nome", "O'Neil")];
    form.body_kind = BodyKind::Raw;
    form.raw_format = 0;
    form.raw = "{\n  \"nome\": \"d'água\"\n}".into();

    let copied = copy(&store, form.clone());
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);
    let imported = import_curl(&copied.command).expect(&copied.command);
    assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
    let shown = form_from_request(&imported.request);
    assert_eq!(shown.method, form.method);
    assert_eq!(shown.url, form.url);
    assert_eq!(shown.raw, form.raw);
    assert_eq!(shown.headers[0], form.headers[0]);
    assert_eq!(store.workspace(), &before, "copiar não grava");
}

#[test]
fn a_request_that_was_never_saved_can_be_copied() {
    let (_dir, store) = plain();
    let mut form = form_from_request(&new_request());
    form.url = "https://exemplo.test/rascunho".into();
    let copied = store
        .copy_curl(&edit(None, form), &screen(&store))
        .expect("cópia");
    assert!(copied.command.contains("'https://exemplo.test/rascunho'"));
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);
}

#[test]
fn credentials_and_vault_references_are_masked_without_being_read() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.method = "POST".into();
    form.auth = AuthType::Bearer;
    form.token = SECRET.into();
    form.url = format!("https://exemplo.test/a?access_token={SECRET}");
    form.params = vec![row("access_token", SECRET)];
    form.headers = vec![
        row("X-API-Key", SECRET),
        row("X-Cofre", "myhttp-secret://keyring/s3ntinela"),
        row("{{host}}", SECRET),
    ];
    form.body_kind = BodyKind::Raw;
    form.raw_format = 0;
    form.raw = format!(r#"{{"senha":"{SECRET}"}}"#);

    let copied = copy(&store, form.clone());
    assert!(!copied.command.contains(SECRET), "{}", copied.command);
    assert!(!copied.command.contains("myhttp-secret"));
    assert!(copied.command.contains("Bearer [REDACTED]"));
    assert!(has(&copied.warnings, "[REDACTED]"), "{:?}", copied.warnings);
    assert!(!has(&copied.warnings, SECRET), "{:?}", copied.warnings);

    // Só a referência à variável continua: o valor dela não é resolvido.
    form.token = "{{host}}".into();
    let copied = copy(&store, form);
    assert!(copied.command.contains("Bearer {{host}}"));
}

#[test]
fn warnings_cover_missing_variables_and_omitted_or_unchecked_bodies() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.method = "POST".into();
    form.url = "https://exemplo.test/{{ausente}}".into();
    form.body_kind = BodyKind::Raw;
    form.raw_format = 1;
    form.raw = "senha: abc".into();
    let copied = copy(&store, form.clone());
    assert!(has(&copied.warnings, "ausente"), "{:?}", copied.warnings);
    assert!(
        has(&copied.warnings, "sem máscara"),
        "{:?}",
        copied.warnings
    );

    form.url = "https://exemplo.test".into();
    for kind in [BodyKind::FormData, BodyKind::Binary, BodyKind::GraphQl] {
        form.body_kind = kind;
        let copied = copy(&store, form.clone());
        assert!(!copied.command.contains("--data-raw"), "{}", copied.command);
        assert!(
            has(&copied.warnings, "ficou fora do comando"),
            "{:?}",
            copied.warnings
        );
    }
}

#[test]
fn an_upload_saved_in_the_file_is_reported_as_omitted() {
    let (_dir, store) = plain();
    let mut request = store.workspace().collections[0].requests[0].clone();
    request.method = "POST".into();
    request.body_type = BodyType::None;
    request.body.clear();
    request.upload = Some(Upload::Multipart {
        fields: vec![UploadField::Text {
            name: "senha".into(),
            value: SECRET.into(),
        }],
    });
    let mut edit = edit(Some((0, 0)), form_from_request(&request));
    edit.base = Some(request);
    let copied = store.copy_curl(&edit, &screen(&store)).expect("cópia");
    assert!(!copied.command.contains(SECRET), "{}", copied.command);
    assert!(
        has(&copied.warnings, "ficou fora do comando"),
        "{:?}",
        copied.warnings
    );
}

#[test]
fn inherited_authentication_is_reported_only_when_there_is_a_rule() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.auth = AuthType::Inherit;
    let copied = copy(&store, form.clone());
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);

    // A regra da coleção usa uma variável ausente, que não está no comando.
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][0]["auth_type"] = "Bearer".into();
    value["collections"][0]["auth_value"] = "{{cracha}}".into();
    let request = &mut value["collections"][0]["requests"][0];
    request["url"] = "https://exemplo.test".into();
    request["headers"] = "".into();
    request["params"] = "".into();
    request["auth_type"] = "Herdar".into();
    write(&dir.file(), &value);
    let store = open(&dir.file());
    let copied = copy(&store, form_at(&store, 0, 0));
    assert!(!copied.command.contains("Authorization"));
    assert_eq!(copied.warnings.len(), 1, "{:?}", copied.warnings);
    assert!(has(&copied.warnings, "herdada"), "{:?}", copied.warnings);
}

#[test]
fn an_unreadable_scope_still_reports_the_inherited_authentication() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.auth = AuthType::Inherit;
    // Duas variáveis com o mesmo nome: o ambiente não pode ser lido.
    let mut bad = screen(&store);
    let environment = bad.environment.as_mut().expect("ambiente");
    let variable = environment.variables[0].clone();
    environment.variables.push(variable);
    let copied = store
        .copy_curl(&edit(Some((0, 0)), form.clone()), &bad)
        .expect("cópia");
    assert!(
        !copied.command.contains("Authorization"),
        "{}",
        copied.command
    );
    assert!(
        has(&copied.warnings, "não foram conferidas"),
        "{:?}",
        copied.warnings
    );
    assert!(has(&copied.warnings, "herdada"), "{:?}", copied.warnings);

    // Sem herança, o aviso sobre ela não aparece.
    form.auth = AuthType::None;
    let copied = store
        .copy_curl(&edit(Some((0, 0)), form), &bad)
        .expect("cópia");
    assert!(
        has(&copied.warnings, "não foram conferidas"),
        "{:?}",
        copied.warnings
    );
    assert!(!has(&copied.warnings, "herdada"), "{:?}", copied.warnings);
}

#[test]
fn disabled_rows_stay_out_of_the_command() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    let off = |key: &str| Row {
        enabled: false,
        ..row(key, SECRET)
    };
    form.headers = vec![row("X-A", "1"), off("X-Fora")];
    form.params.push(off("fora"));
    let copied = copy(&store, form);
    assert!(copied.command.contains("X-A"), "{}", copied.command);
    assert!(!copied.command.contains("ora"), "{}", copied.command);
    assert!(!copied.command.contains(SECRET), "{}", copied.command);
}

#[test]
fn what_the_form_cannot_represent_is_refused_without_a_command() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.url = "file:///etc/passwd".into();
    form.params = Vec::new();
    let error = store
        .copy_curl(&edit(Some((0, 0)), form), &screen(&store))
        .expect_err("URL recusada");
    assert!(error.contains("HTTP ou HTTPS"), "{error}");
}
