use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::thread;

use myhttp_core::{Migration, MigrationError, Workspace, WorkspaceError, migrate_workspace};
use tempfile::tempdir;

const V1: &[u8] = include_bytes!("fixtures/workspace-v1.json");

#[test]
fn migration_preserves_workspace_data_and_effective_request() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    let mut document: serde_json::Value = serde_json::from_slice(V1).unwrap();
    document["drafts"] =
        serde_json::json!([{"id": "draft", "request": {"url": "https://example.invalid"}}]);
    let original = serde_json::to_vec(&document).unwrap();
    fs::write(&path, &original).unwrap();
    let before = Workspace::load(&path).unwrap().prepare("request").unwrap();

    let Migration::Migrated { backup } = migrate_workspace(&path).unwrap() else {
        panic!("o workspace v1 deveria ser migrado");
    };
    assert_eq!(fs::read(&backup).unwrap(), original);
    for file in [&backup, &path] {
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    let migrated = fs::read(&path).unwrap();
    document["version"] = 2.into();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&migrated).unwrap(),
        document
    );
    let after = Workspace::load(&path).unwrap().prepare("request").unwrap();
    assert_eq!(before.method, after.method);
    assert_eq!(before.url, after.url);
    assert_eq!(before.headers, after.headers);
    assert_eq!(before.body, after.body);
    assert_eq!(migrate_workspace(&path).unwrap(), Migration::AlreadyCurrent);
    assert_eq!(fs::read(&path).unwrap(), migrated);
    assert_eq!(fs::read(&backup).unwrap(), original);
}

#[test]
fn resumes_after_backup_publication_and_serializes_concurrent_migrations() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    let backup = directory.path().join("workspace.json.v1.bak");
    fs::write(&path, V1).unwrap();
    fs::write(&backup, V1).unwrap();
    fs::set_permissions(&backup, fs::Permissions::from_mode(0o600)).unwrap();

    thread::scope(|scope| {
        let first = scope.spawn(|| migrate_workspace(&path).unwrap());
        let second = scope.spawn(|| migrate_workspace(&path).unwrap());
        let results = [first.join().unwrap(), second.join().unwrap()];
        assert!(results.contains(&Migration::Migrated {
            backup: backup.clone()
        }));
        assert!(results.contains(&Migration::AlreadyCurrent));
    });

    assert_eq!(fs::read(&backup).unwrap(), V1);
    assert!(Workspace::load(&backup).unwrap().prepare("request").is_ok());
}

#[test]
fn conflicting_backup_and_unknown_version_leave_existing_files_intact() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    let backup = directory.path().join("workspace.json.v1.bak");
    fs::write(&path, V1).unwrap();
    fs::write(&backup, b"outro backup").unwrap();
    fs::set_permissions(&backup, fs::Permissions::from_mode(0o600)).unwrap();

    assert!(matches!(
        migrate_workspace(&path),
        Err(MigrationError::BackupConflict)
    ));
    assert_eq!(fs::read(&path).unwrap(), V1);
    assert_eq!(fs::read(&backup).unwrap(), b"outro backup");

    let unknown = br#"{"version":9}"#;
    fs::write(&path, unknown).unwrap();
    assert!(matches!(
        migrate_workspace(&path),
        Err(MigrationError::Workspace(WorkspaceError::Version(9)))
    ));
    assert_eq!(fs::read(&path).unwrap(), unknown);
    assert_eq!(fs::read(&backup).unwrap(), b"outro backup");
}

#[test]
fn save_and_migrate_share_lock_and_preserve_drafts() {
    let directory = tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    let mut document: serde_json::Value = serde_json::from_slice(V1).unwrap();
    document["drafts"] = serde_json::json!([{"id": "draft-1", "title": "Rascunho"}]);
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();

    let Migration::Migrated { .. } = migrate_workspace(&path).unwrap() else {
        panic!("deveria migrar v1 para v2");
    };
    let mut workspace = Workspace::load(&path).unwrap();
    assert_eq!(workspace.extra["drafts"], document["drafts"]);

    workspace.collections[0].name = "Editada após migração".into();
    workspace.save(&path).unwrap();

    assert_eq!(migrate_workspace(&path).unwrap(), Migration::AlreadyCurrent);
    let reloaded = Workspace::load(&path).unwrap();
    assert_eq!(reloaded, workspace);
    assert_eq!(reloaded.extra["drafts"], document["drafts"]);
}

#[test]
fn saving_an_existing_legacy_workspace_keeps_the_backup_and_nested_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    let original = serde_json::json!({
        "version": 1,
        "collections": [{"id": "c", "name": "C", "variables": {}, "requests": [], "color": "blue"}],
        "environments": [],
        "drafts": [{"name": "draft"}]
    });
    fs::write(&path, original.to_string()).unwrap();
    Workspace::load(&path).unwrap().save(&path).unwrap();
    let result: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(result["version"], 2);
    assert_eq!(result["drafts"], original["drafts"]);
    assert_eq!(result["collections"][0]["color"], "blue");
    let backup = fs::read(dir.path().join("workspace.json.v1.bak")).unwrap();
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&backup).unwrap(),
        original
    );
}
