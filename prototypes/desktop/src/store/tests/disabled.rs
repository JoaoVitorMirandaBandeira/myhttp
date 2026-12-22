//! Linhas desativadas, `# nome=valor`: aparecem na tabela, são gravadas e não são enviadas.

use myhttp_core::PreparedRequest;

use super::*;

/// Workspace de `document()` com `r2` alterada.
fn with(change: impl FnOnce(&mut Request)) -> (TempDir, Store) {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let mut next = store.workspace().clone();
    let request = &mut next.collections[0].requests[0];
    request.method = "POST".into();
    request.url = "http://localhost/a".into();
    request.headers = String::new();
    request.params = String::new();
    request.body = String::new();
    change(request);
    store.write(next).unwrap();
    (dir, store)
}

fn tab(store: &Store) -> Edit {
    edit(Some((0, 0)), form_at(store, 0, 0))
}

fn saved(store: &Store) -> &Request {
    &store.workspace().collections[0].requests[0]
}

/// Leva as linhas ativas para a URL, como a janela faz ao mexer na tabela.
fn sync_url(form: &mut Form) {
    let query = form
        .params
        .iter()
        .filter(|row| row.enabled)
        .map(|row| format!("{}={}", row.key, row.value))
        .collect::<Vec<_>>()
        .join("&");
    form.url = url_with_query(&form.url, &query);
}

fn send(store: &Store, edit: &Edit) -> PreparedRequest {
    match store.prepare(edit, &Screen::default()) {
        Ok(sent) => sent.request,
        Err(error) => panic!("{}", error.detail),
    }
}

/// Grava a aba e reabre o arquivo.
fn save(dir: &TempDir, mut store: Store, edit: &Edit) -> Store {
    store.save_edit(edit, Active::Keep).unwrap();
    open(&dir.file())
}

fn off(key: &str, value: &str) -> Row {
    Row {
        enabled: false,
        ..Row::new(key, value)
    }
}

#[test]
fn editing_a_parameter_does_not_activate_a_disabled_one() {
    let (dir, store) = with(|request| request.params = "pagina=1\n# chave=SEGREDO".into());
    let mut edit = tab(&store);
    assert_eq!(edit.form.url, "http://localhost/a?pagina=1");
    assert_eq!(
        edit.form.params,
        [Row::new("pagina", "1"), off("chave", "SEGREDO")]
    );

    edit.form.params[0].value = "2".into();
    sync_url(&mut edit.form);
    assert_eq!(send(&store, &edit).url.query(), Some("pagina=2"));

    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a?pagina=2");
    assert_eq!(saved(&store).params, "# chave=SEGREDO");
    assert_eq!(query_of(store.workspace(), "r2"), "pagina=2");
    assert_eq!(tab(&store).form.params, edit.form.params);
}

#[test]
fn editing_a_header_does_not_activate_a_disabled_one() {
    let (dir, store) = with(|request| request.headers = "X-Pagina: 1\n# X-Chave: SEGREDO".into());
    let mut edit = tab(&store);
    assert_eq!(
        edit.form.headers,
        [Row::new("X-Pagina", "1"), off("X-Chave", "SEGREDO")]
    );

    edit.form.headers[0].value = "2".into();
    let sent = send(&store, &edit);
    assert_eq!(sent.headers.len(), 1);
    assert_eq!(sent.headers[0].0, "x-pagina");

    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).headers, "X-Pagina: 2\n# X-Chave: SEGREDO");
    assert_eq!(tab(&store).form.headers, edit.form.headers);
}

#[test]
fn editing_a_form_field_does_not_activate_a_disabled_one() {
    let (dir, store) = with(|request| {
        request.body_type = BodyType::Form;
        request.body = "pagina=1\n# chave=SEGREDO".into();
    });
    let mut edit = tab(&store);
    assert_eq!(
        edit.form.urlencoded,
        [Row::new("pagina", "1"), off("chave", "SEGREDO")]
    );

    edit.form.urlencoded[0].value = "2".into();
    assert_eq!(send(&store, &edit).body.as_deref(), Some(&b"pagina=2"[..]));

    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).body, "pagina=2\n# chave=SEGREDO");
    assert_eq!(tab(&store).form.urlencoded, edit.form.urlencoded);
}

#[test]
fn unchecking_a_row_allows_saving_and_sending() {
    let (dir, store) = with(|request| {
        request.params = "a=1\nb=2".into();
        request.headers = "X-A: 1\nX-B: 2".into();
        request.body_type = BodyType::Form;
        request.body = "c=1\nd=2".into();
    });
    let mut edit = tab(&store);
    edit.form.params[1].enabled = false;
    edit.form.headers[1].enabled = false;
    edit.form.urlencoded[1].enabled = false;
    sync_url(&mut edit.form);
    let sent = send(&store, &edit);
    assert_eq!(sent.url.query(), Some("a=1"));
    assert!(sent.headers.iter().all(|(name, _)| name != "x-b"));
    assert_eq!(sent.body.as_deref(), Some(&b"c=1"[..]));

    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a?a=1");
    assert_eq!(saved(&store).params, "# b=2");
    assert_eq!(saved(&store).headers, "X-A: 1\n# X-B: 2");
    assert_eq!(saved(&store).body, "c=1\n# d=2");

    let mut edit = tab(&store);
    edit.form.params[1].enabled = true;
    sync_url(&mut edit.form);
    assert_eq!(send(&store, &edit).url.query(), Some("a=1&b=2"));
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).params, "");
}

