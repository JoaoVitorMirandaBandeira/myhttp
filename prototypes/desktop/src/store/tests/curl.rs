//! Cópia como cURL a partir do formulário, com o mesmo preparo do envio.

use myhttp_core::{Upload, UploadField, import_curl};
use myhttp_secrets::{SecretError, SecretRef, SecretValue};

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
        environment: store.workspace().environments.first().map(env_form),
        scopes: Vec::new(),
    }
}

fn copy_with(
    store: &Store,
    edit: Edit,
    screen: &Screen,
    vault: impl FnMut(&SecretRef) -> Result<SecretValue, SecretError>,
) -> Result<Copied, String> {
    store.curl_outgoing(&edit, screen)?.copy(vault)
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
    assert_eq!(shown.url, "https://exemplo.test/novo?pagina=2");
    assert_eq!(shown.raw, form.raw);
    assert_eq!(shown.headers[0].key.to_ascii_lowercase(), "x-nome");
    assert_eq!(shown.headers[0].value, "O'Neil");
    assert_eq!(store.workspace(), &before, "copiar não grava");
}

#[test]
fn script_so_com_espacos_nao_gera_aviso_no_curl() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.script_before = " \n\t".into();
    form.script_after = "  ".into();
    let copied = copy(&store, form.clone());
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);

    // Controle: um script com texto avisa.
    form.script_after = "// depois".into();
    let copied = copy(&store, form);
    assert!(has(&copied.warnings, "scripts"), "{:?}", copied.warnings);
}

#[test]
fn a_request_that_was_never_saved_can_be_copied() {
    let (_dir, store) = plain();
    let mut form = form_from_request(&new_request());
    form.url = "https://exemplo.test/rascunho".into();
    let copied = store
        .curl_outgoing(&edit(None, form), &screen(&store))
        .expect("cópia")
        .copy(|_| Ok(SecretValue::new("valor-do-cofre")))
        .expect("comando");
    assert!(copied.command.contains("'https://exemplo.test/rascunho'"));
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);
}

#[test]
fn credentials_and_vault_references_are_resolved_without_logging_them() {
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

    let copied = copy(&store, form);
    assert!(copied.command.contains(&format!("Bearer {SECRET}")));
    assert!(copied.command.contains(&format!("x-api-key: {SECRET}")));
    assert!(copied.command.contains("x-cofre: valor-do-cofre"));
    assert!(!copied.command.contains("[REDACTED]"));
    assert!(!copied.command.contains("myhttp-secret"));
    assert!(!copied.command.contains("{{"), "{}", copied.command);
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);
    assert!(!has(&copied.warnings, "copiado"));
    assert!(!has(&copied.warnings, "REDACTED"));

    let debug = format!("{copied:?}");
    assert!(!debug.contains(SECRET), "{debug}");
    assert!(!debug.contains("valor-do-cofre"), "{debug}");
    assert!(!debug.contains("curl"), "{debug}");

    // O comando importado prepara o mesmo envio.
    let imported = import_curl(&copied.command).expect(&copied.command);
    let prepared = store
        .outgoing(
            &edit(Some((0, 0)), form_from_request(&imported.request)),
            &screen(&store),
        )
        .ok()
        .unwrap()
        .prepare(|_| Ok(SecretValue::new("valor-do-cofre")))
        .ok()
        .unwrap();
    let mut headers: Vec<_> = prepared
        .request
        .headers
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                String::from_utf8_lossy(value.as_bytes()).into_owned(),
            )
        })
        .collect();
    headers.sort();
    assert!(headers.contains(&("authorization".to_owned(), format!("Bearer {SECRET}"))));
    assert!(headers.contains(&("x-cofre".to_owned(), "valor-do-cofre".to_owned())));
}

#[test]
fn the_injected_vault_value_goes_into_the_command() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.auth = AuthType::Bearer;
    form.token = "myhttp-secret://keyring/chave".into();
    let copied = store
        .curl_outgoing(&edit(Some((0, 0)), form), &screen(&store))
        .expect("preparo")
        .copy(|reference| {
            assert_eq!(reference.to_string(), "myhttp-secret://keyring/chave");
            Ok(SecretValue::new("valor-injetado"))
        })
        .expect("cópia");
    assert!(
        copied
            .command
            .contains("authorization: Bearer valor-injetado"),
        "{}",
        copied.command
    );
}

