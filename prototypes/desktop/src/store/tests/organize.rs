//! Organização da árvore e rascunhos.

use super::*;

fn collection(id: &str) -> NodeRef {
    NodeRef::Collection(id.into())
}

fn folder(collection: &str, path: &str) -> NodeRef {
    NodeRef::Folder {
        collection: collection.into(),
        path: path.into(),
    }
}

fn request(id: &str) -> NodeRef {
    NodeRef::Request(id.into())
}

fn move_request(id: &str, collection: &str, folder: &str, before: Option<&str>) -> Change {
    Change::Move {
        node: request(id),
        collection: collection.into(),
        folder: folder.into(),
        before: before.map(str::to_owned),
    }
}

fn request_ids(store: &Store, collection: usize) -> Vec<&str> {
    store.workspace().collections[collection]
        .requests
        .iter()
        .map(|request| request.id.as_str())
        .collect()
}

fn folder_names(node: &Node) -> Vec<&str> {
    node.folders
        .iter()
        .map(|folder| folder.name.as_str())
        .collect()
}

/// Uma coleção com pastas declaradas e requisições nos caminhos dados.
fn workspace_with(declared: &[&str], folders: &[&str]) -> (TempDir, Store) {
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][0]["folders"] = declared
        .iter()
        .enumerate()
        .map(|(index, path)| json!({ "id": format!("f{index}"), "path": path }))
        .collect();
    value["collections"][0]["requests"] = folders
        .iter()
        .enumerate()
        .map(|(index, folder)| request_json(&format!("r{index}"), folder))
        .collect();
    write(&dir.file(), &value);
    let store = open(&dir.file());
    (dir, store)
}

fn opened() -> (TempDir, Store) {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let store = open(&dir.file());
    (dir, store)
}

/// A edição de uma requisição salva com um cabeçalho e uma URL novos.
fn changed(store: &Store, slot: (usize, usize)) -> Edit {
    let mut form = form_at(store, slot.0, slot.1);
    form.url = "http://localhost/editada".into();
    form.params = Vec::new();
    form.headers = vec![Row::new("X-Rascunho", "sim")];
    edit(Some(slot), form)
}

#[test]
fn moving_and_deleting_tell_where_each_open_request_went() {
    let (dir, mut store) = opened();
    let moved = store
        .change(&Change::Move {
            node: request("r2"),
            collection: "c2".into(),
            folder: String::new(),
            before: None,
        })
        .unwrap();
    assert_eq!(moved.slot((0, 0)), Some((1, 0)));
    assert_eq!(moved.slot((0, 1)), Some((0, 0)));
    // A pasta esvaziada continua.
    assert_eq!(folder_names(&store.tree()[0]), ["Contas"]);

    assert_eq!(store.removal_count(&collection("c1")), Ok(1));
    let deleted = store.change(&Change::Delete(collection("c1"))).unwrap();
    assert_eq!(deleted.slot((0, 0)), None);
    assert_eq!(deleted.slot((1, 0)), Some((0, 0)));
    let reopened = open(&dir.file());
    assert_eq!(request_ids(&reopened, 0), ["r2"]);
    assert_eq!(reopened.workspace().collections.len(), 1);
}

#[test]
fn a_pending_edit_follows_its_request_through_a_structure_change() {
    let changes = [
        Change::Delete(request("r2")),
        Change::Move {
            node: request("r2"),
            collection: "c2".into(),
            folder: String::new(),
            before: None,
        },
    ];
    for change in changes {
        let (dir, mut store) = opened();
        let original = store.workspace().collections[0].requests[1].clone();
        let mut tab = changed(&store, (0, 1));
        store.store_drafts(std::slice::from_ref(&tab)).unwrap();

        let outcome = store.change(&change).unwrap();
        // A mudança de estrutura não grava a edição junto nem a perde.
        assert!(store.workspace().collections[0].requests == [original]);
        assert_eq!(store.recover_drafts().0.len(), 1);

        tab.slot = outcome.slot((0, 1));
        let others: Vec<_> = store.workspace().collections[1].requests.clone();
        store.save_edit(&tab, Active::Keep).unwrap();
        let reopened = open(&dir.file());
        assert_eq!(request_ids(&reopened, 0), ["r1"]);
        assert_eq!(form_at(&reopened, 0, 0), tab.form);
        assert!(reopened.workspace().collections[1].requests == others);
        assert!(reopened.recover_drafts().0.is_empty());
    }
}

#[test]
fn a_repeated_draft_id_blocks_only_its_own_tab() {
    let dir = TempDir::new();
    let mut value = document();
    let repeated = json!({ "id": "d1", "request": request_json("sumida", "") });
    value["drafts"] = json!([repeated.clone(), repeated]);
    write(&dir.file(), &value);
    let mut store = open(&dir.file());
    let mut other = changed(&store, (0, 0));
    other.draft_id = "d2".into();
    let states = store
        .store_drafts(&[changed(&store, (0, 1)), other])
        .unwrap();
    assert!(matches!(states[0], DraftState::Blocked(_)), "{states:?}");
    assert_eq!(states[1], DraftState::Stored);
}

