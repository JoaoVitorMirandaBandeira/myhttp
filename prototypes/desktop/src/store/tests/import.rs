use super::super::import::parse_import;
use super::*;

const POSTMAN: &str = r#"{
    "info": { "name": "Loja" },
    "item": [
        { "name": "Listar", "request": { "method": "GET", "url": "http://localhost/itens" } },
        { "name": "Vazia", "item": [] }
    ]
}"#;

const POSTMAN_ENVIRONMENT: &str = r#"{
    "name": "Homologação",
    "_postman_variable_scope": "environment",
    "values": [{ "key": "host", "value": "localhost" }]
}"#;

const INSOMNIA: &str = r#"{
    "_type": "export",
    "__export_format": 4,
    "resources": [
        { "_id": "w", "_type": "workspace", "name": "Api" },
        { "_id": "r", "_type": "request", "parentId": "w", "name": "Um",
          "method": "GET", "url": "http://localhost/um" },
        { "_id": "b", "_type": "environment", "parentId": "w", "name": "Base",
          "data": { "a": "1" } },
        { "_id": "d", "_type": "environment", "parentId": "b", "name": "Dev",
          "data": { "a": "2" } }
    ]
}"#;

const OPENAPI_JSON: &str = r#"{
    "openapi": "3.0.3",
    "info": { "title": "Animais", "version": "1" },
    "paths": { "/pets": { "get": { "responses": {} } }, "sem-barra": {} }
}"#;

const OPENAPI_YAML: &str =
    "openapi: 3.1.0\ninfo:\n  title: Plantas\n  version: '1'\npaths:\n  /plantas:\n    get: {}\n";

fn summary(text: &str) -> Summary {
    let dir = TempDir::new();
    let store = Store::open(Some(dir.file()));
    store
        .preview_import(&parse_import(text.as_bytes()).unwrap())
        .unwrap()
}

#[test]
fn recognizes_the_three_formats_by_content() {
    let postman = summary(POSTMAN);
    assert_eq!(postman.collections, [("Loja".to_owned(), 1)]);
    assert!(postman.environments.is_empty());
    assert!(
        postman
            .warnings
            .contains(&"Pastas sem requisições não entram: 1.".to_owned()),
        "{:?}",
        postman.warnings
    );

    let environment = summary(&format!("\u{feff}{POSTMAN_ENVIRONMENT}"));
    assert!(environment.collections.is_empty());
    assert_eq!(environment.environments, ["Homologação"]);

    let insomnia = summary(INSOMNIA);
    assert_eq!(insomnia.collections, [("Api".to_owned(), 1)]);
    assert_eq!(insomnia.environments, ["Dev"]);

    let openapi = summary(OPENAPI_JSON);
    assert_eq!(openapi.collections, [("Animais".to_owned(), 1)]);
    assert!(
        openapi
            .warnings
            .iter()
            .any(|warning| warning.starts_with("Ignorada: sem-barra")),
        "{:?}",
        openapi.warnings
    );
    assert_eq!(
        summary(OPENAPI_YAML).collections,
        [("Plantas".to_owned(), 1)]
    );
}

