use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use super::super::{
    export::{FOLDER_NAME, Kind, prepare},
    import::{parse_import, read_import_folder},
};
use super::*;

/// O documento de exemplo, com credenciais em texto claro onde a limpeza precisa atuar.
fn secret_document() -> Value {
    let mut value = document();
    value["collections"][0]["requests"][0]["auth_value"] = "segredo-da-requisicao".into();
    value["environments"][0]["variables"]["token"] = "segredo-do-ambiente".into();
    value
}

/// Todos os arquivos de um diretório, com o conteúdo.
fn snapshot(root: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap().to_path_buf();
                files.insert(relative, fs::read(&path).unwrap());
            }
        }
    }
    files
}

/// Diretório vazio para a exportação, dentro do diretório do teste.
fn repository(dir: &TempDir) -> PathBuf {
    let chosen = dir.0.join("repositorio");
    fs::create_dir(&chosen).unwrap();
    chosen
}

#[test]
fn a_folder_export_takes_out_the_secrets_and_says_where_they_were() {
    let dir = TempDir::new();
    write(&dir.file(), &secret_document());
    let chosen = repository(&dir);
    let prepared = prepare(&dir.file(), Kind::Folder, &chosen).unwrap();
    assert_eq!(prepared.target, chosen.join(FOLDER_NAME));
    assert!(!prepared.updates);
    assert_eq!(
        prepared.stripped,
        [
            "Coleção \"Primeira\", requisição \"r2\" · valor de autenticação",
            "Ambiente \"Local\" · variável \"token\"",
        ]
    );
    prepared.write().unwrap();

    for (path, bytes) in snapshot(&chosen) {
        let text = String::from_utf8_lossy(&bytes);
        assert!(!text.contains("segredo-"), "{}", path.display());
    }
    let back = Workspace::import_files(&prepared.target).unwrap();
    assert_eq!(back.environments[0].variables["token"], "");
}

#[test]
fn exporting_again_without_changes_leaves_every_file_as_it_was() {
    let dir = TempDir::new();
    write(&dir.file(), &secret_document());
    let chosen = repository(&dir);
    prepare(&dir.file(), Kind::Folder, &chosen)
        .unwrap()
        .write()
        .unwrap();
    let before = snapshot(&chosen);

    let again = prepare(&dir.file(), Kind::Folder, &chosen).unwrap();
    assert!(again.updates);
    again.write().unwrap();
    assert!(snapshot(&chosen) == before);
}

#[test]
fn a_conflict_marker_refuses_the_export_and_names_the_file() {
    let dir = TempDir::new();
    write(&dir.file(), &secret_document());
    let chosen = repository(&dir);
    prepare(&dir.file(), Kind::Folder, &chosen)
        .unwrap()
        .write()
        .unwrap();
    let environment = chosen
        .join(FOLDER_NAME)
        .join("ambientes")
        .join("Local.json");
    let text = fs::read_to_string(&environment).unwrap();
    fs::write(&environment, format!("<<<<<<< HEAD\n{text}")).unwrap();
    let before = snapshot(&chosen);

    let error = prepare(&dir.file(), Kind::Folder, &chosen)
        .unwrap()
        .write()
        .unwrap_err();
    assert!(error.contains("ambientes/Local.json"), "{error}");
    assert!(snapshot(&chosen) == before);
}

#[test]
fn a_folder_that_is_not_an_export_is_refused_before_the_confirmation() {
    let dir = TempDir::new();
    write(&dir.file(), &secret_document());
    let chosen = repository(&dir);
    fs::create_dir(chosen.join(FOLDER_NAME)).unwrap();
    fs::write(chosen.join(FOLDER_NAME).join("LEIAME.md"), "meu").unwrap();

    let error = prepare(&dir.file(), Kind::Folder, &chosen).err().unwrap();
    assert!(error.contains(FOLDER_NAME), "{error}");
    assert!(error.contains("não é uma exportação"), "{error}");
    assert_eq!(
        fs::read(chosen.join(FOLDER_NAME).join("LEIAME.md")).unwrap(),
        b"meu"
    );
}

#[test]
fn a_name_that_is_a_url_with_credentials_does_not_show_them() {
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][0]["requests"][0]["name"] =
        "https://ana:segredo-do-nome@exemplo.test/caminho".into();
    write(&dir.file(), &value);
    let prepared = prepare(&dir.file(), Kind::Folder, &repository(&dir)).unwrap();
    assert!(
        prepared
            .stripped
            .iter()
            .all(|label| !label.contains("segredo-do-nome")),
        "{:?}",
        prepared.stripped
    );
    assert!(
        prepared
            .stripped
            .iter()
            .any(|label| label.contains("exemplo.test/caminho")),
        "{:?}",
        prepared.stripped
    );
}