#[test]
fn organizing_keeps_ids_order_and_unknown_fields() {
    let (dir, mut store) = opened();
    store
        .change(&Change::Shift(collection("c2"), Direction::Up))
        .unwrap();
    store
        .change(&Change::Rename(collection("c1"), "Outra".into()))
        .unwrap();
    store
        .change(&Change::Rename(folder("c1", "Contas"), "Clientes".into()))
        .unwrap();
    store
        .change(&Change::Rename(request("r2"), "Nova".into()))
        .unwrap();
    let copy = store.change(&Change::Duplicate(request("r2"))).unwrap();
    let Some(NodeRef::Request(copy)) = copy.created else {
        panic!("duplicar devolve a cópia");
    };

    let reopened = open(&dir.file());
    let collections = &reopened.workspace().collections;
    assert_eq!(collections[0].id, "c2");
    assert_eq!(collections[1].id, "c1");
    assert_eq!(collections[1].name, "Outra");
    assert_eq!(collections[1].extra["cor"], "azul");
    assert_eq!(collections[1].folders[0].id, "f1");
    assert_eq!(collections[1].folders[0].path, "Clientes");
    assert_eq!(request_ids(&reopened, 1), ["r2", copy.as_str(), "r1"]);
    assert_eq!(collections[1].requests[0].folder, "Clientes");
    assert_eq!(collections[1].requests[0].name, "Nova");
    assert_eq!(reopened.workspace().extra["futuro"], json!([1, 2]));
}

#[test]
fn new_items_are_written_at_once() {
    let (dir, mut store) = opened();
    let new_collection = store
        .change(&Change::NewCollection {
            name: "Terceira".into(),
        })
        .unwrap();
    let new_folder = store
        .change(&Change::NewFolder {
            collection: "c1".into(),
            parent: "Contas".into(),
            name: "Filha".into(),
        })
        .unwrap();
    assert_eq!(new_folder.created, Some(folder("c1", "Contas / Filha")));
    let new_request = store
        .change(&Change::NewRequest {
            collection: Some("c1".into()),
            folder: "Contas / Filha".into(),
        })
        .unwrap();
    let reopened = open(&dir.file());
    let Some(NodeRef::Collection(id)) = new_collection.created else {
        panic!("coleção criada");
    };
    assert_eq!(reopened.workspace().collections[2].id, id);
    let Some(NodeRef::Request(id)) = new_request.created else {
        panic!("requisição criada");
    };
    assert_eq!(request_ids(&reopened, 0), ["r2", "r1", id.as_str()]);

    for name in ["", "A / B", "Filha"] {
        let change = Change::NewFolder {
            collection: "c1".into(),
            parent: "Contas".into(),
            name: name.into(),
        };
        assert!(store.change(&change).is_err(), "{name:?}");
    }
}

#[test]
fn a_folder_moves_with_everything_inside_it() {
    let (dir, mut store) = workspace_with(&["A", "A / B", "C"], &["A / B", "C"]);
    assert_eq!(folder_names(&store.tree()[0]), ["A", "C"]);
    store
        .change(&Change::Shift(folder("c1", "A"), Direction::Down))
        .unwrap();
    assert_eq!(folder_names(&store.tree()[0]), ["C", "A"]);
    store
        .change(&Change::Shift(folder("c1", "A"), Direction::Up))
        .unwrap();
    let reopened = open(&dir.file());
    assert_eq!(folder_names(&reopened.tree()[0]), ["A", "C"]);
    assert_eq!(folder_names(&reopened.tree()[0].folders[0]), ["B"]);
    assert_eq!(request_ids(&reopened, 0), ["r0", "r1"]);
}

#[test]
fn folders_that_exist_only_in_requests_keep_their_order() {
    let (_dir, mut store) = workspace_with(&[], &["A", "B", "C"]);
    store
        .change(&Change::Rename(folder("c1", "B"), "Meio".into()))
        .unwrap();
    assert_eq!(folder_names(&store.tree()[0]), ["A", "Meio", "C"]);
    store
        .change(&Change::Shift(folder("c1", "C"), Direction::Up))
        .unwrap();
    assert_eq!(folder_names(&store.tree()[0]), ["A", "C", "Meio"]);
    store.change(&Change::Delete(request("r0"))).unwrap();
    assert_eq!(folder_names(&store.tree()[0]), ["A", "C", "Meio"]);
}

#[test]
fn a_missing_ancestor_folder_can_be_renamed_duplicated_and_deleted() {
    let (dir, mut store) = workspace_with(&["A / B / C", "D"], &[]);
    store
        .change(&Change::Rename(folder("c1", "A"), "Z".into()))
        .unwrap();
    let reopened = open(&dir.file());
    assert_eq!(folder_names(&reopened.tree()[0]), ["Z", "D"]);
    assert_eq!(folder_names(&reopened.tree()[0].folders[0]), ["B"]);
    assert_eq!(
        folder_names(&reopened.tree()[0].folders[0].folders[0]),
        ["C"]
    );

    let (_dir, mut store) = workspace_with(&["A / B", "D"], &[]);
    let copy = store.change(&Change::Duplicate(folder("c1", "A"))).unwrap();
    let Some(NodeRef::Folder { path, .. }) = copy.created else {
        panic!("duplicar devolve a cópia");
    };
    let root = &store.tree()[0];
    assert_eq!(folder_names(root), ["A", path.as_str(), "D"]);
    assert_eq!(folder_names(&root.folders[1]), ["B"]);

    let (_dir, mut store) = workspace_with(&["A / B", "D"], &[]);
    assert_eq!(store.removal_count(&folder("c1", "A")), Ok(0));
    store.change(&Change::Delete(folder("c1", "A"))).unwrap();
    assert_eq!(folder_names(&store.tree()[0]), ["D"]);
}

