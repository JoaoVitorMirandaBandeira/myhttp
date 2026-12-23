use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::{MetadataExt, symlink};
use std::path::{Path, PathBuf};

use myhttp_core::Workspace;
use serde_json::{Value, json};
use tempfile::TempDir;

fn request(id: &str, name: &str, folder: &str) -> Value {
    json!({
        "id": id, "name": name, "method": "POST", "url": "{{base}}/itens", "headers": "",
        "params": "", "body_type": "JSON", "body": "{}", "auth_type": "Herdar",
        "auth_name": "", "auth_value": "", "folder": folder
    })
}

fn folder(id: &str, path: &str) -> Value {
    json!({"id": id, "path": path})
}

/// Requisições intercaladas entre pastas, pasta filha declarada antes da mãe e pasta implícita.
fn sample() -> Value {
    json!({
        "version": 2,
        "active_environment": "amb-1",
        "tema": {"cor": "azul"},
        "collections": [{
            "id": "col-1", "name": "API de Pedidos", "variables": {"base": "https://exemplo.test"},
            "auth_type": "Bearer", "auth_value": "{{token}}", "origem": "manual",
            "folders": [
                {"id": "p-filha", "path": "Admin / Papéis", "variables": {"x": "1"}},
                folder("p-mae", "Admin"),
                folder("p-vazia", "Sem requisições"),
            ],
            "requests": [
                request("r-1", "Listar", "Admin"),
                request("r-2", "Criar", ""),
                request("r-3", "Apagar", "Admin / Papéis"),
                request("r-4", "Editar", "Admin"),
                request("r-5", "Buscar", "Implícita / Funda"),
            ]
        }, {
            "id": "col-2", "name": "Outra", "variables": {}, "requests": []
        }],
        "environments": [
            {"id": "amb-1", "name": "Local", "variables": {"base": "http://127.0.0.1"}},
            {"id": "amb-2", "name": "Produção", "variables": {}}
        ]
    })
}

fn load(value: &Value) -> Workspace {
    Workspace::from_json(&serde_json::to_vec(value).unwrap()).unwrap()
}

fn exported(workspace: &Workspace) -> (TempDir, PathBuf) {
    let temporary = tempfile::tempdir().unwrap();
    let target = temporary.path().join("colecoes-da-equipe");
    workspace.export_files(&target).unwrap();
    (temporary, target)
}

/// Conteúdo de cada arquivo, por caminho relativo.
fn files(root: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                let relative = path.strip_prefix(root).unwrap().display().to_string();
                found.insert(relative, fs::read_to_string(&path).unwrap());
            }
        }
    }
    found
}

fn changed(before: &BTreeMap<String, String>, after: &BTreeMap<String, String>) -> Vec<String> {
    let mut paths: Vec<String> = before
        .keys()
        .chain(after.keys())
        .filter(|path| before.get(*path) != after.get(*path))
        .cloned()
        .collect();
    paths.sort();
    paths.dedup();
    paths
}

fn import_error(target: &Path) -> String {
    Workspace::import_files(target).unwrap_err().to_string()
}

fn edit_json(path: &Path, edit: impl FnOnce(&mut Value)) {
    let mut value: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    edit(&mut value);
    fs::write(path, serde_json::to_vec_pretty(&value).unwrap()).unwrap();
}

const LIST: &str = "colecoes/API-de-Pedidos/Admin/Listar.json";

#[test]
fn round_trip_preserves_ids_order_and_references() {
    let mut document = sample();
    document["collections"][0]["requests"][0]["auth_value"] = json!("myhttp-secret://ref-1");
    let workspace = load(&document);
    let (_temporary, target) = exported(&workspace);

    assert!(Workspace::import_files(&target).unwrap() == workspace);
    let tree = files(&target);
    for path in [
        "myhttp.json",
        "ambientes/Local.json",
        "ambientes/Produção.json",
        "colecoes/API-de-Pedidos/colecao.json",
        "colecoes/API-de-Pedidos/Criar.json",
        "colecoes/API-de-Pedidos/Admin/pasta.json",
        "colecoes/API-de-Pedidos/Admin/Papéis/Apagar.json",
        "colecoes/API-de-Pedidos/Implícita/Funda/Buscar.json",
        "colecoes/API-de-Pedidos/Sem-requisições/pasta.json",
        "colecoes/Outra/colecao.json",
    ] {
        assert!(tree.contains_key(path), "{path}");
    }
    assert!(tree[LIST].contains("\n  \"id\": \"r-1\""));
}

