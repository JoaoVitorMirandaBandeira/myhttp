use super::*;

#[test]
fn scripts_survive_the_window_saving_and_reopening() {
    let dir = TempDir::new();
    let mut document = document();
    document["collections"][0]["requests"][1]["script_before"] = json!("// antes");
    document["collections"][0]["requests"][1]["script_after"] = json!("// depois");
    write(&dir.file(), &document);
    let mut store = open(&dir.file());

    // A janela recebe os textos sem editá-los; salvar outro campo não os apaga.
    let mut form = form_at(&store, 0, 1);
    assert_eq!(form.script_before, "// antes");
    assert_eq!(form.script_after, "// depois");
    form.name = "Renomeada".into();
    store
        .save_request(Some((0, 1)), &form, Active::Keep)
        .unwrap();

    let reopened = open(&dir.file());
    let saved = &reopened.workspace().collections[0].requests[1];
    assert_eq!(saved.name, "Renomeada");
    assert_eq!(saved.script_before, "// antes");
    assert_eq!(saved.script_after, "// depois");
}

#[test]
fn scripts_survive_an_automatic_draft() {
    let dir = TempDir::new();
    let mut document = document();
    document["collections"][0]["requests"][1]["script_after"] = json!("// depois");
    write(&dir.file(), &document);
    let mut store = open(&dir.file());

    let mut form = form_at(&store, 0, 1);
    form.name = "Rascunho".into();
    store.store_drafts(&[edit(Some((0, 1)), form)]).unwrap();

    let reopened = open(&dir.file());
    let (recovered, _) = reopened.recover_drafts();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].request.name, "Rascunho");
    assert_eq!(recovered[0].request.script_after, "// depois");
    assert!(recovered[0].request.script_before.is_empty());
}

#[test]
fn changing_only_the_scripts_saves_them_and_clearing_one_removes_it() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());

    let mut form = form_at(&store, 0, 1);
    form.script_before = "// novo".into();
    form.script_after = "// depois".into();
    store
        .save_request(Some((0, 1)), &form, Active::Keep)
        .unwrap();
    let reopened = open(&dir.file());
    let saved = &reopened.workspace().collections[0].requests[1];
    assert_eq!(saved.script_before, "// novo");
    assert_eq!(saved.script_after, "// depois");

    let mut form = form_at(&store, 0, 1);
    form.script_after.clear();
    store
        .save_request(Some((0, 1)), &form, Active::Keep)
        .unwrap();
    let reopened = open(&dir.file());
    let saved = &reopened.workspace().collections[0].requests[1];
    assert_eq!(saved.script_before, "// novo");
    assert!(saved.script_after.is_empty());
}

#[test]
fn a_new_request_keeps_the_scripts_from_the_window() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());

    let mut form = form_from_request(&new_request());
    form.url = "http://localhost/novo".into();
    form.script_after = "// depois".into();
    let (collection, index) = store.save_request(None, &form, Active::Keep).unwrap();

    let reopened = open(&dir.file());
    let saved = &reopened.workspace().collections[collection].requests[index];
    assert_eq!(saved.script_after, "// depois");
    assert!(saved.script_before.is_empty());
}

#[test]
fn script_so_com_espacos_nao_conta_mas_o_texto_fica_salvo() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());

    let mut form = form_from_request(&new_request());
    form.url = "http://localhost/espacos".into();
    form.script_before = " \n\t ".into();
    assert!(!has_scripts(&form));
    let (collection, index) = store.save_request(None, &form, Active::Keep).unwrap();

    let reopened = open(&dir.file());
    let saved = &reopened.workspace().collections[collection].requests[index];
    assert_eq!(saved.script_before, " \n\t ");
    assert!(!has_scripts(&form_from_request(saved)));
}

#[test]
fn multiline_scripts_keep_indentation_accents_and_braces_through_draft_and_save() {
    // O texto vem do editor da aba: várias linhas, indentação de 4 espaços, acentos e `{{x}}`,
    // que no script não é referência de variável.
    let before = "// Olá, ação\nif (env.ativo) {\n    req.headers[\"X-Id\"] = \"{{id}}\";\n}";
    let after = "teste(\"ok\", res.status === 200);\n    console.log(res.text);\n";
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());

    let mut form = form_at(&store, 0, 1);
    form.script_before = before.into();
    form.script_after = after.into();
    store.store_drafts(&[edit(Some((0, 1)), form)]).unwrap();
    let reopened = open(&dir.file());
    let (recovered, _) = reopened.recover_drafts();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].request.script_before, before);
    assert_eq!(recovered[0].request.script_after, after);

    let mut form = form_at(&store, 0, 1);
    form.script_before = before.into();
    form.script_after = after.into();
    store
        .save_request(Some((0, 1)), &form, Active::Keep)
        .unwrap();
    let reopened = open(&dir.file());
    let saved = &reopened.workspace().collections[0].requests[1];
    assert_eq!(saved.script_before, before);
    assert_eq!(saved.script_after, after);
}

#[test]
fn a_draft_with_only_a_script_change_is_stored() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());

    let mut form = form_at(&store, 0, 1);
    form.script_before = "// só isto".into();
    let states = store.store_drafts(&[edit(Some((0, 1)), form)]).unwrap();
    assert_eq!(states, [DraftState::Stored]);

    let reopened = open(&dir.file());
    let (recovered, _) = reopened.recover_drafts();
    assert_eq!(recovered[0].request.script_before, "// só isto");
}