#[test]
fn a_missing_ancestor_is_declared_once_and_only_as_written() {
    // Duas filhas e uma requisição citam a mesma ancestral.
    let (_dir, mut store) = workspace_with(&["A / B", "A / D"], &["A"]);
    store
        .change(&Change::Rename(folder("c1", "A"), "Z".into()))
        .unwrap();
    assert_eq!(folder_names(&store.tree()[0]), ["Z"]);
    assert_eq!(folder_names(&store.tree()[0].folders[0]), ["B", "D"]);
    assert_eq!(store.workspace().collections[0].folders.len(), 3);

    // Declarar "A " a gravaria como "A", que já existe.
    let (_dir, mut store) = workspace_with(&["A  / B", "A"], &[]);
    store
        .change(&Change::Rename(folder("c1", "A"), "Z".into()))
        .unwrap();
    assert_eq!(store.workspace().collections[0].folders.len(), 2);
}

#[test]
fn requests_move_only_among_the_ones_in_the_same_folder() {
    let (_dir, mut store) = workspace_with(&[], &["P", "", "P", ""]);
    store
        .change(&Change::Shift(request("r2"), Direction::Up))
        .unwrap();
    assert_eq!(request_ids(&store, 0), ["r2", "r0", "r1", "r3"]);
    store
        .change(&Change::Shift(request("r1"), Direction::Down))
        .unwrap();
    assert_eq!(request_ids(&store, 0), ["r2", "r0", "r3", "r1"]);
    // Nas pontas nada muda.
    store
        .change(&Change::Shift(request("r1"), Direction::Down))
        .unwrap();
    assert_eq!(request_ids(&store, 0), ["r2", "r0", "r3", "r1"]);
}

#[test]
fn reordena_para_cima_e_para_baixo_com_irmas_intercaladas() {
    let (dir, mut store) = workspace_with(&[], &["A", "B", "A", "B", "A", "A"]);
    store
        .change(&move_request("r5", "c1", "A", Some("r2")))
        .unwrap();
    assert_eq!(request_ids(&store, 0), ["r0", "r1", "r5", "r2", "r3", "r4"]);
    store
        .change(&move_request("r0", "c1", "A", Some("r4")))
        .unwrap();
    let reopened = open(&dir.file());
    assert_eq!(
        request_ids(&reopened, 0),
        ["r1", "r5", "r2", "r3", "r0", "r4"]
    );
    assert_eq!(reopened.tree()[0].folders[0].requests, [1, 2, 4, 5]);

    store.change(&move_request("r5", "c1", "A", None)).unwrap();
    assert_eq!(request_ids(&store, 0), ["r1", "r2", "r3", "r0", "r4", "r5"]);
}

#[test]
fn move_para_o_meio_de_outra_pasta_e_para_o_fim_de_pasta_vazia() {
    let (dir, mut store) = workspace_with(&["Vazia"], &["A", "B", "B"]);
    store
        .change(&move_request("r0", "c1", "B", Some("r2")))
        .unwrap();
    assert_eq!(request_ids(&store, 0), ["r1", "r0", "r2"]);
    assert_eq!(store.workspace().collections[0].requests[1].folder, "B");
    store
        .change(&move_request("r0", "c1", "Vazia", None))
        .unwrap();
    let reopened = open(&dir.file());
    assert_eq!(request_ids(&reopened, 0), ["r1", "r2", "r0"]);
    assert_eq!(reopened.tree()[0].folders[0].requests, [2]);
}

#[test]
fn aba_editada_acompanha_requisicao_inserida_em_outra_colecao() {
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][1]["requests"] = json!([request_json("r3", ""), request_json("r4", "")]);
    write(&dir.file(), &value);
    let mut store = open(&dir.file());
    let mut tab = changed(&store, (0, 0));
    store.store_drafts(std::slice::from_ref(&tab)).unwrap();

    let outcome = store
        .change(&move_request("r2", "c2", "", Some("r4")))
        .unwrap();
    tab.slot = outcome.slot((0, 0));
    assert_eq!(tab.slot, Some((1, 1)));
    assert_eq!(outcome.slot((1, 1)), Some((1, 2)));
    let reopened = open(&dir.file());
    assert_eq!(request_ids(&reopened, 1), ["r3", "r2", "r4"]);
    assert_eq!(reopened.recover_drafts().0[0].slot, tab.slot);
    assert_ne!(form_at(&reopened, 1, 1).url, tab.form.url);

    store.save_edit(&tab, Active::Keep).unwrap();
    let reopened = open(&dir.file());
    assert_eq!(form_at(&reopened, 1, 1), tab.form);
    assert_eq!(reopened.workspace().collections[1].requests[1].folder, "");
}

#[test]
fn soltar_no_proprio_lugar_nao_declara_pastas_nem_grava() {
    let (dir, mut store) = workspace_with(&[], &["A", "B", "A", "B"]);
    // Uma tentativa de gravação falharia por conflito com a edição externa.
    write(&dir.file(), &document());
    for (id, before) in [("r0", Some("r0")), ("r0", Some("r2")), ("r2", None)] {
        let outcome = store.change(&move_request(id, "c1", "A", before)).unwrap();
        assert!(!outcome.changed);
        assert_eq!(outcome.slot((0, 2)), Some((0, 2)));
    }
    assert!(store.workspace().collections[0].folders.is_empty());
    assert_eq!(request_ids(&store, 0), ["r0", "r1", "r2", "r3"]);
    assert_eq!(request_ids(&open(&dir.file()), 0), ["r2", "r1"]);
}

