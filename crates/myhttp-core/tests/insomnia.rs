use std::collections::BTreeSet;

use myhttp_core::{
    AuthType, BodyType, Collection, Environment, ExportLoss, Folder, ImportIssue, ImportNote,
    ImportedItem, InsomniaError, InsomniaImport, NoteScope, PreparedRequest, Request, Upload,
    UploadField, Workspace, export_insomnia, import_insomnia,
};
use serde_json::{Value, json};

const FIXTURE: &[u8] = include_bytes!("fixtures/insomnia-v4.json");

fn note(scope: NoteScope, path: &str, issue: ImportIssue) -> ImportNote {
    ImportNote {
        scope,
        path: path.to_owned(),
        issue,
    }
}

fn import(resources: Value) -> InsomniaImport {
    let data = json!({"_type": "export", "__export_format": 4, "resources": resources});
    import_insomnia(&serde_json::to_vec(&data).unwrap()).unwrap()
}

fn workspace_of(import: &InsomniaImport) -> Workspace {
    let mut workspace = Workspace::default();
    for item in &import.items {
        match item {
            ImportedItem::Collection(collection) => workspace.collections.push(collection.clone()),
            ImportedItem::Environment(environment) => {
                workspace.environments.push(environment.clone());
            }
        }
    }
    workspace
}

fn activate(workspace: &mut Workspace, name: &str) {
    workspace.active_environment = workspace
        .environments
        .iter()
        .find(|environment| environment.name == name)
        .unwrap()
        .id
        .clone();
}

fn prepare(workspace: &Workspace, name: &str) -> PreparedRequest {
    let request = workspace
        .collections
        .iter()
        .flat_map(|collection| &collection.requests)
        .find(|request| request.name == name)
        .unwrap();
    workspace.prepare(&request.id).unwrap()
}

fn header<'a>(request: &'a PreparedRequest, name: &str) -> Option<&'a str> {
    request
        .headers
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.to_str().unwrap())
}

fn names(requests: &[Request]) -> Vec<&str> {
    requests
        .iter()
        .map(|request| request.name.as_str())
        .collect()
}

fn paths(folders: &[Folder]) -> Vec<&str> {
    folders.iter().map(|folder| folder.path.as_str()).collect()
}

/// Sem IDs, com as requisições agrupadas por pasta: só a ordem entre irmãs importa.
fn comparable(mut workspace: Workspace) -> Workspace {
    for collection in &mut workspace.collections {
        collection.id.clear();
        collection
            .folders
            .iter_mut()
            .for_each(|folder| folder.id.clear());
        collection
            .requests
            .iter_mut()
            .for_each(|request| request.id.clear());
        collection
            .requests
            .sort_by(|left, right| left.folder.cmp(&right.folder));
    }
    workspace
        .environments
        .iter_mut()
        .for_each(|environment| environment.id.clear());
    workspace
}

fn reimport(workspace: &Workspace) -> InsomniaImport {
    let export = export_insomnia(workspace);
    import_insomnia(&serde_json::to_vec(&export.document).unwrap()).unwrap()
}

#[test]
fn request_scripts_are_kept_commented_and_blank_ones_do_not_warn() {
    let data = json!({
        "_type": "export",
        "__export_format": 4,
        "resources": [
            {"_id": "wrk", "_type": "workspace", "name": "Loja"},
            {
                "_id": "req_a", "_type": "request", "parentId": "wrk", "name": "Com script",
                "method": "GET", "url": "https://example.com",
                "preRequestScript": "const a = 1;\nb();", "afterResponseScript": "  \n"
            },
            {
                "_id": "req_b", "_type": "request", "parentId": "wrk", "name": "Vazio",
                "method": "GET", "url": "https://example.com",
                "preRequestScript": " ", "afterResponseScript": ""
            }
        ]
    });
    let imported = import_insomnia(&serde_json::to_vec(&data).unwrap()).unwrap();
    assert_eq!(
        imported.notes,
        [note(
            NoteScope::Request,
            "Com script",
            ImportIssue::DisabledScripts
        )]
    );
    let ImportedItem::Collection(collection) = &imported.items[0] else {
        panic!("coleção esperada");
    };
    let with_script = &collection.requests[0];
    assert_eq!(with_script.name, "Com script");
    assert_eq!(with_script.script_before, "// const a = 1;\n// b();");
    assert!(with_script.script_after.is_empty());
    let blank = &collection.requests[1];
    assert!(blank.script_before.is_empty());
    assert!(blank.script_after.is_empty());
}

