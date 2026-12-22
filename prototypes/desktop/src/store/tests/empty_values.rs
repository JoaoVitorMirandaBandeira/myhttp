//! `a=` (com `=`, sem valor) e `flag` (sem `=`), ativos ou desativados: a URL, o arquivo e o
//! rascunho mantêm a diferença entre os dois.

use myhttp_core::import_curl;

use super::*;

/// Workspace de `document()` com a requisição `r2` como o teste pede.
fn with(change: impl FnOnce(&mut Request)) -> (TempDir, Store) {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let mut next = store.workspace().clone();
    let request = &mut next.collections[0].requests[0];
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

/// Grava a aba e reabre o arquivo.
fn save(dir: &TempDir, mut store: Store, edit: &Edit) -> Store {
    store.save_edit(edit, Active::Keep).unwrap();
    open(&dir.file())
}

/// Leva as linhas para a URL, como a janela faz ao mexer na tabela.
fn sync(form: &mut Form) {
    form.url = url_with_query(&form.url, &query_string(&form.params));
}

/// A query que a requisição enviaria.
fn sent_query(store: &Store, edit: &Edit) -> Option<String> {
    match store.prepare(edit, &Screen::default()) {
        Ok(sent) => sent.request.url.query().map(str::to_owned),
        Err(error) => panic!("{}", error.detail),
    }
}

fn off(key: &str, value: &str) -> Row {
    Row {
        enabled: false,
        ..Row::new(key, value)
    }
}

fn bare(key: &str) -> Row {
    Row {
        bare: true,
        ..Row::new(key, "")
    }
}

#[test]
fn the_query_keeps_the_equals_sign_of_each_active_row() {
    let rows = [
        Row::new("a", ""),
        bare("flag"),
        off("desligado", "1"),
        Row::new("", "sem nome"),
        Row::new("a", "1"),
    ];
    assert_eq!(query_string(&rows), "a=&flag&a=1");
}

#[test]
fn bulk_text_keeps_a_bare_name_only_while_its_value_is_empty() {
    let previous = [bare("a"), Row::new("a", "")];
    let mut next = [Row::new("a", ""), Row::new("a", "")];
    carry_bare(&previous, &mut next);
    assert_eq!(next.map(|row| row.bare), [true, false]);

    let mut next = [Row::new("a", "2"), Row::new("a", "")];
    carry_bare(&previous, &mut next);
    assert_eq!(next.map(|row| row.bare), [false, false]);

    let mut next = [Row::new("b", "")];
    carry_bare(&previous, &mut next);
    assert_eq!(next.map(|row| row.bare), [false]);
}

#[test]
fn bulk_text_keeps_a_bare_name_when_rows_are_inserted_or_removed_above_it() {
    let previous = [Row::new("x", "1"), bare("flag"), Row::new("b", "1")];

    let mut next = [
        Row::new("y", "1"),
        Row::new("x", "1"),
        Row::new("flag", ""),
        Row::new("b", "1"),
    ];
    carry_bare(&previous, &mut next);
    assert_eq!(next.map(|row| row.bare), [false, false, true, false]);

    let mut next = [Row::new("flag", ""), Row::new("b", "1")];
    carry_bare(&previous, &mut next);
    assert_eq!(next.map(|row| row.bare), [true, false]);
}

#[test]
fn bulk_text_keeps_a_bare_name_past_a_blank_row_of_the_table() {
    let previous = [Row::new("", ""), bare("flag"), Row::new("b", "1")];
    let mut next = [Row::new("flag", ""), Row::new("b", "1")];
    carry_bare(&previous, &mut next);
    assert_eq!(next.map(|row| row.bare), [true, false]);
}

#[test]
fn bulk_text_gives_the_equals_sign_to_the_right_one_of_a_repeated_name() {
    let previous = [Row::new("a", ""), bare("a")];
    let mut next = [Row::new("a", "0"), Row::new("a", ""), Row::new("a", "")];
    carry_bare(&previous, &mut next);
    assert_eq!(next.map(|row| row.bare), [false, false, true]);
}

#[test]
fn a_bare_name_that_gets_a_value_loses_its_bare_form_for_good() {
    let mut next = [Row::new("flag", "x")];
    carry_bare(&[bare("flag")], &mut next);
    assert_eq!(next.map(|row| row.bare), [false]);

    let mut next = [Row::new("flag", "")];
    carry_bare(&[Row::new("flag", "x")], &mut next);
    assert_eq!(next.map(|row| row.bare), [false]);
}

#[test]
fn editing_one_row_keeps_empty_values_and_repeated_names_in_the_url() {
    let (dir, store) = with(|request| request.url = "http://localhost/a?a=&a&a=1&b=1".into());
    let mut edit = tab(&store);
    assert_eq!(
        edit.form.params,
        [
            Row::new("a", ""),
            bare("a"),
            Row::new("a", "1"),
            Row::new("b", "1")
        ]
    );

    edit.form.params[3].value = "2".into();
    sync(&mut edit.form);
    assert_eq!(edit.form.url, "http://localhost/a?a=&a&a=1&b=2");
    assert_eq!(sent_query(&store, &edit).as_deref(), Some("a=&a&a=1&b=2"));

    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a?a=&a&a=1&b=2");
    assert_eq!(tab(&store).form.params, edit.form.params);
}

#[test]
fn a_parameter_saved_with_an_empty_value_keeps_its_equals_sign() {
    let (dir, store) = with(|request| request.params = "a=\nb=1".into());
    let edit = tab(&store);
    assert_eq!(edit.form.url, "http://localhost/a?a=&b=1");
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).params, "a=\nb=1");

    let mut edit = tab(&store);
    edit.form.params[1].value = "2".into();
    sync(&mut edit.form);
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a?a=&b=2");
    assert_eq!(
        tab(&store).form.params,
        [Row::new("a", ""), Row::new("b", "2")]
    );
}