#[test]
fn trecho_vazio_no_arquivo_e_a_pasta_que_a_arvore_mostra() {
    // `"A / "` foi escrito à mão: a árvore põe as três requisições em `A`.
    let (dir, mut store) = workspace_with(&[], &["A / ", "A", "A / "]);
    assert_eq!(folder_names(&store.tree()[0]), ["A"]);
    // Mover para `A` não oferece `A` para quem já está nela.
    assert!(
        !store
            .destinations(&request("r0"))
            .iter()
            .any(|destination| destination.folder == "A")
    );

    // Soltar r0 sobre si mesma ou logo antes da irmã seguinte não reescreve o `"A / "` do arquivo.
    for before in ["r0", "r1"] {
        let outcome = store
            .change(&move_request("r0", "c1", "A", Some(before)))
            .unwrap();
        assert!(!outcome.changed, "{before}");
    }

    // Soltar r2 antes de r0 move só r2, e ela passa a `A`; r0 continua como estava no arquivo.
    let outcome = store
        .change(&move_request("r2", "c1", "A", Some("r0")))
        .unwrap();
    assert!(outcome.changed);
    assert_eq!(request_ids(&store, 0), ["r2", "r0", "r1"]);
    let saved = |store: &Store| -> Vec<String> {
        store.workspace().collections[0]
            .requests
            .iter()
            .map(|request| request.folder.clone())
            .collect()
    };
    assert_eq!(saved(&store), ["A", "A / ", "A"]);
    assert_eq!(saved(&open(&dir.file())), ["A", "A / ", "A"]);

    // Soltar r2 de novo antes de r0, onde ela já está, não grava nada.
    let outcome = store
        .change(&move_request("r2", "c1", "A", Some("r0")))
        .unwrap();
    assert!(!outcome.changed);

    // Espaços extras continuam recusados, como antes.
    assert!(store.change(&move_request("r1", "c1", " A", None)).is_err());
}

#[test]
fn recusa_referencia_ausente_ou_de_outra_pasta() {
    let (dir, mut store) = workspace_with(&[], &["A", "B", "A"]);
    let bytes = fs::read(dir.file()).unwrap();
    for before in ["ausente", "r1"] {
        assert!(
            store
                .change(&move_request("r2", "c1", "A", Some(before)))
                .is_err()
        );
    }
    assert_eq!(fs::read(dir.file()).unwrap(), bytes);
}

#[test]
fn a_folder_goes_to_another_collection_and_cannot_enter_itself() {
    let (_dir, mut store) = workspace_with(&["A", "A / B", "C"], &["A / B"]);
    let labels: Vec<_> = store
        .destinations(&folder("c1", "A"))
        .into_iter()
        .map(|destination| destination.label)
        .collect();
    assert_eq!(labels, ["Primeira / C", "Segunda"]);

    let outcome = store
        .change(&Change::Move {
            node: folder("c1", "A"),
            collection: "c2".into(),
            folder: String::new(),
            before: None,
        })
        .unwrap();
    assert_eq!(outcome.slot((0, 0)), Some((1, 0)));
    assert_eq!(
        outcome.moved,
        Some(MovedFolder {
            from: ("c1".into(), "A".into()),
            to: ("c2".into(), "A".into()),
        })
    );
    assert_eq!(store.workspace().collections[1].requests[0].folder, "A / B");
}

#[test]
fn repeated_ids_stop_the_change_without_touching_the_file() {
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][1]["requests"] = json!([request_json("r2", "")]);
    write(&dir.file(), &value);
    let bytes = fs::read(dir.file()).unwrap();
    let mut store = open(&dir.file());

    for change in [
        Change::Rename(request("r2"), "Outro".into()),
        Change::Delete(request("r2")),
        Change::Delete(collection("c2")),
        Change::Shift(collection("c2"), Direction::Up),
    ] {
        let error = store.change(&change).unwrap_err();
        assert!(error.contains("ID repetido"), "{error}");
    }
    assert!(store.removal_count(&request("r2")).is_err());
    let states = store.store_drafts(&[changed(&store, (1, 0))]).unwrap();
    assert!(matches!(states[0], DraftState::Blocked(_)), "{states:?}");
    assert_eq!(fs::read(dir.file()).unwrap(), bytes);
}

#[test]
fn a_draft_comes_back_after_reopening_and_the_request_stays_as_saved() {
    let (dir, mut store) = opened();
    let saved = store.workspace().collections.clone();
    let existing = changed(&store, (0, 1));
    let mut new = edit(None, form_from_request(&new_request()));
    new.draft_id = "d2".into();
    new.form.name = "Sem salvar".into();
    let states = store
        .store_drafts(&[existing.clone(), new.clone()])
        .unwrap();
    assert_eq!(states, [DraftState::Stored, DraftState::Stored]);

    let reopened = open(&dir.file());
    assert!(reopened.workspace().collections == saved);
    let (recovered, notice) = reopened.recover_drafts();
    assert_eq!(notice, None);
    assert_eq!(recovered[0].slot, Some((0, 1)));
    assert_eq!(recovered[0].draft_id, "d1");
    assert_eq!(form_from_request(&recovered[0].request), existing.form);
    assert_eq!(recovered[1].slot, None);
    assert_eq!(recovered[1].request.id, new.request_id);
    assert_eq!(form_from_request(&recovered[1].request), new.form);
}

#[test]
fn saving_discards_the_draft_and_going_back_to_the_saved_text_does_too() {
    let (dir, mut store) = opened();
    let tab = changed(&store, (0, 1));
    store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    store.save_edit(&tab, Active::Keep).unwrap();
    let reopened = open(&dir.file());
    assert!(reopened.recover_drafts().0.is_empty());
    assert_eq!(form_at(&reopened, 0, 1), tab.form);

    let mut tab = changed(&store, (0, 0));
    store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    tab.form = form_at(&store, 0, 0);
    let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    assert_eq!(states, [DraftState::Clean]);
    assert!(open(&dir.file()).recover_drafts().0.is_empty());
}