#[test]
fn scripts_round_trip_through_the_file_tree() {
    let mut document = sample();
    document["collections"][0]["requests"][0]["script_before"] = json!("// antes");
    document["collections"][0]["requests"][0]["script_after"] = json!("// depois");
    let workspace = load(&document);
    let (_temporary, target) = exported(&workspace);

    assert!(Workspace::import_files(&target).unwrap() == workspace);
    let tree = files(&target);
    assert!(
        tree.values()
            .any(|text| text.contains("\"script_before\": \"// antes\""))
    );
    assert!(
        tree.values()
            .any(|text| text.contains("\"script_after\": \"// depois\""))
    );
}

#[test]
fn drafts_are_not_exported() {
    let mut document = sample();
    let without_drafts = load(&document);
    document["drafts"] = json!([{"id": "d", "request": request("r-d", "Rascunho-unico", "")}]);
    let (_temporary, target) = exported(&load(&document));

    assert!(
        files(&target)
            .values()
            .all(|text| !text.contains("Rascunho-unico"))
    );
    assert!(Workspace::import_files(&target).unwrap() == without_drafts);
}

#[test]
fn exporting_again_without_changes_keeps_every_byte_and_file() {
    let workspace = load(&sample());
    let (temporary, target) = exported(&workspace);
    let before = files(&target);
    let inodes =
        || ["myhttp.json", LIST].map(|path| fs::metadata(target.join(path)).unwrap().ino());
    let first = inodes();

    workspace.export_files(&target).unwrap();
    assert_eq!(files(&target), before);
    assert_eq!(inodes(), first);

    let elsewhere = temporary.path().join("copia");
    Workspace::import_files(&target)
        .unwrap()
        .export_files(&elsewhere)
        .unwrap();
    assert_eq!(files(&elsewhere), before);
    assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 2);
}

#[test]
fn editing_a_request_changes_only_its_file() {
    let mut document = sample();
    let (_temporary, target) = exported(&load(&document));
    let before = files(&target);

    document["collections"][0]["requests"][0]["url"] = json!("{{base}}/novo");
    load(&document).export_files(&target).unwrap();
    assert_eq!(changed(&before, &files(&target)), [LIST]);
}

#[test]
fn renaming_moving_and_deleting_remove_only_exported_files() {
    let mut document = sample();
    let (_temporary, target) = exported(&load(&document));
    for path in [
        "README.md",
        ".git/config",
        "extra.json",
        "colecoes/Outra/notas.txt",
        "colecoes/API-de-Pedidos/Implícita/Funda/notas.txt",
    ] {
        fs::create_dir_all(target.join(path).parent().unwrap()).unwrap();
        fs::write(target.join(path), "do usuário").unwrap();
    }

    let collection = &mut document["collections"][0];
    collection["requests"][0]["name"] = json!("Listar tudo");
    collection["requests"].as_array_mut().unwrap().remove(4);
    collection["folders"].as_array_mut().unwrap().remove(2);
    document["collections"].as_array_mut().unwrap().remove(1);
    let workspace = load(&document);
    workspace.export_files(&target).unwrap();

    let tree = files(&target);
    for path in [
        "README.md",
        ".git/config",
        "extra.json",
        "colecoes/Outra/notas.txt",
        "colecoes/API-de-Pedidos/Implícita/Funda/notas.txt",
    ] {
        assert_eq!(tree[path], "do usuário", "{path}");
    }
    assert!(!tree.contains_key(LIST));
    assert!(tree.contains_key("colecoes/API-de-Pedidos/Admin/Listar-tudo.json"));
    assert!(!tree.contains_key("colecoes/Outra/colecao.json"));
    assert!(
        !target
            .join("colecoes/API-de-Pedidos/Sem-requisições")
            .exists()
    );
    assert!(Workspace::import_files(&target).unwrap() == workspace);
}