#[test]
fn missing_variable_or_unavailable_vault_fails_with_the_reason() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.method = "POST".into();
    form.url = "https://exemplo.test/{{ausente}}".into();
    let error = copy_with(&store, edit(Some((0, 0)), form), &screen(&store), |_| {
        Ok(SecretValue::new("valor-do-cofre"))
    })
    .expect_err("variável ausente");
    assert!(error.contains("ausente"), "{error}");
    assert!(error.contains("Variável"), "{error}");
    assert!(!error.contains("valor-do-cofre"), "{error}");

    let mut form = form_at(&store, 0, 0);
    form.auth = AuthType::Bearer;
    form.token = "myhttp-secret://keyring/chave".into();
    let error = copy_with(&store, edit(Some((0, 0)), form), &screen(&store), |_| {
        Err(SecretError::VaultUnavailable {
            reason: "sem serviço de cofre".into(),
            action_hint: "desbloqueie".into(),
        })
    })
    .expect_err("cofre indisponível");
    assert!(error.contains("sem serviço de cofre"), "{error}");
    assert!(!error.contains(SECRET), "{error}");
}

#[test]
fn warnings_cover_only_bodies_that_stay_out_of_the_command() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.method = "POST".into();
    form.url = "https://exemplo.test".into();
    for kind in [BodyKind::FormData, BodyKind::Binary] {
        form.body_kind = kind;
        form.file_path = SECRET.into();
        let copied = copy(&store, form.clone());
        assert!(!copied.command.contains("--data-raw"), "{}", copied.command);
        assert!(!copied.command.contains(SECRET));
        let imported = import_curl(&copied.command).unwrap();
        assert_eq!(imported.request.method, "POST");
        assert!(imported.request.upload.is_none());
        if kind == BodyKind::FormData {
            assert!(has(&copied.warnings, "Multipart sem campos"));
        }
        assert_eq!(copied.warnings.len(), 1, "{:?}", copied.warnings);
        assert!(
            has(&copied.warnings, "ficou fora do comando"),
            "{:?}",
            copied.warnings
        );
        assert!(!has(&copied.warnings, "copiado"), "{:?}", copied.warnings);
    }
}

#[test]
fn graphql_is_copied_with_its_body_and_without_warnings() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.method = "POST".into();
    form.url = "https://exemplo.test".into();
    form.body_kind = BodyKind::GraphQl;
    form.graphql_query = "{ viewer { id } }".into();
    form.graphql_variables = "{\"nota\": \"a'b\"}".into();
    let copied = copy(&store, form);
    assert!(copied.command.contains("--data-raw"), "{}", copied.command);
    assert!(copied.command.contains("viewer"), "{}", copied.command);
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);
}

#[test]
fn multipart_salvo_entra_no_comando_sem_aviso() {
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
    let expected = request.upload.clone();
    let mut edit = edit(Some((0, 0)), form_from_request(&request));
    edit.base = Some(request);
    let copied = copy_with(&store, edit, &screen(&store), |_| {
        Ok(SecretValue::new("valor-do-cofre"))
    })
    .expect("cópia");
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);
    assert!(
        copied
            .command
            .contains(&format!("--form-string 'senha={SECRET}'"))
    );
    assert!(!format!("{copied:?}").contains(SECRET));
    assert_eq!(
        import_curl(&copied.command).unwrap().request.upload,
        expected
    );
}

#[test]
fn multipart_da_tela_resolve_variaveis_e_valida_o_arquivo() {
    let (dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.body_kind = BodyKind::FormData;
    let path = dir.0.join("d'água;,.png");
    form.multipart = vec![
        MultipartRow::text("item", "{{host}}"),
        MultipartRow::file("item", path.to_str().unwrap(), "", ""),
    ];
    let error = store
        .copy_curl(&edit(Some((0, 0)), form.clone()), &screen(&store))
        .unwrap_err();
    assert!(error.contains("Caminho ausente"), "{error}");
    fs::write(&path, SECRET).unwrap();
    let copied = copy(&store, form.clone());
    assert!(!copied.command.contains(SECRET));
    assert!(copied.warnings.is_empty());
    let imported = import_curl(&copied.command).unwrap();
    assert!(imported.warnings.is_empty());
    form.multipart[0].value = "exemplo.test".into();
    form.multipart[1].content_type = "application/octet-stream".into();
    assert_eq!(
        form_from_request(&imported.request).multipart,
        form.multipart
    );
}

#[test]
fn caminho_relativo_do_multipart_sai_relativo_com_aviso() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.body_kind = BodyKind::FormData;
    // `Cargo.toml` existe na pasta do pacote, de onde o `cargo test` roda.
    form.multipart = vec![MultipartRow::file("foto", "Cargo.toml", "", "")];
    let copied = copy(&store, form);
    assert!(copied.command.contains("Cargo.toml"), "{}", copied.command);
    assert_eq!(copied.warnings.len(), 1, "{:?}", copied.warnings);
    assert!(has(&copied.warnings, "relativo"), "{:?}", copied.warnings);
}

