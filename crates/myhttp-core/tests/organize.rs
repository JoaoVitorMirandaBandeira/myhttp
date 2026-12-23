use std::collections::BTreeMap;

use myhttp_core::{
    AuthType, BodyType, Collection, Draft, Environment, Folder, OrganizeError, Request, Workspace,
};
use serde_json::json;
use tempfile::tempdir;

fn req(id: &str, name: &str, folder: &str) -> Request {
    Request {
        disabled_inherited_headers: Vec::new(),
        variables: Default::default(),
        id: id.into(),
        name: name.into(),
        method: "GET".into(),
        url: "https://example.invalid/{{id}}".into(),
        headers: String::new(),
        params: String::new(),
        body_type: BodyType::None,
        body: String::new(),
        upload: None,
        graphql: None,
        auth_type: AuthType::None,
        auth_name: String::new(),
        auth_value: String::new(),
        folder: folder.into(),
        script_before: String::new(),
        script_after: String::new(),
        extra: BTreeMap::new(),
    }
}

#[test]
fn duplicating_and_moving_a_request_keep_its_scripts() {
    let mut request = req("r1", "R1", "A");
    request.script_before = "// antes".to_owned();
    request.script_after = "// depois".to_owned();
    let mut workspace = Workspace {
        collections: vec![Collection {
            headers: String::new(),
            requests: vec![request],
            ..col()
        }],
        ..Workspace::default()
    };

    let copy = workspace.duplicate_request("r1").unwrap();
    workspace.move_request("r1", "c1", "A / B", None).unwrap();
    for id in ["r1", copy.as_str()] {
        let found = workspace.collections[0]
            .requests
            .iter()
            .find(|request| request.id == id)
            .unwrap();
        assert_eq!(found.script_before, "// antes", "{id}");
        assert_eq!(found.script_after, "// depois", "{id}");
    }
}