#[test]
fn disabled_empty_value_and_bare_name_survive_saving_reopening_and_reactivating() {
    let (dir, store) = with(|request| request.params = "pagina=1\n# a=\n# flag".into());
    let mut edit = tab(&store);
    assert_eq!(
        edit.form.params,
        [
            Row::new("pagina", "1"),
            off("a", ""),
            Row {
                enabled: false,
                ..bare("flag")
            },
        ]
    );

    edit.form.params[0].value = "2".into();
    sync(&mut edit.form);
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a?pagina=2");
    assert_eq!(saved(&store).params, "# a=\n# flag");
    assert_eq!(tab(&store).form.params, edit.form.params);

    let mut edit = tab(&store);
    edit.form.params[2].enabled = true;
    sync(&mut edit.form);
    assert_eq!(sent_query(&store, &edit).as_deref(), Some("pagina=2&flag"));
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a?pagina=2&flag");
    assert_eq!(saved(&store).params, "# a=");
}

#[test]
fn a_draft_keeps_empty_values_and_disabled_bare_names() {
    let (dir, mut store) = with(|request| {
        request.url = "http://localhost/a?a=&flag".into();
        request.params = "# b=\n# flag".into();
    });
    let mut edit = tab(&store);
    assert_eq!(edit.form.url, "http://localhost/a?a=&flag");
    edit.form.params[2].value = "2".into();

    let states = store.store_drafts(std::slice::from_ref(&edit)).unwrap();
    assert_eq!(states, [DraftState::Stored]);
    let recovered = open(&dir.file()).recover_drafts().0;
    assert_eq!(recovered[0].request.url, "http://localhost/a?a=&flag");
    assert_eq!(recovered[0].request.params, "# b=2\n# flag");
    assert_eq!(
        form_from_request(&recovered[0].request).params,
        edit.form.params
    );
}

#[test]
fn a_bare_name_after_a_variable_stays_in_the_url() {
    let (dir, store) = with(|request| {
        request.params = "q={{v}}".into();
        request.variables.insert("v".into(), "2".into());
    });
    let mut edit = tab(&store);
    assert_eq!(edit.form.url, "http://localhost/a?q={{v}}");
    edit.form.params.push(bare("flag"));
    sync(&mut edit.form);
    assert_eq!(edit.form.url, "http://localhost/a?q={{v}}&flag");

    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a?flag");
    assert_eq!(saved(&store).params, "q={{v}}");
    assert_eq!(
        sent_query(&store, &tab(&store)).as_deref(),
        Some("flag&q=2")
    );
}

#[test]
fn a_typed_value_gives_a_bare_name_its_equals_sign_and_emptying_it_keeps_the_sign() {
    let (dir, store) = with(|request| request.url = "http://localhost/a?flag".into());
    let mut edit = tab(&store);
    edit.form.params[0] = Row::new("flag", "x");
    sync(&mut edit.form);
    assert_eq!(edit.form.url, "http://localhost/a?flag=x");

    edit.form.params[0] = Row::new("flag", "");
    edit.form.params.push(Row::new("nome", ""));
    sync(&mut edit.form);
    assert_eq!(edit.form.url, "http://localhost/a?flag=&nome=");
    let store = save(&dir, store, &edit);
    assert_eq!(saved(&store).url, "http://localhost/a?flag=&nome=");
}

#[test]
fn a_pasted_curl_keeps_empty_values_and_bare_names() {
    let imported = import_curl("curl 'http://localhost/a?a=&a&flag&b=1'").expect("curl");
    let form = form_from_request(&imported.request);
    assert_eq!(form.url, "http://localhost/a?a=&a&flag&b=1");
    assert_eq!(
        form.params,
        [
            Row::new("a", ""),
            bare("a"),
            bare("flag"),
            Row::new("b", "1"),
        ]
    );

    let imported = import_curl("curl -G 'http://localhost/a' -d 'flag&a='").expect("curl");
    let form = form_from_request(&imported.request);
    assert_eq!(form.url, "http://localhost/a?flag&a=");
    assert_eq!(form.params, [bare("flag"), Row::new("a", "")]);
}