#[test]
fn problematic_names_stay_distinct_and_round_trip() {
    let long = "á".repeat(300);
    let names = [
        "Listar",
        "listar",
        "a/b\\c:d*e?f\"g<h>i|j",
        "..",
        "",
        "CON",
        "pasta",
        "colecao",
        &long,
    ];
    let requests: Vec<Value> = names
        .iter()
        .enumerate()
        .map(|(index, name)| request(&format!("id/../{index}"), name, ""))
        .collect();
    let collection = |id: &str, name: &str, requests: &[Value]| {
        json!({"id": id, "name": name, "variables": {}, "requests": requests,
               "folders": [folder(&format!("{id}-1"), "Admin"), folder(&format!("{id}-2"), "admin"),
                           folder(&format!("{id}-3"), ".."), folder(&format!("{id}-4"), "a  /  / b")]})
    };
    let workspace = load(&json!({
        "version": 2,
        "collections": [collection("c1", "API", &requests), collection("c2", "api", &[])],
        "environments": [
            {"id": "e1", "name": "../fora", "variables": {}},
            {"id": "e2", "name": "Fora", "variables": {}}
        ]
    }));
    let (temporary, target) = exported(&workspace);

    let paths: Vec<String> = files(&target).into_keys().collect();
    let mut folded: Vec<String> = paths.iter().map(|path| path.to_lowercase()).collect();
    folded.sort();
    folded.dedup();
    assert_eq!(folded.len(), paths.len(), "{paths:?}");
    for component in paths.iter().flat_map(|path| path.split('/')) {
        assert!(component.len() <= 255 && !component.starts_with('.'));
        assert!(!component.contains(['\\', ':', '*', '?', '"', '<', '>', '|']));
    }
    assert_eq!(fs::read_dir(temporary.path()).unwrap().count(), 1);
    assert!(Workspace::import_files(&target).unwrap() == workspace);
}

#[test]
fn a_directory_that_is_not_an_export_is_never_touched() {
    let workspace = load(&sample());
    let temporary = tempfile::tempdir().unwrap();
    let target = temporary.path().join("destino");
    fs::create_dir(&target).unwrap();
    assert!(workspace.export_files(&target).is_err());
    assert!(files(&target).is_empty());

    // Um workspace comum também pode se chamar `myhttp.json`.
    workspace.save(&target.join("myhttp.json")).unwrap();
    let before = files(&target);
    let error = workspace.export_files(&target).unwrap_err().to_string();
    assert!(error.contains("myhttp.json"), "{error}");
    assert_eq!(files(&target), before);
}

#[test]
fn user_files_in_the_way_stop_the_export_before_any_change() {
    let mut document = sample();
    let (_temporary, target) = exported(&load(&document));
    let path = "colecoes/API-de-Pedidos/Nova.json";
    fs::write(target.join(path), "do usuário").unwrap();
    let before = files(&target);

    document["collections"][0]["requests"][0]["url"] = json!("outra");
    document["collections"][0]["requests"]
        .as_array_mut()
        .unwrap()
        .push(request("r-9", "Nova", ""));
    let error = load(&document)
        .export_files(&target)
        .unwrap_err()
        .to_string();
    assert!(error.contains(path), "{error}");
    assert_eq!(files(&target), before);
}