#[test]
fn an_invalid_file_is_refused_with_a_message() {
    for (text, expected) in [
        ("", "Formato não reconhecido"),
        ("isto não é uma coleção", "Formato não reconhecido"),
        (r#"{"info": "#, "Formato não reconhecido"),
        (r#"{"qualquer": 1}"#, "Formato não reconhecido"),
        ("[1, 2]", "Formato não reconhecido"),
        ("nome: sem openapi", "Formato não reconhecido"),
        (r#"{"item": "texto"}"#, "Postman"),
        (r#"{"swagger": "2.0"}"#, "Swagger"),
        ("swagger: '2.0'", "Swagger"),
        (r#"{"_type": "export", "__export_format": 3}"#, "v4"),
        (r#"{"type": "collection.insomnia.rest/5.0"}"#, "v5"),
        ("type: collection.insomnia.rest/5.0\nname: a\n", "v5"),
    ] {
        let error = parse_import(text.as_bytes()).expect_err(text);
        assert!(error.contains(expected), "{text}: {error}");
    }

    let dir = TempDir::new();
    let error = read_import(&dir.0.join("ausente.json")).unwrap_err();
    assert!(error.contains("Não foi possível ler"), "{error}");
}

#[test]
fn a_file_without_anything_to_add_is_reported_as_empty() {
    let empty = summary(r#"{"info": {"name": "Oca"}, "item": []}"#);
    assert!(empty.is_empty());
    assert!(
        empty.warnings[0].contains("\"Oca\""),
        "{:?}",
        empty.warnings
    );
}

/// Workspace salvo com coleções, ambiente ativo e um rascunho pendente.
fn saved_store(dir: &TempDir) -> Store {
    fs::write(dir.file(), document().to_string()).unwrap();
    let mut store = Store::open(Some(dir.file()));
    let mut form = form_from_request(&store.workspace().collections[0].requests[0]);
    form.name = "Em edição".into();
    store.store_drafts(&[edit(Some((0, 0)), form)]).unwrap();
    store
}

#[test]
fn cancelling_after_the_preview_changes_nothing() {
    let dir = TempDir::new();
    let store = saved_store(&dir);
    let workspace = store.workspace().clone();
    let bytes = fs::read(dir.file()).unwrap();

    for text in [POSTMAN, POSTMAN_ENVIRONMENT, INSOMNIA, OPENAPI_YAML] {
        let import = parse_import(text.as_bytes()).unwrap();
        assert!(!store.preview_import(&import).unwrap().is_empty());
    }

    assert_eq!(*store.workspace(), workspace);
    assert_eq!(fs::read(dir.file()).unwrap(), bytes);
}

#[test]
fn applying_appends_and_keeps_what_was_there() {
    let dir = TempDir::new();
    let mut store = saved_store(&dir);
    let before = store.workspace().clone();

    let import = parse_import(INSOMNIA.as_bytes()).unwrap();
    let created = store.import(&import).unwrap().unwrap();

    let after = store.workspace();
    let (collections, environments) = (before.collections.len(), before.environments.len());
    assert_eq!(after.collections[..collections], before.collections[..]);
    assert_eq!(after.environments[..environments], before.environments[..]);
    assert_eq!(after.collections.len(), collections + 1);
    assert_eq!(after.environments.len(), environments + 1);
    assert_eq!(after.collections[collections].id, created);
    assert_eq!(after.collections[collections].variables["a"], "1");
    assert_eq!(after.active_environment, before.active_environment);
    assert_eq!(after.extra, before.extra, "os rascunhos não mudam");
    assert_eq!(store.tree().len(), collections + 1);
    assert_eq!(Workspace::load(&dir.file()).unwrap(), *after);
}

#[test]
fn importing_again_adds_copies_and_reports_them() {
    let dir = TempDir::new();
    let mut store = saved_store(&dir);
    for text in [POSTMAN, POSTMAN_ENVIRONMENT] {
        store
            .import(&parse_import(text.as_bytes()).unwrap())
            .unwrap();
    }
    let collections = store.workspace().collections.len();

    let again = parse_import(POSTMAN.as_bytes()).unwrap();
    let warnings = store.preview_import(&again).unwrap().warnings;
    assert!(
        warnings
            .iter()
            .any(|warning| warning.starts_with("Requisições que parecem já existir")),
        "{warnings:?}"
    );
    let environment = parse_import(POSTMAN_ENVIRONMENT.as_bytes()).unwrap();
    let warnings = store.preview_import(&environment).unwrap().warnings;
    assert!(
        warnings[0].starts_with("Ambientes com o nome"),
        "{warnings:?}"
    );

    store.import(&again).unwrap();
    assert_eq!(store.workspace().collections.len(), collections + 1);
}

#[test]
fn a_file_changed_on_disk_is_not_overwritten_by_an_import() {
    let dir = TempDir::new();
    let mut store = saved_store(&dir);
    let workspace = store.workspace().clone();
    let other = document().to_string();
    fs::write(dir.file(), &other).unwrap();

    let error = store
        .import(&parse_import(POSTMAN.as_bytes()).unwrap())
        .unwrap_err();

    assert!(error.contains("mudou no disco"), "{error}");
    assert_eq!(fs::read_to_string(dir.file()).unwrap(), other);
    assert_eq!(*store.workspace(), workspace);
}