#[test]
fn deleting_a_request_takes_its_draft_and_keeps_unrelated_new_ones() {
    let (dir, mut store) = opened();
    let mut new = edit(None, form_from_request(&new_request()));
    new.draft_id = "d2".into();
    store.store_drafts(&[changed(&store, (0, 1)), new]).unwrap();
    store.change(&Change::Delete(collection("c1"))).unwrap();
    let (recovered, _) = open(&dir.file()).recover_drafts();
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].draft_id, "d2");
}

#[test]
fn renaming_in_the_tree_is_not_undone_by_a_recovered_draft() {
    let (dir, mut store) = opened();
    store.store_drafts(&[changed(&store, (0, 1))]).unwrap();
    store
        .change(&Change::Rename(request("r1"), "Na árvore".into()))
        .unwrap();

    let mut store = open(&dir.file());
    let recovered = store.recover_drafts().0.remove(0);
    let mut tab = edit(recovered.slot, form_from_request(&recovered.request));
    tab.base = Some(recovered.request);
    store.save_edit(&tab, Active::Keep).unwrap();
    let saved = &store.workspace().collections[0].requests[1];
    assert_eq!(saved.name, "Na árvore");
    assert_eq!(saved.url, "http://localhost/editada");
}

#[test]
fn a_recovered_draft_can_return_to_the_authentication_of_the_file() {
    let (_dir, mut store) = opened();
    let mut tab = changed(&store, (0, 1));
    tab.form.auth = AuthType::Bearer;
    store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    let recovered = store.recover_drafts().0.remove(0);

    let mut next = store.workspace().clone();
    next.collections[0].requests[1].auth_type = AuthType::Basic;
    next.collections[0].requests[1].auth_value = "segredo".into();
    store.write(next).unwrap();
    // A aba recuperada parte do rascunho e recebe o que o arquivo tem.
    tab.form = form_from_request(&recovered.request);
    recall_auth(&mut tab.form, &store.workspace().collections[0].requests[1]);
    tab.base = Some(recovered.request);
    tab.form.auth = AuthType::Basic;
    store.save_edit(&tab, Active::Keep).unwrap();
    let saved = &store.workspace().collections[0].requests[1];
    assert_eq!(saved.auth_type, AuthType::Basic);
    assert_eq!(saved.auth_value, "segredo");
}

#[test]
fn what_cannot_be_saved_does_not_become_a_draft() {
    let (dir, mut store) = opened();
    let bytes = fs::read(dir.file()).unwrap();
    // Raw XML continua sem representação no arquivo.
    let mut xml = changed(&store, (0, 0));
    xml.form.body_kind = BodyKind::Raw;
    xml.form.raw_format = 2;
    let mut nameless = changed(&store, (0, 1));
    nameless.form.headers[0].key.clear();
    let states = store.store_drafts(&[xml, nameless]).unwrap();
    assert!(
        states
            .iter()
            .all(|state| matches!(state, DraftState::Blocked(_))),
        "{states:?}"
    );
    assert_eq!(fs::read(dir.file()).unwrap(), bytes);
}

#[test]
fn a_failed_write_loses_neither_the_edit_nor_the_tree() {
    let (dir, mut store) = opened();
    let lock = dir.0.join("desktop.json.lock");
    fs::create_dir(&lock).unwrap();
    let tab = changed(&store, (0, 1));
    assert!(store.store_drafts(std::slice::from_ref(&tab)).is_err());
    assert!(store.change(&Change::Delete(request("r1"))).is_err());
    assert_eq!(request_ids(&store, 0), ["r2", "r1"]);
    assert!(store.recover_drafts().0.is_empty());

    fs::remove_dir(&lock).unwrap();
    assert_eq!(
        store.store_drafts(std::slice::from_ref(&tab)),
        Ok(vec![DraftState::Stored])
    );
    // A gravação deixa o arquivo de bloqueio no lugar.
    fs::remove_file(&lock).unwrap();
    fs::create_dir(&lock).unwrap();
    assert!(store.save_edit(&tab, Active::Keep).is_err());
    assert!(store.discard_draft("d1").is_err());
    assert_eq!(store.recover_drafts().0.len(), 1);
}

#[test]
fn an_unreadable_drafts_field_is_kept_and_does_not_block_saving() {
    let dir = TempDir::new();
    let mut value = document();
    value["drafts"] = json!({ "de": "outro programa" });
    write(&dir.file(), &value);
    let mut store = open(&dir.file());
    assert!(store.recover_drafts().1.is_some());
    let tab = changed(&store, (0, 1));
    assert!(store.store_drafts(std::slice::from_ref(&tab)).is_err());
    store.save_edit(&tab, Active::Keep).unwrap();
    store
        .change(&Change::Rename(request("r1"), "Outra".into()))
        .unwrap();
    assert_eq!(store.workspace().extra["drafts"], value["drafts"]);
}