#[test]
fn conflicts_and_inconsistencies_name_the_file_and_import_nothing() {
    let workspace = load(&sample());
    let check = |path: &str, expected: &str, spoil: &dyn Fn(&Path)| {
        let (_temporary, target) = exported(&workspace);
        spoil(&target);
        let error = import_error(&target);
        assert!(error.contains(path), "{error}");
        assert!(error.contains(expected), "{error}");
    };

    check(LIST, "conflito do Git na linha 1", &|target| {
        let text = "<<<<<<< HEAD\n{}\n=======\n{}\n>>>>>>> outra\n";
        fs::write(target.join(LIST), text).unwrap();
    });
    check("myhttp.json", "conflito do Git", &|target| {
        fs::write(target.join("myhttp.json"), "{\n<<<<<<< HEAD\n").unwrap();
    });
    check(LIST, "linha 2, coluna", &|target| {
        fs::write(target.join(LIST), "{\n \"segredo-no-erro\" }").unwrap();
    });
    check(LIST, "campos ausentes", &|target| {
        fs::write(target.join(LIST), "{}").unwrap();
    });
    check("Admin/Editar.json", "repetido (r-1)", &|target| {
        let path = target.join("colecoes/API-de-Pedidos/Admin/Editar.json");
        edit_json(&path, |value| value["id"] = json!("r-1"));
    });
    check("ambientes/Produção.json", "repetido (amb-1)", &|target| {
        let path = target.join("ambientes/Produção.json");
        edit_json(&path, |value| value["id"] = json!("amb-1"));
    });
    check(LIST, "listado e ausente", &|target| {
        fs::remove_file(target.join(LIST)).unwrap();
    });
    for path in [
        "colecoes/API-de-Pedidos/Admin/Solta.json",
        "colecoes/Solta/colecao.json",
        "ambientes/Solto.JSON",
    ] {
        check(path, "não listado", &|target| {
            fs::create_dir_all(target.join(path).parent().unwrap()).unwrap();
            fs::write(target.join(path), "{}").unwrap();
        });
    }
    check("colecao.json", "(ID r-5)", &|target| {
        let path = target.join("colecoes/API-de-Pedidos/colecao.json");
        edit_json(&path, |value| {
            value["request_order"].as_array_mut().unwrap().pop();
        });
    });
    let gone = "colecoes/API-de-Pedidos/Sumiu.json";
    check(gone, "listado em files", &|target| {
        edit_json(&target.join("myhttp.json"), |value| {
            value["files"].as_array_mut().unwrap().push(json!(gone));
        });
    });
    check(LIST, "falta na lista files", &|target| {
        edit_json(&target.join("myhttp.json"), |value| {
            value["files"]
                .as_array_mut()
                .unwrap()
                .retain(|path| path != LIST);
        });
    });
    check("colecoes", "nome inválido", &|target| {
        edit_json(&target.join("myhttp.json"), |value| {
            value["collections"][0] = json!("../..");
        });
    });
}

#[test]
fn a_conflicted_file_is_not_overwritten_by_export() {
    let workspace = load(&sample());
    let (_temporary, target) = exported(&workspace);
    fs::write(target.join(LIST), "<<<<<<< HEAD\n").unwrap();
    let before = files(&target);

    let error = workspace.export_files(&target).unwrap_err().to_string();
    assert!(
        error.contains(LIST) && error.contains("conflito"),
        "{error}"
    );
    assert_eq!(files(&target), before);
}

#[test]
fn marker_like_text_inside_a_value_is_not_a_conflict() {
    let mut document = sample();
    document["collections"][0]["requests"][0]["body"] = json!("<<<<<<< a\n=======\n>>>>>>> b");
    let workspace = load(&document);
    let (_temporary, target) = exported(&workspace);
    assert!(Workspace::import_files(&target).unwrap() == workspace);
}

#[test]
fn a_tampered_file_list_cannot_remove_anything_else() {
    let workspace = load(&sample());
    for path in [
        "../fora.json",
        "colecoes/../../fora.json",
        "colecoes/.git/x.json",
        "README.md",
        "/etc/hosts",
    ] {
        let (temporary, target) = exported(&workspace);
        fs::write(temporary.path().join("fora.json"), "fica").unwrap();
        edit_json(&target.join("myhttp.json"), |value| {
            value["files"].as_array_mut().unwrap().push(json!(path));
        });
        let error = workspace.export_files(&target).unwrap_err().to_string();
        assert!(error.contains("caminho inválido"), "{error}");
        assert_eq!(
            fs::read_to_string(temporary.path().join("fora.json")).unwrap(),
            "fica"
        );
    }
}