#[test]
fn changing_only_disabled_parameters_is_saved_without_moving_the_active_ones() {
    let (dir, store) = with(|request| request.params = "pagina=1\n# chave=SEGREDO".into());
    let mut edit = tab(&store);
    edit.form.params[1].value = "OUTRO".into();
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a");
    assert_eq!(saved(&store).params, "pagina=1\n# chave=OUTRO");

    let mut edit = tab(&store);
    edit.form.params.push(off("nova", "3"));
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).params, "pagina=1\n# chave=OUTRO\n# nova=3");

    let mut edit = tab(&store);
    edit.form.params.truncate(1);
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a");
    assert_eq!(saved(&store).params, "pagina=1");
}

#[test]
fn a_disabled_parameter_is_stored_decoded_like_the_active_ones() {
    let (dir, store) = with(|request| request.params = "pagina=1\n# q= a&b c+d%".into());
    let mut edit = tab(&store);
    assert_eq!(edit.form.params[1], off("q", "%20a%26b%20c%2Bd%25"));

    edit.form.params[0].value = "2".into();
    sync_url(&mut edit.form);
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).params, "# q= a&b c+d%");

    let mut edit = tab(&store);
    edit.form.params[1].enabled = true;
    sync_url(&mut edit.form);
    assert_eq!(
        send(&store, &edit).url.query(),
        Some("pagina=2&q=%20a%26b%20c%2Bd%25")
    );
}

#[test]
fn a_reactivated_parameter_with_a_variable_is_encoded_after_resolution() {
    let (dir, store) = with(|request| {
        request.params = "# q={{valor}}".into();
        request.variables.insert("valor".into(), "a&b".into());
    });
    let mut edit = tab(&store);
    edit.form.params[0].enabled = true;
    sync_url(&mut edit.form);
    assert_eq!(send(&store, &edit).url.query(), Some("q=a%26b"));
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).params, "q={{valor}}");
}

#[test]
fn descriptions_follow_their_rows_when_disabled_ones_are_in_the_middle() {
    let (dir, store) = with(|request| request.params = "a=1\nb=2\nc=3".into());
    let mut edit = tab(&store);
    for row in &mut edit.form.params {
        row.description = format!("sobre {}", row.key);
    }
    edit.form.params[1].enabled = false;
    sync_url(&mut edit.form);
    let store = save(&dir, store, &edit);
    let reopened = tab(&store).form.params;
    assert_eq!(reopened.len(), 3);
    for row in &reopened {
        assert_eq!(row.description, format!("sobre {}", row.key));
    }
    // A tela ainda tem a desativada no meio: gravar de novo não muda nada.
    assert!(apply_form(saved(&store), &edit.form).unwrap() == *saved(&store));
}

#[test]
fn spaces_of_a_value_typed_in_the_table_are_sent_and_saved() {
    for (value, encoded) in [("x ", "a=x%20"), ("  x", "a=%20%20x"), ("  ", "a=%20%20")] {
        let (dir, store) = with(|_| {});
        let mut edit = tab(&store);
        edit.form.params = vec![Row {
            from_table: true,
            ..Row::new("a", value)
        }];
        sync_url(&mut edit.form);
        assert_eq!(send(&store, &edit).url.query(), Some(encoded), "{value:?}");
        let store = save(&dir, store, &edit);
        assert_eq!(saved(&store).url, format!("http://localhost/a?{encoded}"));
    }
}

#[test]
fn variables_of_disabled_rows_are_not_resolved() {
    let (_dir, store) = with(|request| {
        request.params = "# p={{sumiu}}".into();
        request.headers = "# X-A: {{sumiu}}".into();
        request.body_type = BodyType::Form;
        request.body = "# c={{sumiu}}".into();
    });
    let edit = tab(&store);
    let inspected = store.inspect(&edit, &Screen::default()).unwrap();
    assert!(inspected.errors.is_empty(), "{:?}", inspected.errors);
    assert!(inspected.variables.is_empty());
    let sent = send(&store, &edit);
    assert_eq!(sent.url.query(), None);
    assert_eq!(sent.body.as_deref(), Some(&b""[..]));
}

#[test]
fn a_draft_keeps_a_saved_credential_that_was_disabled_and_redacts_a_new_one() {
    let (dir, mut store) = with(|request| request.headers = "Authorization: Bearer literal".into());
    let mut edit = tab(&store);
    edit.form.headers[0].enabled = false;
    let states = store.store_drafts(std::slice::from_ref(&edit)).unwrap();
    assert_eq!(states, [DraftState::Stored]);
    let recovered = open(&dir.file()).recover_drafts().0;
    assert_eq!(
        recovered[0].request.headers,
        "# Authorization: Bearer literal"
    );

    edit.form.headers[0].value = "Bearer novo".into();
    let states = store.store_drafts(std::slice::from_ref(&edit)).unwrap();
    assert!(matches!(states[0], DraftState::Redacted(_)), "{states:?}");
    let recovered = open(&dir.file()).recover_drafts().0;
    assert_eq!(recovered[0].request.headers, "# Authorization:");
}