#[test]
fn a_draft_keeps_an_unsaved_literal_secret_and_gives_it_back() {
    let (dir, mut store) = opened();
    let mut next = store.workspace().clone();
    next.collections[0].requests[1].auth_type = AuthType::Bearer;
    next.collections[0].requests[1].auth_value = "salvo".into();
    next.collections[0].requests[1].headers = "Authorization: Bearer antigo".into();
    store.write(next).unwrap();

    let mut tab = edit(Some((0, 1)), form_at(&store, 0, 1));
    tab.form.url = "http://localhost/editada".into();
    tab.form.params = Vec::new();
    tab.form.auth = AuthType::Bearer;
    tab.form.token = "novo-token".into();
    tab.form.headers = vec![Row::new("Authorization", "Bearer novo")];
    let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    assert_eq!(states, [DraftState::Stored], "{states:?}");

    // O arquivo guarda o valor digitado; a requisição salva não muda.
    let bytes = fs::read_to_string(dir.file()).unwrap();
    assert!(bytes.contains("novo-token"));
    assert!(bytes.contains("Bearer novo"));
    let saved = &store.workspace().collections[0].requests[1];
    assert_eq!(saved.auth_value, "salvo");
    assert_eq!(saved.headers, "Authorization: Bearer antigo");

    let reopened = open(&dir.file());
    let (recovered, notice) = reopened.recover_drafts();
    assert_eq!(notice, None);
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].request.auth_value, "novo-token");
    assert_eq!(recovered[0].request.headers, "Authorization: Bearer novo");
    assert!(!recovered[0].request.extra.contains_key(REDACTED_DRAFT));

    let (_store, tab, notice) = recovered_tab(&dir);
    assert_eq!(notice, None);
    assert_eq!(tab.form.token, "novo-token");
    assert_eq!(tab.form.headers[0].value, "Bearer novo");
}

#[test]
fn a_draft_gives_back_each_credential_as_it_was_typed() {
    // Troca de tipo nos dois sentidos e token diferente do salvo: o que volta é o digitado.
    let cases = [
        (AuthType::Bearer, AuthType::Bearer),
        (AuthType::Basic, AuthType::Basic),
        (AuthType::Basic, AuthType::Bearer),
        (AuthType::Bearer, AuthType::Basic),
    ];
    for (saved_kind, kind) in cases {
        let (dir, mut store) = opened();
        let mut next = store.workspace().clone();
        next.collections[0].requests[1].auth_type = saved_kind;
        next.collections[0].requests[1].auth_name = "ana".into();
        next.collections[0].requests[1].auth_value = "salvo".into();
        store.write(next).unwrap();

        let mut tab = changed(&store, (0, 1));
        tab.form.auth = kind;
        if kind == AuthType::Bearer {
            tab.form.token = "novo-token".into();
        } else {
            tab.form.auth_name = "bia".into();
            tab.form.auth_value = "senha-nova".into();
        }
        let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
        assert_eq!(states, [DraftState::Stored], "{saved_kind:?} -> {kind:?}");

        let (_store, tab, notice) = recovered_tab(&dir);
        assert_eq!(notice, None, "{saved_kind:?} -> {kind:?}");
        assert_eq!(tab.form.auth, kind);
        if kind == AuthType::Bearer {
            assert_eq!(tab.form.token, "novo-token", "{saved_kind:?} -> {kind:?}");
        } else {
            assert_eq!(tab.form.auth_name, "bia", "{saved_kind:?} -> {kind:?}");
            assert_eq!(
                tab.form.auth_value, "senha-nova",
                "{saved_kind:?} -> {kind:?}"
            );
        }
    }
}

#[test]
fn a_new_request_draft_keeps_a_cookie_header() {
    let (dir, mut store) = opened();
    let mut form = form_from_request(&new_request());
    form.headers = vec![Row::new("Cookie", "sid=abc")];
    let tab = edit(None, form);
    let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    assert_eq!(states, [DraftState::Stored]);

    let (recovered, notice) = open(&dir.file()).recover_drafts();
    assert_eq!(notice, None);
    assert_eq!(recovered.len(), 1);
    assert_eq!(recovered[0].slot, None);
    assert_eq!(recovered[0].request.headers, "Cookie: sid=abc");
}

/// Reabre o arquivo e monta a aba do primeiro rascunho, como a janela faz.
fn recovered_tab(dir: &TempDir) -> (Store, Edit, Option<String>) {
    let store = open(&dir.file());
    let (mut recovered, notice) = store.recover_drafts();
    let item = recovered.remove(0);
    let mut form = form_from_request(&item.request);
    if let Some((collection, index)) = item.slot {
        recall_auth(
            &mut form,
            &store.workspace().collections[collection].requests[index],
        );
    }
    let mut tab = edit(item.slot, form);
    tab.draft_id = item.draft_id;
    tab.request_id = item.request.id.clone();
    tab.base = Some(item.request);
    (store, tab, notice)
}

/// Grava o rascunho da aba como a versão anterior: o token ou os cabeçalhos retirados saem
/// vazios e o marcador `desktop_redacted_draft` diz quais foram.
fn old_draft(store: &mut Store, tab: &Edit, auth: bool, headers: &[&str]) {
    store.store_drafts(std::slice::from_ref(tab)).unwrap();
    let mut next = store.workspace().clone();
    let draft = next
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|draft| draft.id == tab.draft_id)
        .unwrap();
    let mut request = draft.request;
    if auth {
        request.auth_value.clear();
    }
    request.headers = request
        .headers
        .split('\n')
        .map(|line| match line.split_once(':') {
            Some((key, _))
                if headers
                    .iter()
                    .any(|name| key.trim().eq_ignore_ascii_case(name)) =>
            {
                format!("{key}:")
            }
            _ => line.to_owned(),
        })
        .collect::<Vec<_>>()
        .join("\n");
    request.extra.insert(
        REDACTED_DRAFT.to_owned(),
        json!({ "auth": auth, "headers": headers }),
    );
    next.save_draft(myhttp_core::Draft {
        id: tab.draft_id.clone(),
        collection_id: tab.collection_id.clone(),
        request,
    })
    .unwrap();
    store.write(next).unwrap();
}