#[test]
fn symbolic_links_are_never_followed() {
    let mut document = sample();
    let workspace = load(&document);
    let (temporary, target) = exported(&workspace);

    let link = temporary.path().join("atalho");
    symlink(&target, &link).unwrap();
    for path in [link.clone(), link.join("")] {
        assert!(workspace.export_files(&path).is_err());
        assert!(import_error(&path).contains("link simbólico"));
    }

    // Uma pasta trocada por um link não leva a gravação para fora.
    let admin = target.join("colecoes/API-de-Pedidos/Admin");
    let outside = temporary.path().join("fora");
    fs::rename(&admin, &outside).unwrap();
    symlink(&outside, &admin).unwrap();
    let before = files(&outside);
    document["collections"][0]["requests"][0]["url"] = json!("outra");
    let error = load(&document)
        .export_files(&target)
        .unwrap_err()
        .to_string();
    assert!(error.contains("link simbólico"), "{error}");
    assert!(import_error(&target).contains("link simbólico"));
    assert_eq!(files(&outside), before);
}

#[test]
fn a_file_list_mismatch_stops_reexport_without_touching_any_file() {
    // Arquivo do usuário adicionado a `files` sem ser citado por nenhuma coleção não é apagado.
    let mut document = sample();
    let (_temporary, target) = exported(&load(&document));
    let notes = "colecoes/notas.json";
    fs::write(target.join(notes), "do usuário").unwrap();
    edit_json(&target.join("myhttp.json"), |value| {
        value["files"].as_array_mut().unwrap().push(json!(notes));
    });
    let before = files(&target);

    document["collections"][0]["requests"][0]["url"] = json!("{{base}}/mudou");
    let error = load(&document)
        .export_files(&target)
        .unwrap_err()
        .to_string();
    assert!(error.contains(notes), "{error}");
    assert_eq!(files(&target), before);

    // O mesmo vale quando a nova exportação tentaria substituir o arquivo não citado.
    let mut document = sample();
    let (_temporary, target) = exported(&load(&document));
    let user_file = "colecoes/API-de-Pedidos/Nova.json";
    fs::write(target.join(user_file), "do usuário").unwrap();
    edit_json(&target.join("myhttp.json"), |value| {
        value["files"]
            .as_array_mut()
            .unwrap()
            .push(json!(user_file));
    });
    let before = files(&target);

    document["collections"][0]["requests"]
        .as_array_mut()
        .unwrap()
        .push(request("r-9", "Nova", ""));
    let error = load(&document)
        .export_files(&target)
        .unwrap_err()
        .to_string();
    assert!(error.contains(user_file), "{error}");
    assert_eq!(files(&target), before);

    // Arquivo citado por uma coleção mas ausente de `files` também interrompe a reexportação.
    let mut document = sample();
    let (_temporary, target) = exported(&load(&document));
    edit_json(&target.join("myhttp.json"), |value| {
        value["files"]
            .as_array_mut()
            .unwrap()
            .retain(|path| path != LIST);
    });
    let before = files(&target);

    document["collections"][0]["requests"][0]["url"] = json!("{{base}}/mudou");
    let error = load(&document)
        .export_files(&target)
        .unwrap_err()
        .to_string();
    assert!(error.contains(LIST), "{error}");
    assert_eq!(files(&target), before);
}

#[test]
fn nonexistent_active_environment_is_refused_on_import() {
    let workspace = load(&sample());
    let (_temporary, target) = exported(&workspace);
    edit_json(&target.join("myhttp.json"), |value| {
        value["active_environment"] = json!("amb-inexistente");
    });

    let error = import_error(&target);
    assert!(error.contains("myhttp.json"), "{error}");
    assert!(error.contains("amb-inexistente"), "{error}");

    // Ambiente ativo vazio continua válido.
    edit_json(&target.join("myhttp.json"), |value| {
        value["active_environment"] = json!("");
    });
    let imported = Workspace::import_files(&target).unwrap();
    assert!(imported.active_environment.is_empty());
}

#[test]
fn repeated_ids_are_refused_before_writing() {
    let mut document = sample();
    document["collections"][0]["requests"][1]["id"] = json!("r-1");
    let temporary = tempfile::tempdir().unwrap();
    let target = temporary.path().join("destino");
    let error = load(&document)
        .export_files(&target)
        .unwrap_err()
        .to_string();
    assert!(error.contains("r-1"), "{error}");
    assert!(!target.exists());
}