fn col() -> Collection {
    Collection {
        headers: String::new(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "c1".into(),
        name: "Coleção".into(),
        folders: vec![
            Folder {
                headers: String::new(),
                variables: Default::default(),
                auth_type: AuthType::Inherit,
                auth_name: String::new(),
                auth_value: String::new(),
                id: "f1".into(),
                path: "A".into(),
                extra: BTreeMap::from([("x".into(), json!(1))]),
            },
            Folder {
                headers: String::new(),
                variables: Default::default(),
                auth_type: AuthType::Inherit,
                auth_name: String::new(),
                auth_value: String::new(),
                id: "f2".into(),
                path: "A / B".into(),
                extra: BTreeMap::new(),
            },
        ],
        requests: vec![
            req("r1", "R1", "A"),
            req("r2", "R2", "A / B"),
            req("r3", "R3", ""),
        ],
        variables: BTreeMap::from([("v".into(), "1".into())]),
        extra: BTreeMap::from([("keep".into(), json!(true))]),
    }
}

fn ws() -> Workspace {
    Workspace {
        collections: vec![col()],
        environments: vec![Environment {
            id: "e1".into(),
            name: "Env".into(),
            variables: BTreeMap::new(),
            extra: BTreeMap::new(),
        }],
        active_environment: "e1".into(),
        extra: BTreeMap::new(),
    }
}

#[test]
fn collection_crud_preserves_order_and_ids() {
    let mut ws = ws();
    let c2 = ws.create_collection("Nova").unwrap();
    assert_eq!(ws.collections.len(), 2);
    assert_eq!(ws.collections[1].id, c2);
    ws.rename_collection(&c2, "Renomeada").unwrap();
    assert_eq!(ws.collections[1].name, "Renomeada");
    ws.move_collection(&c2, 0).unwrap();
    assert_eq!(ws.collections[0].id, c2);
    assert_eq!(ws.collections[1].id, "c1");

    let dup = ws.duplicate_collection("c1").unwrap();
    assert_eq!(ws.collections[1].id, "c1");
    assert_eq!(ws.collections[2].id, dup);
    assert_ne!(dup, "c1");
    assert_eq!(ws.collections[2].name, "Coleção (cópia)");
    assert_ne!(ws.collections[2].requests[0].id, "r1");
    assert_ne!(ws.collections[2].folders[0].id, "f1");
    assert_eq!(ws.collections[2].folders[0].path, "A");
    assert_eq!(ws.collections[2].requests[0].folder, "A");
    assert_eq!(ws.collections[2].variables.get("v").unwrap(), "1");
    assert_eq!(ws.collections[2].extra.get("keep"), Some(&json!(true)));

    ws.delete_collection(&c2).unwrap();
    assert!(ws.collections.iter().all(|c| c.id != c2));
}

#[test]
fn folder_rename_move_updates_descendants_without_prefix_collision() {
    let mut ws = ws();
    ws.collections[0].folders.push(Folder {
        headers: String::new(),
        variables: Default::default(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "f_ab".into(),
        path: "AB".into(),
        extra: BTreeMap::new(),
    });
    ws.collections[0].requests.push(req("r_ab", "RAB", "AB"));

    ws.rename_folder("f1", "A2").unwrap();
    let c = &ws.collections[0];
    assert_eq!(c.folders.iter().find(|f| f.id == "f1").unwrap().path, "A2");
    assert_eq!(
        c.folders.iter().find(|f| f.id == "f2").unwrap().path,
        "A2 / B"
    );
    assert_eq!(
        c.requests.iter().find(|r| r.id == "r1").unwrap().folder,
        "A2"
    );
    assert_eq!(
        c.requests.iter().find(|r| r.id == "r2").unwrap().folder,
        "A2 / B"
    );
    // prefix-like name untouched
    assert_eq!(
        c.folders.iter().find(|f| f.id == "f_ab").unwrap().path,
        "AB"
    );
    assert_eq!(
        c.requests.iter().find(|r| r.id == "r_ab").unwrap().folder,
        "AB"
    );
}

#[test]
fn folder_move_to_other_collection_and_position_preserves_ids() {
    let mut ws = ws();
    ws.collections.push(Collection {
        headers: String::new(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "c2".into(),
        name: "Destino".into(),
        folders: vec![Folder {
            headers: String::new(),
            variables: Default::default(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: "f0".into(),
            path: "Z".into(),
            extra: BTreeMap::new(),
        }],
        requests: vec![],
        variables: BTreeMap::new(),
        extra: BTreeMap::new(),
    });

    ws.move_folder("f1", "c2", Some("Z".into()), Some(0))
        .unwrap();
    let src = &ws.collections[0];
    assert!(src.folders.iter().all(|f| f.id != "f1" && f.id != "f2"));
    assert!(src.requests.iter().all(|r| r.id != "r1" && r.id != "r2"));
    let dst = &ws.collections[1];
    assert_eq!(dst.folders[0].id, "f1");
    assert_eq!(dst.folders[0].path, "Z / A");
    assert_eq!(dst.folders[1].id, "f2");
    assert_eq!(dst.folders[1].path, "Z / A / B");
    assert_eq!(dst.folders[2].id, "f0");
    let moved = dst.requests.iter().find(|r| r.id == "r1").unwrap();
    assert_eq!(moved.folder, "Z / A");
    let moved2 = dst.requests.iter().find(|r| r.id == "r2").unwrap();
    assert_eq!(moved2.folder, "Z / A / B");
}

#[test]
fn folder_duplicate_copies_content_and_generates_new_ids() {
    let mut ws = ws();
    let new_root = ws.duplicate_folder("f1").unwrap();
    let c = &ws.collections[0];
    assert!(c.folders.iter().any(|f| f.id == "f1" && f.path == "A"));
    let dup = c.folders.iter().find(|f| f.id == new_root).unwrap();
    assert_eq!(dup.path, "A (cópia)");
    let dup_child = c
        .folders
        .iter()
        .find(|f| f.path == "A (cópia) / B")
        .unwrap();
    assert_ne!(dup_child.id, "f2");
    let req_copy = c.requests.iter().find(|r| r.folder == "A (cópia)").unwrap();
    assert_ne!(req_copy.id, "r1");
    assert_eq!(req_copy.name, "R1");
    let req_copy2 = c
        .requests
        .iter()
        .find(|r| r.folder == "A (cópia) / B")
        .unwrap();
    assert_ne!(req_copy2.id, "r2");
}

#[test]
fn folder_delete_removes_descendants_and_requests() {
    let mut ws = ws();
    ws.delete_folder("f1").unwrap();
    let c = &ws.collections[0];
    assert!(c.folders.iter().all(|f| f.id != "f1" && f.id != "f2"));
    assert!(c.requests.iter().all(|r| r.id != "r1" && r.id != "r2"));
    assert!(c.requests.iter().any(|r| r.id == "r3"));
}

#[test]
fn request_crud_move_duplicate_preserves_ids() {
    let mut ws = ws();
    let new_id = ws.create_request("c1", "A", req("", "Nova", "")).unwrap();
    assert!(
        ws.collections[0]
            .requests
            .iter()
            .any(|r| r.id == new_id && r.folder == "A")
    );

    ws.rename_request("r1", "Renomeada").unwrap();
    assert_eq!(ws.collections[0].requests[0].name, "Renomeada");

    let dup = ws.duplicate_request("r1").unwrap();
    assert_eq!(ws.collections[0].requests[1].id, dup);
    assert_eq!(ws.collections[0].requests[1].name, "Renomeada (cópia)");
    assert_eq!(ws.collections[0].requests[0].id, "r1");

    ws.collections.push(Collection {
        headers: String::new(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "c2".into(),
        name: "C2".into(),
        folders: vec![],
        requests: vec![],
        variables: BTreeMap::new(),
        extra: BTreeMap::new(),
    });
    ws.move_request("r1", "c2", "X / Y", Some(0)).unwrap();
    assert!(ws.collections[0].requests.iter().all(|r| r.id != "r1"));
    assert_eq!(ws.collections[1].requests[0].id, "r1");
    assert_eq!(ws.collections[1].requests[0].folder, "X / Y");

    ws.delete_request("r1").unwrap();
    assert!(ws.collections[1].requests.is_empty());
}

#[test]
fn invalid_operations_fail_without_partial_mutation() {
    let mut ws = ws();
    let before = ws.clone();

    assert_eq!(
        ws.rename_collection("missing", "x"),
        Err(OrganizeError::CollectionNotFound)
    );
    assert_eq!(ws.create_folder("c1", ""), Err(OrganizeError::EmptyName));
    assert_eq!(
        ws.create_folder("c1", "A / "),
        Err(OrganizeError::EmptyName)
    );
    assert_eq!(
        ws.create_folder("c1", "A / B / "),
        Err(OrganizeError::EmptyName)
    );
    assert_eq!(
        ws.rename_folder("f2", "A / C"),
        Err(OrganizeError::InvalidFolderName)
    );
    assert_eq!(
        ws.create_folder("c1", "A"),
        Err(OrganizeError::FolderPathConflict)
    );
    assert_eq!(
        ws.move_folder("f1", "c1", Some("A / B".into()), None),
        Err(OrganizeError::FolderMoveIntoItself)
    );
    assert_eq!(
        ws.delete_request("missing"),
        Err(OrganizeError::RequestNotFound)
    );
    assert_eq!(ws, before);

    // ambiguous id
    ws.collections.push(Collection {
        headers: String::new(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "c1".into(),
        name: "dup".into(),
        folders: vec![],
        requests: vec![],
        variables: BTreeMap::new(),
        extra: BTreeMap::new(),
    });
    let before = ws.clone();
    assert_eq!(
        ws.rename_collection("c1", "x"),
        Err(OrganizeError::AmbiguousCollection)
    );
    assert_eq!(ws, before);
}

#[test]
fn drafts_crud_apply_and_cleanup() {
    let mut ws = ws();
    // new request draft
    let mut draft_req = req("new-r", "Draft novo", "A");
    draft_req.body = "body".into();
    ws.save_draft(Draft {
        id: "d1".into(),
        collection_id: Some("c1".into()),
        request: draft_req.clone(),
    })
    .unwrap();
    assert_eq!(ws.list_drafts().unwrap().len(), 1);

    // update
    draft_req.name = "Atualizado".into();
    ws.save_draft(Draft {
        id: "d1".into(),
        collection_id: Some("c1".into()),
        request: draft_req.clone(),
    })
    .unwrap();
    let drafts = ws.list_drafts().unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].request.name, "Atualizado");

    // apply creates request
    ws.apply_draft("d1").unwrap();
    assert!(ws.list_drafts().unwrap().is_empty());
    assert!(
        ws.collections[0]
            .requests
            .iter()
            .any(|r| r.id == "new-r" && r.name == "Atualizado")
    );

    // existing request draft
    let mut edited = ws.collections[0].requests[0].clone();
    edited.name = "Editado".into();
    ws.save_draft(Draft {
        id: "d2".into(),
        collection_id: None,
        request: edited,
    })
    .unwrap();
    ws.apply_draft("d2").unwrap();
    assert_eq!(ws.collections[0].requests[0].name, "Editado");
    assert_eq!(ws.collections[0].requests[0].id, "r1");

    // discard
    let mut d = req("r2", "x", "");
    d.name = "x".into();
    ws.save_draft(Draft {
        id: "d3".into(),
        collection_id: Some("c1".into()),
        request: d,
    })
    .unwrap();
    ws.discard_draft("d3").unwrap();
    assert!(ws.list_drafts().unwrap().is_empty());
    assert_eq!(ws.discard_draft("d3"), Err(OrganizeError::DraftNotFound));
}

#[test]
fn deleting_request_or_collection_removes_related_recognized_drafts_only() {
    let mut ws = ws();
    // recognized draft tied to r2 and another tied to collection c1
    ws.save_draft(Draft {
        id: "d-r2".into(),
        collection_id: Some("c1".into()),
        request: req("r2", "R2 draft", "A"),
    })
    .unwrap();
    ws.save_draft(Draft {
        id: "d-new".into(),
        collection_id: Some("c1".into()),
        request: req("new", "Novo", ""),
    })
    .unwrap();
    // unknown draft entry preserved
    ws.extra.insert("drafts".into(), json!([
        {"id":"d-r2","collection_id":"c1","request": {"id":"r2","name":"R2 draft","method":"GET","url":"u","headers":"","params":"","body_type":"Nenhum","body":"","auth_type":"Nenhuma","auth_name":"","auth_value":"","folder":"A"}},
        {"id":"d-new","collection_id":"c1","request": {"id":"new","name":"Novo","method":"GET","url":"u","headers":"","params":"","body_type":"Nenhum","body":"","auth_type":"Nenhuma","auth_name":"","auth_value":"","folder":""}},
        {"unknown": true}
    ]));

    ws.delete_request("r2").unwrap();
    let drafts = ws.list_drafts().unwrap();
    assert!(drafts.iter().all(|d| d.id != "d-r2"));
    assert!(drafts.iter().any(|d| d.id == "d-new"));
    // unknown preserved
    let raw = ws.extra.get("drafts").unwrap().as_array().unwrap();
    assert!(raw.iter().any(|v| v.get("unknown") == Some(&json!(true))));

    // deleting collection removes drafts targeting collection
    ws.delete_collection("c1").unwrap();
    let raw = ws.extra.get("drafts").unwrap().as_array().unwrap();
    assert!(
        raw.iter()
            .all(|v| v.get("id").and_then(|x| x.as_str()) != Some("d-new"))
    );
    assert!(raw.iter().any(|v| v.get("unknown") == Some(&json!(true))));
}

#[test]
fn invalid_drafts_shape_errors_without_overwrite() {
    let mut ws = ws();
    ws.extra.insert("drafts".into(), json!({"oops": true}));
    let before = ws.clone();
    assert_eq!(ws.list_drafts(), Err(OrganizeError::InvalidDrafts));
    assert_eq!(ws, before);
}

#[test]
fn round_trip_preserves_new_folder_and_drafts() {
    let mut ws = ws();
    ws.save_draft(Draft {
        id: "d1".into(),
        collection_id: Some("c1".into()),
        request: req("r1", "R1", "A"),
    })
    .unwrap();
    let dir = tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    ws.save(&path).unwrap();
    let loaded = Workspace::load(&path).unwrap();
    assert_eq!(loaded.collections[0].folders.len(), 2);
    assert_eq!(loaded.collections[0].folders[0].path, "A");
    assert_eq!(loaded.list_drafts().unwrap().len(), 1);
    // stable round trip
    loaded.save(&path).unwrap();
    let loaded2 = Workspace::load(&path).unwrap();
    assert_eq!(loaded, loaded2);
}

#[test]
fn move_folder_reorders_within_same_parent() {
    let mut ws = ws();
    let before = ws.clone();
    ws.collections[0].folders.push(Folder {
        headers: String::new(),
        variables: Default::default(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "f3".into(),
        path: "C".into(),
        extra: BTreeMap::new(),
    });
    ws.move_folder("f1", "c1", None, Some(2)).unwrap();
    let paths: Vec<_> = ws.collections[0]
        .folders
        .iter()
        .map(|f| (f.id.as_str(), f.path.as_str()))
        .collect();
    assert_eq!(paths, vec![("f2", "A / B"), ("f3", "C"), ("f1", "A")]);
    assert_eq!(ws.collections[0].requests, before.collections[0].requests);
}

#[test]
fn move_collection_uses_final_index_after_removal() {
    let mut ws = ws();
    ws.collections.push(Collection {
        headers: String::new(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "c2".into(),
        name: "B".into(),
        folders: vec![],
        requests: vec![],
        variables: BTreeMap::new(),
        extra: BTreeMap::new(),
    });
    ws.collections.push(Collection {
        headers: String::new(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "c3".into(),
        name: "C".into(),
        folders: vec![],
        requests: vec![],
        variables: BTreeMap::new(),
        extra: BTreeMap::new(),
    });
    ws.move_collection("c1", 2).unwrap();
    let ids: Vec<_> = ws.collections.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, vec!["c2", "c3", "c1"]);
}

#[test]
fn implicit_folders_are_listed_and_block_conflicts() {
    let mut ws = Workspace {
        collections: vec![Collection {
            headers: String::new(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: "c1".into(),
            name: "C".into(),
            folders: vec![],
            requests: vec![req("r1", "R1", "A / B"), req("r2", "R2", "A")],
            variables: BTreeMap::new(),
            extra: BTreeMap::new(),
        }],
        environments: vec![],
        active_environment: String::new(),
        extra: BTreeMap::new(),
    };

    let listed = ws.list_folders("c1").unwrap();
    let paths: Vec<_> = listed.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["A", "A / B"]);

    ws.collections[0].folders.push(Folder {
        headers: String::new(),
        variables: Default::default(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "f1".into(),
        path: "X".into(),
        extra: BTreeMap::new(),
    });
    let before = ws.clone();
    assert_eq!(
        ws.rename_folder("f1", "A"),
        Err(OrganizeError::FolderPathConflict)
    );
    assert_eq!(ws, before);

    let id = ws.create_folder("c1", "A").unwrap();
    let listed = ws.list_folders("c1").unwrap();
    assert_eq!(listed.iter().find(|f| f.path == "A").unwrap().id, id);
}

#[test]
fn ambiguous_draft_unrelated_does_not_block_unrelated_delete() {
    let mut ws = ws();
    ws.extra.insert("drafts".into(), json!([
        {"id":"dup","collection_id":"c1","request": {"id":"r1","name":"R1","method":"GET","url":"u","headers":"","params":"","body_type":"Nenhum","body":"","auth_type":"Nenhuma","auth_name":"","auth_value":"","folder":""}},
        {"id":"dup","collection_id":"c1","request": {"id":"r1","name":"R1b","method":"GET","url":"u","headers":"","params":"","body_type":"Nenhum","body":"","auth_type":"Nenhuma","auth_name":"","auth_value":"","folder":""}},
        {"id":"other","collection_id":"c1","request": {"id":"r3","name":"R3","method":"GET","url":"u","headers":"","params":"","body_type":"Nenhum","body":"","auth_type":"Nenhuma","auth_name":"","auth_value":"","folder":""}}
    ]));
    ws.delete_request("r3").unwrap();
    let raw = ws.extra.get("drafts").unwrap().as_array().unwrap();
    assert_eq!(raw.len(), 2);
    assert!(
        raw.iter()
            .all(|d| d.get("id").and_then(|v| v.as_str()) == Some("dup"))
    );

    let before = ws.clone();
    assert_eq!(ws.apply_draft("dup"), Err(OrganizeError::AmbiguousDraft));
    assert_eq!(ws, before);
}

#[test]
fn apply_draft_reports_ambiguous_request_target() {
    let mut ws = ws();
    ws.collections[0]
        .requests
        .push(req("r1", "R1 duplicada", "A"));
    ws.save_draft(Draft {
        id: "d1".into(),
        collection_id: Some("c1".into()),
        request: req("r1", "Novo", ""),
    })
    .unwrap();
    let before = ws.clone();
    assert_eq!(ws.apply_draft("d1"), Err(OrganizeError::AmbiguousRequest));
    assert_eq!(ws, before);
}

#[test]
fn create_request_rejects_empty_name_and_existing_id() {
    let mut ws = ws();
    let before = ws.clone();
    let mut bad = req("", "", "A");
    bad.name = "   ".into();
    assert_eq!(
        ws.create_request("c1", "A", bad),
        Err(OrganizeError::EmptyName)
    );
    assert_eq!(ws, before);

    let before = ws.clone();
    let dup = req("r1", "Duplicada", "A");
    assert_eq!(
        ws.create_request("c1", "A", dup),
        Err(OrganizeError::AmbiguousRequest)
    );
    assert_eq!(ws, before);
}

#[test]
fn duplicate_folder_returns_root_copy_id() {
    let mut ws = ws();
    ws.collections[0].folders = vec![
        Folder {
            headers: String::new(),
            variables: Default::default(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: "child".into(),
            path: "A / B".into(),
            extra: BTreeMap::new(),
        },
        Folder {
            headers: String::new(),
            variables: Default::default(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: "root".into(),
            path: "A".into(),
            extra: BTreeMap::new(),
        },
    ];
    ws.collections[0].requests = vec![req("r1", "R1", "A"), req("r2", "R2", "A / B")];
    let new_root = ws.duplicate_folder("root").unwrap();
    let copied = ws.collections[0]
        .folders
        .iter()
        .find(|f| f.id == new_root)
        .unwrap();
    assert_eq!(copied.path, "A (cópia)");
}

#[test]
fn save_draft_preserves_unknown_keys() {
    let mut ws = ws();
    ws.extra.insert("drafts".into(), json!([
        {"id":"d1","collection_id":"c1","keep_me": {"nested": true}, "request": {"id":"r1","name":"R1","method":"GET","url":"u","headers":"","params":"","body_type":"Nenhum","body":"","auth_type":"Nenhuma","auth_name":"","auth_value":"","folder":""}}
    ]));
    ws.save_draft(Draft {
        id: "d1".into(),
        collection_id: Some("c1".into()),
        request: req("r1", "Atualizado", "A"),
    })
    .unwrap();
    let raw = ws.extra.get("drafts").unwrap().as_array().unwrap();
    assert_eq!(raw[0].get("keep_me"), Some(&json!({"nested": true})));
    assert_eq!(
        raw[0].get("request").unwrap().get("name").unwrap(),
        "Atualizado"
    );
}

#[test]
fn move_folder_across_collections_allows_same_path() {
    let mut ws = ws();
    ws.collections.push(Collection {
        headers: String::new(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "c2".into(),
        name: "Destino".into(),
        folders: vec![],
        requests: vec![],
        variables: BTreeMap::new(),
        extra: BTreeMap::new(),
    });
    ws.move_folder("f1", "c2", None, None).unwrap();
    let dst = &ws.collections[1];
    assert!(dst.folders.iter().any(|f| f.id == "f1" && f.path == "A"));
    assert!(
        dst.folders
            .iter()
            .any(|f| f.id == "f2" && f.path == "A / B")
    );
    let src = &ws.collections[0];
    assert!(src.folders.iter().all(|f| f.id != "f1" && f.id != "f2"));
}

#[test]
fn move_folder_across_collections_allows_descendant_name() {
    let mut ws = ws();
    ws.collections.push(Collection {
        headers: String::new(),
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        id: "c2".into(),
        name: "Destino".into(),
        folders: vec![Folder {
            headers: String::new(),
            variables: Default::default(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            id: "fA".into(),
            path: "A".into(),
            extra: BTreeMap::new(),
        }],
        requests: vec![],
        variables: BTreeMap::new(),
        extra: BTreeMap::new(),
    });
    ws.move_folder("f1", "c2", Some("A".into()), None).unwrap();
    let dst = &ws.collections[1];
    assert!(
        dst.folders
            .iter()
            .any(|f| f.id == "f1" && f.path == "A / A")
    );
    assert!(
        dst.folders
            .iter()
            .any(|f| f.id == "f2" && f.path == "A / A / B")
    );
}

#[test]
fn apply_draft_preserves_current_folder_after_rename() {
    let mut ws = ws();
    let mut draft = ws.collections[0].requests[0].clone();
    draft.name = "Editado".into();
    draft.folder = "A".into();
    ws.save_draft(Draft {
        id: "d1".into(),
        collection_id: Some("c1".into()),
        request: draft,
    })
    .unwrap();

    ws.rename_folder("f1", "Renomeada").unwrap();
    ws.apply_draft("d1").unwrap();

    let req = ws.collections[0]
        .requests
        .iter()
        .find(|r| r.id == "r1")
        .unwrap();
    assert_eq!(req.name, "Editado");
    assert_eq!(req.folder, "Renomeada");
}

#[test]
fn apply_draft_preserves_current_folder_after_move_request() {
    let mut ws = ws();
    let mut draft = ws.collections[0].requests[0].clone();
    draft.name = "Editado".into();
    draft.folder = "A".into();
    ws.save_draft(Draft {
        id: "d1".into(),
        collection_id: Some("c1".into()),
        request: draft,
    })
    .unwrap();

    ws.move_request("r1", "c1", "Movida", None).unwrap();
    ws.apply_draft("d1").unwrap();

    let req = ws.collections[0]
        .requests
        .iter()
        .find(|r| r.id == "r1")
        .unwrap();
    assert_eq!(req.name, "Editado");
    assert_eq!(req.folder, "Movida");
}

/// `c1` e `c2` com requisições diferentes sob o mesmo ID `r1`.
fn ws_with_r1_also_in_c2() -> Workspace {
    let mut ws = ws();
    ws.collections.push(Collection {
        headers: String::new(),
        id: "c2".into(),
        name: "C2".into(),
        requests: vec![req("r1", "R1 em c2", "X")],
        folders: vec![],
        auth_type: Default::default(),
        auth_name: String::new(),
        auth_value: String::new(),
        variables: Default::default(),
        extra: BTreeMap::new(),
    });
    ws
}

fn save_drafts(ws: &mut Workspace, drafts: &[(&str, Option<&str>, &str)]) {
    for &(draft_id, collection_id, request_id) in drafts {
        ws.save_draft(Draft {
            id: draft_id.into(),
            collection_id: collection_id.map(Into::into),
            request: req(request_id, &format!("Rascunho {draft_id}"), ""),
        })
        .unwrap();
    }
}

fn draft_ids(ws: &Workspace) -> Vec<String> {
    ws.list_drafts()
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect()
}

#[test]
fn deleting_collection_drops_draft_of_deleted_target_even_with_same_id_elsewhere() {
    let mut ws = ws_with_r1_also_in_c2();
    save_drafts(
        &mut ws,
        &[
            ("d1", Some("c1"), "r1"),
            ("d2", Some("c2"), "r1"),
            ("d3", None, "r1"),
            ("d4", Some("c2"), "nova"),
            ("d5", Some("c1"), "outra-nova"),
        ],
    );

    ws.delete_collection("c1").unwrap();
    assert_eq!(draft_ids(&ws), vec!["d2", "d3", "d4"]);

    let before = ws.clone();
    assert_eq!(ws.apply_draft("d1"), Err(OrganizeError::DraftNotFound));
    assert_eq!(ws, before);

    ws.apply_draft("d2").unwrap();
    assert_eq!(ws.collections[0].id, "c2");
    assert_eq!(ws.collections[0].requests[0].name, "Rascunho d2");
    assert_eq!(ws.collections[0].requests[0].folder, "X");
}

#[test]
fn deleting_folder_drops_draft_of_deleted_target_even_with_same_id_elsewhere() {
    let mut ws = ws_with_r1_also_in_c2();
    save_drafts(
        &mut ws,
        &[
            ("d1", Some("c1"), "r1"),
            ("d2", Some("c1"), "r2"),
            ("d3", Some("c2"), "r1"),
        ],
    );

    ws.delete_folder("f1").unwrap();
    assert_eq!(draft_ids(&ws), vec!["d3"]);

    ws.apply_draft("d3").unwrap();
    assert_eq!(ws.collections[1].requests[0].name, "Rascunho d3");
}

#[test]
fn deleting_in_one_collection_keeps_draft_linked_to_another() {
    let mut ws = ws_with_r1_also_in_c2();
    save_drafts(&mut ws, &[("d1", Some("c2"), "r1")]);

    ws.delete_folder("f1").unwrap();
    assert_eq!(draft_ids(&ws), vec!["d1"]);

    ws.delete_collection("c1").unwrap();
    assert_eq!(draft_ids(&ws), vec!["d1"]);
}

#[test]
fn move_folder_places_folder_before_descendants_when_changing_parent() {
    let mut ws = ws_with_folders(
        &[
            ("fac", "A / C"),
            ("fab", "A / B"),
            ("fz", "Z"),
            ("fa", "A"),
            ("fy", "Y"),
        ],
        vec![
            req("r1", "R1", "A / B"),
            req("r2", "R2", "Z"),
            req("r3", "R3", "A"),
        ],
    );

    ws.move_folder("fa", "c1", Some("Z".into()), Some(1))
        .unwrap();
    let c = &ws.collections[0];
    let folders: Vec<_> = c
        .folders
        .iter()
        .map(|f| (f.id.as_str(), f.path.as_str()))
        .collect();
    assert_eq!(
        folders,
        vec![
            ("fz", "Z"),
            ("fa", "Z / A"),
            ("fac", "Z / A / C"),
            ("fab", "Z / A / B"),
            ("fy", "Y"),
        ]
    );
    let requests: Vec<_> = c
        .requests
        .iter()
        .map(|r| (r.id.as_str(), r.folder.as_str()))
        .collect();
    assert_eq!(
        requests,
        vec![("r2", "Z"), ("r1", "Z / A / B"), ("r3", "Z / A")]
    );
}

#[test]
fn move_folder_places_folder_before_descendants_in_other_collection() {
    let mut ws = ws_with_folders(&[("fab", "A / B"), ("fa", "A")], vec![]);
    let c2 = ws.create_collection("C2").unwrap();
    ws.create_folder(&c2, "Z").unwrap();

    ws.move_folder("fa", &c2, None, Some(0)).unwrap();
    assert!(ws.collections[0].folders.is_empty());
    let paths: Vec<_> = ws.collections[1]
        .folders
        .iter()
        .map(|f| f.path.as_str())
        .collect();
    assert_eq!(paths, vec!["A", "A / B", "Z"]);
}

#[test]
fn create_folder_declares_listed_implicit_path_without_normalizing() {
    let mut ws = ws_with_folders(&[], vec![req("r1", "R1", " A "), req("r2", "R2", " B / C")]);

    // O ancestral implícito de " B / C" é listado como " B".
    for path in [" A ", " B"] {
        let id = ws.create_folder("c1", path).unwrap();
        let listed = ws.list_folders("c1").unwrap();
        assert_eq!(listed.iter().find(|f| f.path == path).unwrap().id, id);
        assert!(listed.iter().all(|f| f.path != path.trim()));
    }
    assert_eq!(
        ws.create_folder("c1", " A "),
        Err(OrganizeError::FolderPathConflict)
    );

    // Texto que não é um caminho listado continua normalizado.
    ws.create_folder("c1", " Nova ").unwrap();
    assert!(ws.collections[0].folders.iter().any(|f| f.path == "Nova"));
}

#[test]
fn create_folder_rejects_listed_path_with_blank_segment() {
    let mut ws = ws_with_folders(&[], vec![req("r1", "R1", " "), req("r2", "R2", "A /  ")]);

    for path in [" ", "A /  "] {
        let listed = ws.list_folders("c1").unwrap();
        assert!(listed.iter().any(|f| f.path == path));
        assert_eq!(ws.create_folder("c1", path), Err(OrganizeError::EmptyName));
    }
    assert!(ws.collections[0].folders.is_empty());
}

#[test]
fn request_and_folder_operations_keep_the_spaces_of_existing_folders() {
    let mut ws = ws_with_folders(&[("fx", "X")], vec![req("r1", "R1", "")]);
    let c2 = ws.create_collection("C2").unwrap();
    ws.create_request(&c2, " A ", req("seed", "Seed", ""))
        .unwrap();
    // A pasta ainda não existia: o nome digitado é normalizado.
    assert_eq!(ws.collections[1].requests[0].folder, "A");
    ws.collections[1].requests[0].folder = " A / B ".into();
    // Mesmo que uma requisição antiga cite " ", texto em branco continua indicando a raiz.
    ws.create_request(&c2, "", req("branco", "Branco", ""))
        .unwrap();
    ws.collections[1].requests[1].folder = " ".into();

    // Pasta listada, ancestral listado e subpasta nova sob ele.
    for (typed, expected) in [
        (" A / B ", " A / B "),
        (" A", " A"),
        (" A /  Nova ", " A / Nova"),
        (" Outra ", "Outra"),
        (" ", ""),
        ("   ", ""),
    ] {
        let id = ws.create_request(&c2, typed, req("", "N", "")).unwrap();
        let created = ws.collections[1].requests.iter().find(|r| r.id == id);
        assert_eq!(created.unwrap().folder, expected, "{typed:?}");

        ws.move_request("r1", &c2, typed, None).unwrap();
        let moved = ws.collections[1].requests.iter().find(|r| r.id == "r1");
        assert_eq!(moved.unwrap().folder, expected, "{typed:?}");
    }

    ws.move_folder("fx", &c2, Some(" A".into()), None).unwrap();
    assert!(
        ws.collections[1]
            .folders
            .iter()
            .any(|f| f.id == "fx" && f.path == " A / X")
    );
    ws.create_folder(&c2, " A / Declarada ").unwrap();
    assert!(
        ws.collections[1]
            .folders
            .iter()
            .any(|f| f.path == " A / Declarada")
    );

    let before = ws.clone();
    assert_eq!(
        ws.move_folder("fx", &c2, Some(" A /  ".into()), None),
        Err(OrganizeError::EmptyName)
    );
    assert_eq!(ws, before);
}

#[test]
fn deleting_collection_keeps_draft_of_request_moved_elsewhere() {
    let mut ws = ws();
    let c2 = ws.create_collection("C2").unwrap();
    ws.save_draft(Draft {
        id: "d1".into(),
        collection_id: Some("c1".into()),
        request: req("r1", "Draft", "A"),
    })
    .unwrap();

    ws.move_request("r1", &c2, "", None).unwrap();
    ws.delete_collection("c1").unwrap();
    let drafts = ws.list_drafts().unwrap();
    assert_eq!(drafts.len(), 1);
    assert_eq!(drafts[0].id, "d1");
}

fn ws_with_folders(folders: &[(&str, &str)], requests: Vec<Request>) -> Workspace {
    let mut ws = ws();
    ws.collections[0].folders = folders
        .iter()
        .map(|&(id, path)| Folder {
            headers: String::new(),
            id: id.into(),
            path: path.into(),
            auth_type: Default::default(),
            auth_name: String::new(),
            auth_value: String::new(),
            variables: Default::default(),
            extra: BTreeMap::new(),
        })
        .collect();
    ws.collections[0].requests = requests;
    ws
}

#[test]
fn rename_folder_conflicts_with_existing_declared_or_implicit_destination() {
    let mut ws = ws_with_folders(
        &[("fx", "X"), ("fab", "A / B")],
        vec![req("r1", "R1", "X / B")],
    );

    let before = ws.clone();
    assert_eq!(
        ws.rename_folder("fx", "A"),
        Err(OrganizeError::FolderPathConflict)
    );
    assert_eq!(ws, before);
}

#[test]
fn move_folder_conflicts_with_existing_descendant_of_destination() {
    let mut ws = ws_with_folders(
        &[("fpa", "P / A"), ("fab", "A / B")],
        vec![req("r1", "R1", "P / A / B")],
    );
    let before = ws.clone();
    assert_eq!(
        ws.move_folder("fpa", "c1", None, None),
        Err(OrganizeError::FolderPathConflict)
    );
    assert_eq!(ws, before);

    // Mesma colisão entre coleções.
    let c2 = ws.create_collection("C2").unwrap();
    ws.create_folder(&c2, "A / B").unwrap();
    let before = ws.clone();
    assert_eq!(
        ws.move_folder("fpa", &c2, None, None),
        Err(OrganizeError::FolderPathConflict)
    );
    assert_eq!(ws, before);
}

#[test]
fn duplicate_folder_skips_name_with_existing_descendant() {
    let mut ws = ws_with_folders(
        &[("fx", "X"), ("fab", "X (cópia) / B")],
        vec![req("r1", "R1", "X / B")],
    );
    let copy_id = ws.duplicate_folder("fx").unwrap();
    let copy = ws.collections[0]
        .folders
        .iter()
        .find(|f| f.id == copy_id)
        .unwrap();
    assert_eq!(copy.path, "X (cópia 2)");
    assert!(
        ws.collections[0]
            .requests
            .iter()
            .any(|r| r.folder == "X (cópia 2) / B")
    );
}

#[test]
fn move_folder_into_existing_parent_without_collision_is_allowed() {
    let mut ws = ws_with_folders(
        &[("fx", "X"), ("fab", "A / B")],
        vec![req("r1", "R1", "X / B"), req("r2", "R2", "A")],
    );
    ws.move_folder("fx", "c1", Some("A".into()), None).unwrap();
    assert!(
        ws.collections[0]
            .folders
            .iter()
            .any(|f| f.id == "fx" && f.path == "A / X")
    );
    assert!(
        ws.collections[0]
            .requests
            .iter()
            .any(|r| r.id == "r1" && r.folder == "A / X / B")
    );
}

#[test]
fn folder_operations_keep_auth_and_scoped_variables_with_the_subtree() {
    let mut ws = ws();
    let c = &mut ws.collections[0];
    c.folders[0].auth_type = AuthType::ApiHeader;
    c.folders[0].auth_name = "X-Key".into();
    c.folders[0].auth_value = "{{token}}".into();
    c.folders[1]
        .variables
        .insert("token".into(), "sintetico".into());
    c.requests[1].auth_type = AuthType::Inherit;
    c.requests[1].variables.insert("id".into(), "local".into());

    let copy = ws.duplicate_folder("f1").unwrap();
    ws.rename_folder(&copy, "C").unwrap();
    let dest = ws.create_collection("Destino").unwrap();
    ws.move_folder(&copy, &dest, Some("Z".into()), None)
        .unwrap();
    ws.delete_folder("f1").unwrap();
    let request = &ws.collections[1].requests[1];
    assert_eq!(request.folder, "Z / C / B");
    let prepared = ws.prepare(&request.id).unwrap();
    assert_eq!(prepared.url.path(), "/local");
    assert_eq!(prepared.headers[0].0, "x-key");
    assert_eq!(prepared.headers[0].1, "sintetico");
}