#[test]
fn arquivo_salvo_fica_fora_do_comando_com_aviso() {
    let (_dir, store) = plain();
    let mut request = store.workspace().collections[0].requests[0].clone();
    request.method = "PUT".into();
    request.body_type = BodyType::None;
    request.body.clear();
    request.upload = Some(Upload::File {
        path: format!("/tmp/{SECRET}.bin"),
    });
    let mut edit = edit(Some((0, 0)), form_from_request(&request));
    edit.base = Some(request);
    let copied = copy_with(&store, edit, &screen(&store), |_| {
        Ok(SecretValue::new("valor-do-cofre"))
    })
    .expect("cópia");
    assert_eq!(copied.warnings.len(), 1, "{:?}", copied.warnings);
    assert!(has(&copied.warnings, "ficou fora do comando"));
    assert!(!copied.command.contains(SECRET), "{}", copied.command);
    assert!(!copied.command.contains("--data-raw"), "{}", copied.command);
    let imported = import_curl(&copied.command).unwrap();
    assert_eq!(imported.request.method, "PUT");
    assert!(imported.request.upload.is_none());
}

#[test]
fn inherited_authentication_enters_the_command_or_blocks_the_copy() {
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][0]["folders"][0]["auth_type"] = "Bearer".into();
    value["collections"][0]["folders"][0]["auth_value"] = "{{cracha}}".into();
    value["environments"][0]["variables"]["cracha"] = "token-da-pasta".into();
    let request = &mut value["collections"][0]["requests"][0];
    request["url"] = "https://exemplo.test".into();
    request["headers"] = "".into();
    request["params"] = "".into();
    request["auth_type"] = "Herdar".into();
    write(&dir.file(), &value);
    let store = open(&dir.file());
    let copied = copy(&store, form_at(&store, 0, 0));
    assert!(copied.warnings.is_empty(), "{:?}", copied.warnings);
    assert!(
        copied
            .command
            .contains("authorization: Bearer token-da-pasta"),
        "{}",
        copied.command
    );
    assert!(!copied.command.contains("{{cracha}}"), "{}", copied.command);

    let dir = TempDir::new();
    let mut value = document();
    value["collections"][0]["folders"][0]["auth_type"] = "Bearer".into();
    value["collections"][0]["folders"][0]["auth_value"] = "{{ausente}}".into();
    let request = &mut value["collections"][0]["requests"][0];
    request["url"] = "https://exemplo.test".into();
    request["headers"] = "".into();
    request["params"] = "".into();
    request["auth_type"] = "Herdar".into();
    write(&dir.file(), &value);
    let store = open(&dir.file());
    let error = copy_with(
        &store,
        edit(Some((0, 0)), form_at(&store, 0, 0)),
        &screen(&store),
        |_| Ok(SecretValue::new("valor-do-cofre")),
    )
    .expect_err("credencial herdada ausente");
    assert!(error.contains("ausente"), "{error}");
}

#[test]
fn an_unreadable_scope_fails_without_a_command() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.auth = AuthType::Inherit;
    // Duas variáveis com o mesmo nome: o ambiente não pode ser lido.
    let mut bad = screen(&store);
    let environment = bad.environment.as_mut().expect("ambiente");
    let variable = environment.variables[0].clone();
    environment.variables.push(variable);
    let error = copy_with(&store, edit(Some((0, 0)), form), &bad, |_| {
        Ok(SecretValue::new("valor-do-cofre"))
    })
    .expect_err("ambiente inválido");
    assert!(error.contains("repetida"), "{error}");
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
    assert!(copied.command.contains("x-a"), "{}", copied.command);
    assert!(!copied.command.contains("ora"), "{}", copied.command);
    assert!(!copied.command.contains(SECRET), "{}", copied.command);
}

#[test]
fn what_the_form_cannot_represent_is_refused_without_a_command() {
    let (_dir, store) = plain();
    let mut form = form_at(&store, 0, 0);
    form.url = "file:///etc/passwd".into();
    form.params = Vec::new();
    let error = copy_with(&store, edit(Some((0, 0)), form), &screen(&store), |_| {
        Ok(SecretValue::new("valor-do-cofre"))
    })
    .expect_err("URL recusada");
    assert!(error.contains("HTTP ou HTTPS"), "{error}");
}