#[test]
fn a_recovered_draft_keeps_the_saved_value_when_only_the_type_or_name_changes() {
    let cases = [
        (AuthType::Basic, AuthType::Basic),
        (AuthType::Bearer, AuthType::None),
        (AuthType::Bearer, AuthType::Inherit),
    ];
    for (saved_kind, kind) in cases {
        let (dir, mut store) = opened();
        let mut next = store.workspace().clone();
        next.collections[0].requests[1].auth_type = saved_kind;
        next.collections[0].requests[1].auth_name = "ana".into();
        next.collections[0].requests[1].auth_value = "salvo".into();
        store.write(next).unwrap();

        let mut tab = changed(&store, (0, 1));
        tab.form.auth = kind;
        if kind == AuthType::Basic {
            tab.form.auth_name = "bia".into();
        }
        let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
        assert_eq!(states, [DraftState::Stored], "{kind:?}");

        let (mut store, tab, notice) = recovered_tab(&dir);
        assert_eq!(notice, None);
        store.save_edit(&tab, Active::Keep).unwrap();
        let saved = &store.workspace().collections[0].requests[1];
        assert_eq!(saved.auth_type, kind);
        assert_eq!(saved.auth_value, "salvo", "{kind:?}");
    }
}

#[test]
fn an_old_draft_keeps_the_marker_until_the_tab_is_saved() {
    // Rascunho da versão anterior: o token ou o cabeçalho ficou vazio no arquivo, com o marcador.
    for header in [false, true] {
        let (dir, mut store) = opened();
        let mut next = store.workspace().clone();
        next.collections[0].requests[1].auth_type = AuthType::Bearer;
        store.write(next).unwrap();

        let mut tab = edit(Some((0, 1)), form_at(&store, 0, 1));
        if header {
            tab.form.headers = vec![Row::new("Authorization", "Bearer novo")];
        } else {
            tab.form.token = "novo-token".into();
        }
        let retired: &[&str] = if header { &["Authorization"] } else { &[] };
        old_draft(&mut store, &tab, !header, retired);

        for _ in 0..2 {
            let (mut store, tab, notice) = recovered_tab(&dir);
            assert_eq!(notice, None);
            // Guardar de novo, sem salvar a requisição, mantém o marcador no arquivo.
            let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
            assert_eq!(states, [DraftState::Stored]);
            let draft = &store.workspace().list_drafts().unwrap()[0].request;
            assert!(
                draft.extra.contains_key(REDACTED_DRAFT),
                "cabeçalho: {header}"
            );
        }

        let (mut store, mut tab, _) = recovered_tab(&dir);
        if header {
            tab.form.headers[0].value = "Bearer {{token}}".into();
        } else {
            tab.form.token = "{{token}}".into();
        }
        store.store_drafts(std::slice::from_ref(&tab)).unwrap();
        let (mut store, tab, notice) = recovered_tab(&dir);
        assert_eq!(notice, None, "cabeçalho: {header}");

        store.save_edit(&tab, Active::Keep).unwrap();
        let saved = &store.workspace().collections[0].requests[1];
        assert!(!saved.extra.contains_key(REDACTED_DRAFT));
        assert!(open(&dir.file()).recover_drafts().0.is_empty());
    }
}

#[test]
fn saving_a_tab_recovered_with_the_typed_secret_writes_it() {
    let (dir, mut store) = opened();
    let mut tab = changed(&store, (0, 1));
    tab.form.auth = AuthType::Bearer;
    tab.form.token = "novo-token".into();
    let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    assert_eq!(states, [DraftState::Stored]);

    let (mut store, tab, notice) = recovered_tab(&dir);
    assert_eq!(notice, None);
    store.save_edit(&tab, Active::Keep).unwrap();
    let saved = &store.workspace().collections[0].requests[1];
    assert_eq!(saved.auth_value, "novo-token");
    assert!(!saved.extra.contains_key(REDACTED_DRAFT));
    assert!(open(&dir.file()).recover_drafts().0.is_empty());
}

#[test]
fn a_draft_keeps_references_and_the_authentication_already_saved() {
    let (_dir, mut store) = opened();
    let mut next = store.workspace().clone();
    next.collections[0].requests[1].auth_type = AuthType::Bearer;
    next.collections[0].requests[1].auth_value = "salvo".into();
    next.collections[0].requests[1].headers = "Authorization: Bearer salvo".into();
    store.write(next).unwrap();

    let mut tab = edit(Some((0, 1)), form_at(&store, 0, 1));
    tab.form.url = "http://localhost/editada".into();
    tab.form.params = Vec::new();
    tab.form.headers = vec![
        Row::new("Authorization", "Bearer salvo"),
        Row::new("X-Rascunho", "sim"),
    ];
    let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    assert_eq!(states, [DraftState::Stored]);
    let draft = &store.workspace().list_drafts().unwrap()[0].request;
    assert_eq!(draft.auth_value, "salvo");
    assert!(draft.headers.contains("Authorization: Bearer salvo"));

    let mut refs = edit(Some((0, 0)), form_at(&store, 0, 0));
    refs.draft_id = "d2".into();
    refs.form.url = "http://localhost/refs".into();
    refs.form.params = Vec::new();
    refs.form.auth = AuthType::Bearer;
    refs.form.token = "{{token}}".into();
    refs.form.headers = vec![
        Row::new("Authorization", "Bearer {{token}}"),
        Row::new("X-Api-Key", "myhttp-secret://env/KEY"),
    ];
    let states = store.store_drafts(std::slice::from_ref(&refs)).unwrap();
    assert_eq!(states, [DraftState::Stored]);
    let draft = store
        .workspace()
        .list_drafts()
        .unwrap()
        .into_iter()
        .find(|draft| draft.id == "d2")
        .unwrap()
        .request;
    assert_eq!(draft.auth_value, "{{token}}");
    assert!(draft.headers.contains("Bearer {{token}}"));
    assert!(draft.headers.contains("myhttp-secret://env/KEY"));
}