#[test]
fn the_insomnia_file_is_written_once_and_reads_back_as_an_import() {
    let dir = TempDir::new();
    write(&dir.file(), &secret_document());
    let target = dir.0.join("insomnia.json");
    let prepared = prepare(&dir.file(), Kind::Insomnia, &target).unwrap();
    assert_eq!(prepared.target, target);
    assert_eq!(prepared.stripped.len(), 2, "{:?}", prepared.stripped);
    prepared.write().unwrap();

    let bytes = fs::read(&target).unwrap();
    assert!(!String::from_utf8_lossy(&bytes).contains("segredo-"));
    assert!(parse_import(&bytes).is_ok());
    // Um arquivo que já existe não é substituído, nem na prévia nem na gravação.
    assert!(prepare(&dir.file(), Kind::Insomnia, &target).is_err());
    assert!(prepared.write().is_err());
    assert_eq!(fs::read(&target).unwrap(), bytes);
}

#[test]
fn the_places_are_named_by_the_clean_document() {
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][0]["folders"][0]["auth_type"] = "Bearer".into();
    value["collections"][0]["folders"][0]["auth_value"] = "segredo-da-pasta".into();
    value["environments"][0]["desktop_disabled_variables"] =
        json!([{ "name": "token", "value": "segredo-desativado" }]);
    write(&dir.file(), &value);
    let prepared = prepare(&dir.file(), Kind::Folder, &repository(&dir)).unwrap();
    assert_eq!(
        prepared.stripped,
        [
            "Coleção \"Primeira\", pasta \"Contas\" · valor de autenticação",
            "Ambiente \"Local\" · variável desativada \"token\"",
        ]
    );
    assert!(
        prepared
            .stripped
            .iter()
            .all(|label| !label.contains("segredo"))
    );
}

#[test]
fn only_the_references_that_leave_the_export_are_counted() {
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][0]["requests"][0]["auth_value"] = "myhttp-secret://keyring/chave".into();
    // Um rascunho também tem uma referência, mas rascunho não sai na exportação.
    value["drafts"] = json!([{ "request": { "auth_value": "myhttp-secret://keyring/rascunho" } }]);
    write(&dir.file(), &value);
    let prepared = prepare(&dir.file(), Kind::Folder, &repository(&dir)).unwrap();
    assert_eq!(prepared.preserved, 1);
}

#[test]
fn a_folder_with_the_engine_manifest_is_updated_in_place_and_read_back() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    // A pasta como o `myhttp-engine` deixa: o `myhttp.json` na raiz, sem a subpasta.
    let chosen = dir.0.join("repositorio");
    Workspace::load(&dir.file())
        .unwrap()
        .export_files(&chosen)
        .unwrap();
    assert!(chosen.join("myhttp.json").exists());

    // Uma alteração depois da primeira gravação: ela tem que chegar à pasta que já existe.
    let mut value = document();
    value["collections"][0]["name"] = "Renomeada".into();
    write(&dir.file(), &value);
    let prepared = prepare(&dir.file(), Kind::Folder, &chosen).unwrap();
    assert_eq!(prepared.target, chosen);
    assert!(prepared.updates);
    prepared.write().unwrap();
    assert!(!chosen.join(FOLDER_NAME).exists());

    // A importação lê a própria pasta escolhida, não a subpasta.
    let target = TempDir::new();
    write(
        &target.file(),
        &json!({
            "version": 2,
            "active_environment": "outro",
            "collections": [{
                "id": "c9", "name": "Existente", "variables": {},
                "requests": [request_json("x1", "")]
            }],
            "environments": [{ "id": "outro", "name": "Outro", "variables": {} }]
        }),
    );
    let mut store = open(&target.file());
    let import = read_import_folder(&chosen).unwrap();
    let summary = store.preview_import(&import).unwrap();
    assert_eq!(summary.collections, [("Renomeada".to_owned(), 2)]);
    assert!(summary.duplicates.is_empty());
    store.import(&import, &BTreeSet::new()).unwrap();

    let names: Vec<String> = open(&target.file())
        .workspace()
        .collections
        .iter()
        .map(|collection| collection.name.clone())
        .collect();
    assert_eq!(names, ["Existente", "Renomeada"]);
}

#[test]
fn a_workspace_that_was_never_saved_has_nothing_to_export() {
    let dir = TempDir::new();
    let store = Store::open(Some(dir.file()));
    assert!(store.saved_path().is_err());
    write(&dir.file(), &document());
    let reopened = Store::open(Some(dir.file()));
    assert_eq!(reopened.saved_path().unwrap(), dir.file());
}