#[test]
fn fixture_keeps_tree_environments_and_basic_auth_related() {
    let imported = import_insomnia(FIXTURE).unwrap();
    assert_eq!(
        imported.notes,
        [
            note(NoteScope::Folder, "Pedidos / Admin", ImportIssue::Scripts),
            note(
                NoteScope::Folder,
                "Pedidos / Admin",
                ImportIssue::FolderHeaders(1)
            ),
            note(
                NoteScope::Request,
                "Pedidos / Admin / Criar",
                ImportIssue::DisabledScripts
            ),
            note(
                NoteScope::Request,
                "OAuth",
                ImportIssue::UnsupportedAuth("oauth2")
            ),
            note(
                NoteScope::Request,
                "Envio",
                ImportIssue::UnsupportedBody("form-data com arquivo")
            ),
            note(NoteScope::Request, "Modelo", ImportIssue::TemplateTag),
            note(
                NoteScope::Request,
                "Modelo",
                ImportIssue::TemplateExpression
            ),
            note(
                NoteScope::Collection,
                "RPC",
                ImportIssue::UnsupportedResource("gRPC")
            ),
            note(
                NoteScope::Environment,
                "Base Environment",
                ImportIssue::NonTextValues(1)
            ),
        ]
    );
    let text: Vec<String> = imported.notes.iter().map(ToString::to_string).collect();
    assert!(!text.join("\n").contains("SEGREDO"));
    assert!(!format!("{imported:?}").contains("SEGREDO"));

    let mut workspace = workspace_of(&imported);
    let [collection] = workspace.collections.as_slice() else {
        panic!("uma coleção esperada");
    };
    assert_eq!(collection.name, "Loja sintética");
    assert_eq!(collection.auth_type, AuthType::Inherit);
    assert_eq!(collection.variables["limite"], "10");
    assert_eq!(paths(&collection.folders), ["Pedidos", "Pedidos / Admin"]);
    assert_eq!(collection.folders[0].variables["versao"], "v2");
    assert_eq!(collection.folders[0].auth_type, AuthType::Basic);
    assert_eq!(collection.folders[0].auth_name, "{{usuario}}");
    assert_eq!(collection.folders[0].auth_value, "{{senha}}");
    assert_eq!(collection.folders[1].auth_type, AuthType::Inherit);
    assert_eq!(
        names(&collection.requests),
        [
            "Listar",
            "Criar",
            "Público",
            "Formulário",
            "Chave",
            "OAuth",
            "Envio",
            "Nota XML",
            "Modelo"
        ]
    );
    assert_eq!(collection.requests[1].folder, "Pedidos / Admin");
    assert_eq!(collection.requests[8].url, "{{base_url}}/{% uuid 'v4' %}");
    assert_eq!(
        collection.requests[8].headers,
        "X-Maiusculo: {{ _.base_url | upper }}"
    );
    let environments: Vec<_> = workspace
        .environments
        .iter()
        .map(|environment| environment.name.as_str())
        .collect();
    assert_eq!(environments, ["Local", "Produção"]);
    assert_eq!(
        collection.requests[0].params,
        "pagina={{pagina}}\n# debug=SEGREDO-parametro"
    );
    assert_eq!(collection.requests[3].body, "a=1\n# b=SEGREDO-campo");
    let saved = serde_json::to_string(&workspace.collections).unwrap();
    // O script de pasta não é guardado; o da requisição fica comentado.
    assert!(saved.contains("// SCRIPT-depois"), "script comentado");
    for absent in ["SCRIPT-pasta", "SEGREDO-oauth", "SEGREDO-arquivo"] {
        assert!(!saved.contains(absent), "{absent}");
    }

    activate(&mut workspace, "Local");
    let list = prepare(&workspace, "Listar");
    assert_eq!(list.url.as_str(), "http://localhost:8080/pedidos?pagina=1");
    assert_eq!(header(&list, "x-cliente"), Some("local"));
    // ana:SEGREDO-senha
    assert_eq!(
        header(&list, "authorization"),
        Some("Basic YW5hOlNFR1JFRE8tc2VuaGE=")
    );
    let create = prepare(&workspace, "Criar");
    assert_eq!(create.url.as_str(), "http://localhost:8080/v2/pedidos/42");
    assert_eq!(
        create.body.as_deref(),
        Some(br#"{"cliente":"local"}"#.as_slice())
    );
    assert_eq!(
        header(&create, "authorization"),
        header(&list, "authorization")
    );
    assert_eq!(
        header(&prepare(&workspace, "Público"), "authorization"),
        None
    );
    assert_eq!(
        header(&prepare(&workspace, "Nota XML"), "content-type"),
        Some("application/xml")
    );
    assert_eq!(header(&prepare(&workspace, "OAuth"), "authorization"), None);

    activate(&mut workspace, "Produção");
    workspace.collections[0].folders[0].auth_type = AuthType::None;
    let list = prepare(&workspace, "Listar");
    assert_eq!(
        list.url.as_str(),
        "https://api.exemplo.invalid/pedidos?pagina=1"
    );
    assert_eq!(header(&list, "x-cliente"), Some("base"));
}

#[test]
fn import_export_import_keeps_collection_folders_environments_and_auth() {
    let first = workspace_of(&import_insomnia(FIXTURE).unwrap());
    let export = export_insomnia(&first);
    assert_eq!(
        export.losses,
        [ExportLoss::TemplateTags, ExportLoss::Scripts]
    );
    assert_eq!(export.document["_type"], "export");
    assert_eq!(export.document["__export_format"], 4);

    let resources = export.document["resources"].as_array().unwrap();
    let find = |name: &str| {
        resources
            .iter()
            .find(|resource| resource["name"] == name)
            .unwrap()
    };
    assert_eq!(find("Listar")["url"], "{{ _.base_url }}/pedidos");
    assert_eq!(
        find("Listar")["headers"][0]["value"],
        "{{ _['nome-cliente'] }}"
    );
    assert_eq!(find("Listar")["authentication"], json!({}));
    assert_eq!(find("Público")["authentication"], json!({"type": "none"}));
    assert_eq!(
        find("Pedidos")["authentication"],
        json!({"type": "basic", "username": "{{ _.usuario }}", "password": "{{ _.senha }}"})
    );
    assert_eq!(find("Admin")["parentId"], find("Pedidos")["_id"]);
    assert_eq!(find("Local")["parentId"], find("Base Environment")["_id"]);
    assert_eq!(
        find("Base Environment")["parentId"],
        find("Loja sintética")["_id"]
    );

    // A exportação não leva scripts: a volta é comparada sem eles.
    let mut expected = first.clone();
    for request in expected
        .collections
        .iter_mut()
        .flat_map(|collection| collection.requests.iter_mut())
    {
        request.script_before.clear();
        request.script_after.clear();
    }
    let second = reimport(&first);
    assert_eq!(comparable(workspace_of(&second)), comparable(expected));
}

#[test]
fn missing_and_circular_parents_keep_every_item_at_the_root() {
    let request = |id: &str, parent: &str| json!({"_id": id, "_type": "request", "parentId": parent, "name": id, "url": "x"});
    let group = |id: &str, parent: &str| json!({"_id": id, "_type": "request_group", "parentId": parent, "name": id});
    let environment = |id: &str, parent: &str| json!({"_id": id, "_type": "environment", "parentId": parent, "name": id, "data": {}});
    let imported = import(json!([
        request("dentro", "A"),
        group("S", "S"),
        group("A", "B"),
        group("B", "A"),
        request("solta", "nao-existe"),
        request("sob-requisicao", "solta"),
        environment("e1", "e2"),
        environment("e2", "e1"),
        environment("e3", "nao-existe"),
    ]));
    assert_eq!(
        imported.notes,
        [
            note(NoteScope::Folder, "S", ImportIssue::CircularParent),
            note(NoteScope::Folder, "B", ImportIssue::CircularParent),
            note(NoteScope::Request, "solta", ImportIssue::MissingParent),
            note(
                NoteScope::Request,
                "sob-requisicao",
                ImportIssue::MissingParent
            ),
            note(NoteScope::Environment, "e1", ImportIssue::CircularParent),
            note(NoteScope::Environment, "e2", ImportIssue::CircularParent),
            note(NoteScope::Environment, "e3", ImportIssue::MissingParent),
        ]
    );
    let workspace = workspace_of(&imported);
    let collection = &workspace.collections[0];
    assert_eq!(collection.name, "Coleção importada");
    assert_eq!(paths(&collection.folders), ["S", "B", "B / A"]);
    assert_eq!(
        names(&collection.requests),
        ["dentro", "solta", "sob-requisicao"]
    );
    assert_eq!(collection.requests[0].folder, "B / A");
    assert_eq!(workspace.environments.len(), 3);
}

#[test]
fn long_cycles_and_deep_trees_are_bounded() {
    let group = |index: usize, parent: String| json!({"_id": format!("f{index}"), "_type": "request_group", "parentId": parent, "name": "n"});
    let mut resources = vec![json!({"_id": "w", "_type": "workspace", "name": "Funda"})];
    resources.extend((0..130).map(|index| {
        let parent = if index == 0 {
            "w".to_owned()
        } else {
            format!("f{}", index - 1)
        };
        group(index, parent)
    }));
    resources.push(json!({"_type": "request", "parentId": "f129", "name": "fundo"}));
    let imported = import(Value::Array(resources));
    let issues: Vec<_> = imported.notes.iter().map(|n| n.issue).collect();
    assert_eq!(issues, [ImportIssue::TooDeep]);
    let workspace = workspace_of(&imported);
    assert_eq!(workspace.collections[0].folders.len(), 128);
    assert!(workspace.collections[0].requests.is_empty());

    let cycle = (0..5000).map(|index| group(index, format!("f{}", (index + 1) % 5000)));
    let imported = import(Value::Array(cycle.collect()));
    let issues: Vec<_> = imported.notes.iter().map(|n| n.issue).collect();
    assert_eq!(issues, [ImportIssue::CircularParent, ImportIssue::TooDeep]);
}

#[test]
fn unsupported_values_never_inherit_or_inject() {
    let request = |name: &str, extra: Value| {
        let mut request = json!({
            "_type": "request", "parentId": "f", "name": name, "url": "https://example.com",
            "method": "POST"
        });
        request
            .as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        request
    };
    let auth = |name: &str, value: Value| request(name, json!({"authentication": value}));
    let body = |name: &str, value: Value| request(name, json!({"body": value}));
    let imported = import(json!([
        {"_id": "w", "_type": "workspace", "name": "API"},
        {"_id": "f", "_type": "request_group", "parentId": "w", "name": "P",
         "authentication": {"type": "bearer", "token": "da-pasta"}},
        request("herda", json!({})),
        auth("desativada", json!({"type": "basic", "password": "SEGREDO", "disabled": true})),
        auth("prefixo", json!({"type": "bearer", "token": "SEGREDO", "prefix": "Token"})),
        auth("cookie", json!({"type": "apikey", "value": "SEGREDO", "addTo": "cookie"})),
        auth("desconhecida", json!({"type": "SEGREDO-tipo"})),
        auth("cabecalho", json!({"type": "apikey", "key": "X-K", "value": "v"})),
        body("injecao", json!({"mimeType": "text/csv\r\nX-Injetado: 1", "text": "SEGREDO"})),
        body("graphql", json!({"mimeType": "application/graphql", "text": "SEGREDO"})),
        body("binario", json!({"mimeType": "application/octet-stream", "fileName": "/SEGREDO"})),
        body("csv", json!({"mimeType": "text/csv", "text": "a;b"})),
    ]));
    let unsupported = |name: &str, issue| note(NoteScope::Request, &format!("P / {name}"), issue);
    assert_eq!(
        imported.notes,
        [
            unsupported("desativada", ImportIssue::DisabledAuth),
            unsupported(
                "prefixo",
                ImportIssue::UnsupportedAuth("bearer com prefixo personalizado")
            ),
            unsupported(
                "cookie",
                ImportIssue::UnsupportedAuth("apikey fora do cabeçalho e da URL")
            ),
            unsupported(
                "desconhecida",
                ImportIssue::UnsupportedAuth("tipo desconhecido")
            ),
            unsupported("injecao", ImportIssue::UnsupportedBody("tipo desconhecido")),
            unsupported("graphql", ImportIssue::UnsupportedBody("GraphQL")),
            unsupported("binario", ImportIssue::UnsupportedBody("binário")),
        ]
    );
    let workspace = workspace_of(&imported);
    assert_eq!(
        header(&prepare(&workspace, "herda"), "authorization"),
        Some("Bearer da-pasta")
    );
    for name in ["desativada", "prefixo", "cookie", "desconhecida"] {
        assert_eq!(
            header(&prepare(&workspace, name), "authorization"),
            None,
            "{name}"
        );
    }
    assert_eq!(header(&prepare(&workspace, "cabecalho"), "x-k"), Some("v"));
    let injected = prepare(&workspace, "injecao");
    assert_eq!(header(&injected, "x-injetado"), None);
    assert!(injected.body.is_none());
    let csv = prepare(&workspace, "csv");
    assert_eq!(header(&csv, "content-type"), Some("text/csv"));
    assert_eq!(
        workspace.collections[0].requests[9].body_type,
        BodyType::Text
    );
}

#[test]
fn multiple_workspaces_reimport_item_by_item_and_report_precedence() {
    let imported = import(json!([
        {"_id": "w1", "_type": "workspace", "name": "Um"},
        {"_id": "w2", "_type": "workspace", "name": "Dois"},
        {"_id": "b1", "_type": "environment", "parentId": "w1", "data": {"a": "1"}},
        {"_id": "s1", "_type": "environment", "parentId": "b1", "name": "Dev", "data": {"v": "1"}},
        {"_id": "s2", "_type": "environment", "parentId": "b1", "name": "Dev", "data": {}},
        {"_id": "x", "_type": "environment", "parentId": "w1", "name": "Outro", "data": {}},
        {"_id": "f", "_type": "request_group", "parentId": "w2", "name": "F",
         "environment": {"v": "2"}},
    ]));
    assert_eq!(
        imported.notes,
        [
            note(NoteScope::Folder, "F", ImportIssue::ShadowedVariables(1)),
            note(
                NoteScope::Environment,
                "Dev (2)",
                ImportIssue::RenamedEnvironment
            ),
            note(
                NoteScope::Environment,
                "Outro",
                ImportIssue::ExtraBaseEnvironment
            ),
        ]
    );
    let workspace = workspace_of(&imported);
    assert_eq!(workspace.collections[0].variables["a"], "1");
    assert!(workspace.collections[1].variables.is_empty());
    assert_eq!(paths(&workspace.collections[1].folders), ["F"]);
    assert_eq!(workspace.environments.len(), 3);

    let mut target = Workspace::default();
    for item in &imported.items {
        let id = match item {
            ImportedItem::Environment(environment) => environment.id.clone(),
            ImportedItem::Collection(_) => continue,
        };
        assert!(target.find_duplicates(item).is_empty());
        target
            .apply_import(item, &BTreeSet::from([id]))
            .unwrap()
            .unwrap();
        assert_eq!(target.find_duplicates(item).len(), 1);
    }
}

#[test]
fn rejects_other_formats_with_guidance() {
    for yaml_or_json in [
        "type: collection.insomnia.rest/5.0\nname: Loja\n",
        r#"{"type": "collection.insomnia.rest/5.0"}"#,
    ] {
        let error = import_insomnia(yaml_or_json.as_bytes()).unwrap_err();
        assert_eq!(error, InsomniaError::Version5);
        assert!(error.to_string().contains("JSON v4"));
    }
    assert_eq!(import_insomnia(b"{"), Err(InsomniaError::InvalidJson));
    for other in [
        "[]",
        r#"{"item": []}"#,
        r#"{"_type": "export", "__export_format": 3, "resources": []}"#,
        r#"{"_type": "export", "__export_format": 4}"#,
    ] {
        assert_eq!(
            import_insomnia(other.as_bytes()),
            Err(InsomniaError::UnsupportedFormat),
            "{other}"
        );
    }
}

fn request(name: &str, folder: &str) -> Request {
    Request {
        disabled_inherited_headers: Vec::new(),
        id: name.into(),
        name: name.into(),
        method: "POST".into(),
        url: "https://example.com/{{caminho}}".into(),
        headers: String::new(),
        params: String::new(),
        body_type: BodyType::None,
        body: String::new(),
        upload: None,
        graphql: None,
        auth_type: AuthType::Inherit,
        auth_name: String::new(),
        auth_value: String::new(),
        folder: folder.into(),
        variables: Default::default(),
        script_before: String::new(),
        script_after: String::new(),
        extra: Default::default(),
    }
}

#[test]
fn export_lists_losses_and_keeps_effective_requests() {
    let mut full = request("completa", "A / B");
    full.url = "https://ana:senha@example.com/{{caminho}}?e=a@b".into();
    full.headers = "X-Um: {{caminho}}\n# X-Dois: 2\nsem separador".into();
    full.params = "p=1\n# q=2".into();
    full.body_type = BodyType::Text;
    full.body = "texto".into();
    full.variables.insert("local".into(), "1".into());
    let mut public = request("publica", "");
    public.auth_type = AuthType::None;
    public.body = "guardado".into();
    let collection = Collection {
        headers: String::new(),
        id: "c".into(),
        name: "Principal".into(),
        folders: Vec::new(),
        requests: vec![full, public, request("raiz", "")],
        variables: [("caminho".to_owned(), "x".to_owned())].into(),
        auth_type: AuthType::Basic,
        auth_name: "ana".into(),
        auth_value: "chave".into(),
        extra: Default::default(),
    };
    let mut other = collection.clone();
    other.name = "Outra".into();
    other.requests.clear();
    let workspace = Workspace {
        collections: vec![collection, other],
        environments: vec![Environment {
            id: "e".into(),
            name: "Local".into(),
            variables: [("com.ponto".to_owned(), "1".to_owned())].into(),
            extra: Default::default(),
        }],
        active_environment: "e".into(),
        extra: [("drafts".to_owned(), json!([]))].into(),
    };

    let export = export_insomnia(&workspace);
    assert_eq!(
        export.losses,
        [
            ExportLoss::CollectionAuth,
            ExportLoss::RequestVariables,
            ExportLoss::ActiveEnvironment,
            ExportLoss::SharedEnvironments,
            ExportLoss::ExtraFields,
            ExportLoss::UrlCredentials,
            ExportLoss::IncompatibleLines,
            ExportLoss::InactiveBody,
            ExportLoss::VariableNames,
        ]
    );
    let text = export.document.to_string();
    assert!(!text.contains("senha@"));
    assert!(!text.contains("guardado"));
    let resources = export.document["resources"].as_array().unwrap();
    let full = resources
        .iter()
        .find(|resource| resource["name"] == "completa")
        .unwrap();
    assert_eq!(full["url"], "https://example.com/{{ _.caminho }}?e=a@b");
    assert_eq!(
        full["headers"],
        json!([
            {"name": "X-Um", "value": "{{ _.caminho }}"},
            {"name": "X-Dois", "value": "2", "disabled": true}
        ])
    );
    assert_eq!(full["body"]["mimeType"], "text/plain");

    let again = workspace_of(&reimport(&workspace));
    assert_eq!(paths(&again.collections[0].folders), ["A", "A / B"]);
    assert_eq!(again.environments.len(), 1);
    let basic = Some("Basic YW5hOmNoYXZl");
    assert_eq!(header(&prepare(&again, "completa"), "authorization"), basic);
    assert_eq!(header(&prepare(&again, "raiz"), "authorization"), basic);
    assert_eq!(header(&prepare(&again, "publica"), "authorization"), None);
}

#[test]
fn disabled_rows_make_the_round_trip_with_their_variables() {
    let mut original = request("linhas", "");
    original.headers = "X-Um: a:b\nX-Um: a:b\n# X-Dois: {{ausente}}\nX-Vazio: ".into();
    original.params = "p=1\np=1\n# q={{ausente}}=2\nvazio=\n# # guardado=1".into();
    original.body_type = BodyType::Form;
    original.body = "a=b=c\n# {{ausente}}=\nd=".into();
    let workspace = Workspace {
        collections: vec![Collection {
            headers: String::new(),
            id: "c".into(),
            name: "Principal".into(),
            folders: Vec::new(),
            requests: vec![original.clone()],
            variables: Default::default(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            extra: Default::default(),
        }],
        ..Workspace::default()
    };

    let imported = reimport(&workspace);
    assert!(imported.notes.is_empty(), "{:?}", imported.notes);
    let again = workspace_of(&imported);
    let request = &again.collections[0].requests[0];
    assert_eq!(request.headers, original.headers);
    assert_eq!(request.params, original.params);
    assert_eq!(request.body, original.body);
}

/// Exporta uma requisição com os cabeçalhos e parâmetros dados: devolve as perdas e os pares.
fn export_pairs(headers: &str, params: &str) -> (Vec<ExportLoss>, Value, Value) {
    let mut req = request("pares", "");
    req.headers = headers.into();
    req.params = params.into();
    let workspace = Workspace {
        collections: vec![Collection {
            headers: String::new(),
            id: "c".into(),
            name: "Principal".into(),
            folders: Vec::new(),
            requests: vec![req],
            variables: Default::default(),
            auth_type: AuthType::Inherit,
            auth_name: String::new(),
            auth_value: String::new(),
            extra: Default::default(),
        }],
        ..Workspace::default()
    };
    let export = export_insomnia(&workspace);
    let found = export.document["resources"]
        .as_array()
        .unwrap()
        .iter()
        .find(|resource| resource["name"] == "pares")
        .unwrap();
    (
        export.losses,
        found["headers"].clone(),
        found["parameters"].clone(),
    )
}

#[test]
fn disabled_line_without_equals_exports_its_text_as_a_disabled_name() {
    let (losses, headers, parameters) = export_pairs("", "a=1\n# flag");
    assert!(losses.is_empty(), "{losses:?}");
    assert_eq!(headers, json!([]));
    assert_eq!(
        parameters,
        json!([
            {"name": "a", "value": "1"},
            {"name": "flag", "value": "", "disabled": true}
        ])
    );

    // Cada caso é uma requisição própria: um aviso não esconde o de outro.
    for (headers, params) in [("", "flag"), ("", "# =x"), ("", "# "), ("# X-Flag", "")] {
        let (losses, _, _) = export_pairs(headers, params);
        assert_eq!(
            losses,
            [ExportLoss::IncompatibleLines],
            "{headers} / {params}"
        );
    }
}

#[test]
fn export_warns_when_folder_and_environment_share_a_variable() {
    let mut workspace = workspace_of(&import_insomnia(FIXTURE).unwrap());
    let lost = |workspace: &Workspace| {
        export_insomnia(workspace)
            .losses
            .contains(&ExportLoss::VariablePrecedence)
    };
    assert!(!lost(&workspace));
    workspace.environments[1]
        .variables
        .insert("versao".into(), "v9".into());
    assert!(lost(&workspace));
}

#[test]
fn environments_without_collections_get_a_placeholder() {
    let workspace = Workspace {
        environments: vec![Environment {
            id: "e".into(),
            name: "Só".into(),
            variables: Default::default(),
            extra: Default::default(),
        }],
        ..Workspace::default()
    };
    assert_eq!(
        export_insomnia(&workspace).losses,
        [ExportLoss::PlaceholderCollection]
    );
    let again = workspace_of(&reimport(&workspace));
    assert_eq!(again.environments[0].name, "Só");
    assert!(export_insomnia(&Workspace::default()).losses.is_empty());
}

#[test]
fn export_warns_that_upload_is_unsupported_without_reading_disk() {
    let dir = tempfile::tempdir().unwrap();
    let disk_file = dir.path().join("segredo.bin");
    std::fs::write(&disk_file, b"CONTEUDO-DISCO-INSOMNIA").unwrap();

    let mut req = request("upload", "");
    req.auth_type = AuthType::None;
    req.upload = Some(Upload::Multipart {
        fields: vec![
            UploadField::Text {
                name: "campo".into(),
                value: "VALOR-UPLOAD".into(),
            },
            UploadField::File {
                name: "arquivo".into(),
                path: disk_file.to_string_lossy().into_owned(),
                file_name: None,
                content_type: None,
            },
        ],
    });
    let workspace = Workspace {
        collections: vec![Collection {
            headers: String::new(),
            id: "c".into(),
            name: "Principal".into(),
            folders: Vec::new(),
            requests: vec![req],
            variables: Default::default(),
            auth_type: AuthType::None,
            auth_name: String::new(),
            auth_value: String::new(),
            extra: Default::default(),
        }],
        ..Workspace::default()
    };

    let export = export_insomnia(&workspace);
    assert_eq!(export.losses, [ExportLoss::Upload]);
    let text = export.document.to_string();
    assert!(!text.contains("CONTEUDO-DISCO-INSOMNIA"));
    assert!(!text.contains("VALOR-UPLOAD"));
    assert!(!text.contains("segredo.bin"));
}