#[test]
fn a_reference_typed_over_a_missing_credential_does_not_erase_it_on_save() {
    let (dir, mut store) = opened();
    let mut next = store.workspace().clone();
    next.collections[0].requests[1].auth_type = AuthType::Bearer;
    next.collections[0].requests[1].auth_value = "token-antigo".into();
    next.collections[0].requests[1].headers = "X-Api-Key: chave-antiga".into();
    store.write(next).unwrap();

    let mut tab = edit(Some((0, 1)), form_at(&store, 0, 1));
    tab.form.token = "novo-token".into();
    tab.form.headers = vec![Row::new("X-Api-Key", "chave-nova")];
    old_draft(&mut store, &tab, true, &["X-Api-Key"]);

    // Digitar referências no lugar do que foi retirado: o arquivo não muda.
    let (mut store, mut tab, notice) = recovered_tab(&dir);
    assert_eq!(notice, None);
    tab.form.token = "{{token}}".into();
    tab.form.headers[0].value = "{{chave}}".into();
    store.store_drafts(std::slice::from_ref(&tab)).unwrap();

    // Apagar os dois campos e salvar, com um salvamento automático antes, não pode apagar a
    // credencial do arquivo.
    let (mut store, mut tab, notice) = recovered_tab(&dir);
    assert_eq!(notice, None);
    tab.form.token = String::new();
    tab.form.headers[0].value = String::new();
    store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    let outcome = store.save_edit(&tab, Active::Keep).unwrap();
    assert!(outcome.notice.is_some());
    let saved = &store.workspace().collections[0].requests[1];
    assert_eq!(saved.auth_value, "token-antigo");
    assert_eq!(saved.headers, "X-Api-Key: chave-antiga");
}

#[test]
fn a_draft_keeps_a_literal_mixed_with_references() {
    let (dir, mut store) = opened();
    let mut tab = changed(&store, (0, 1));
    tab.form.auth = AuthType::Bearer;
    tab.form.token = "Bearer literal-um{{x}}".into();
    tab.form.headers = vec![
        Row::new("Authorization", "Bearer literal-dois{{x}}"),
        Row::new("X-Api-Key", "{{a}}literal-tres{{b}}"),
        Row::new("X-Auth-Token", "literal-quatro myhttp-secret://env/KEY"),
        Row::new("Proxy-Authorization", "basic {{x}}"),
        Row::new("X-Secret", "{{a}} {{b}}"),
    ];
    let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    assert_eq!(states, [DraftState::Stored], "{states:?}");

    let bytes = fs::read_to_string(dir.file()).unwrap();
    assert!(bytes.contains("literal-um{{x}}"), "{bytes}");
    let draft = &store.workspace().list_drafts().unwrap()[0].request;
    assert!(draft.auth_value.contains("literal-um{{x}}"));
    assert!(
        draft
            .headers
            .contains("Authorization: Bearer literal-dois{{x}}")
    );
    assert!(draft.headers.contains("Proxy-Authorization: basic {{x}}"));
    assert!(draft.headers.contains("X-Secret: {{a}} {{b}}"));

    let (_store, tab, notice) = recovered_tab(&dir);
    assert_eq!(notice, None);
    assert_eq!(tab.form.token, "Bearer literal-um{{x}}");
    assert_eq!(tab.form.headers[0].value, "Bearer literal-dois{{x}}");
}

#[test]
fn saving_a_recovered_tab_keeps_the_redacted_credentials_still_empty() {
    // Sem mudança, com o tipo trocado e com o cabeçalho removido.
    for (kind, remove_header) in [
        (AuthType::Bearer, false),
        (AuthType::Basic, false),
        (AuthType::None, true),
    ] {
        let (dir, mut store) = opened();
        let mut next = store.workspace().clone();
        next.collections[0].requests[1].auth_type = AuthType::Bearer;
        next.collections[0].requests[1].auth_value = "token-antigo".into();
        next.collections[0].requests[1].headers = "X-Api-Key: chave-antiga".into();
        store.write(next).unwrap();

        let mut tab = edit(Some((0, 1)), form_at(&store, 0, 1));
        tab.form.token = "token-novo".into();
        tab.form.headers = vec![Row::new("X-Api-Key", "chave-nova")];
        old_draft(&mut store, &tab, true, &["X-Api-Key"]);

        let (mut store, mut tab, _) = recovered_tab(&dir);
        tab.form.auth = kind;
        if remove_header {
            tab.form.headers = Vec::new();
        }
        let outcome = store.save_edit(&tab, Active::Keep).unwrap();
        assert_eq!(outcome.notice.is_some(), !remove_header, "{kind:?}");
        let saved = &store.workspace().collections[0].requests[1];
        let token = if kind == AuthType::Bearer {
            "token-antigo"
        } else {
            ""
        };
        assert_eq!(saved.auth_value, token, "{kind:?}");
        let headers = if remove_header {
            ""
        } else {
            "X-Api-Key: chave-antiga"
        };
        assert_eq!(saved.headers, headers, "{kind:?}");

        // Com os campos mostrando o que foi mantido, salvar de novo não apaga.
        let mut again = edit(Some((0, 1)), form_at(&store, 0, 1));
        again.form.url = "http://localhost/outra".into();
        again.form.params = Vec::new();
        let outcome = store.save_edit(&again, Active::Keep).unwrap();
        assert_eq!(outcome.notice, None);
        let saved = &store.workspace().collections[0].requests[1];
        assert_eq!(saved.auth_value, token, "{kind:?}");
        assert_eq!(saved.headers, headers, "{kind:?}");
    }
}
