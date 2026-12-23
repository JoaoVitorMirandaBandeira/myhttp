use std::{
    fs,
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
};

use super::*;

mod curl;
mod disabled;
mod empty_values;
mod export;
mod headers;
mod history;
mod import;
mod organize;
mod preview;
mod script_run;
mod scripts;
mod upload;
mod vault;

impl Store {
    /// Salva um formulário direto numa posição, como uma aba sem rascunho recuperado.
    fn save_request(
        &mut self,
        slot: Option<(usize, usize)>,
        form: &Form,
        active: Active,
    ) -> Result<(usize, usize), String> {
        self.save_edit(&edit(slot, form.clone()), active)
            .map(|saved| saved.slot)
    }
}

fn edit(slot: Option<(usize, usize)>, form: Form) -> Edit {
    Edit {
        draft_id: "d1".into(),
        slot,
        request_id: new_id(),
        collection_id: None,
        base: None,
        form,
    }
}

/// Diretório temporário próprio de cada teste.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "myhttp-desktop-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        Self(path)
    }

    fn file(&self) -> PathBuf {
        self.0.join("desktop.json")
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn request_json(id: &str, folder: &str) -> Value {
    json!({
        "id": id, "name": id, "method": "GET", "url": "http://localhost/a",
        "headers": "Accept:application/json\n\nX-Extra:  dois",
        "params": "q=um dois&q=x\nsinal=a+b",
        "body_type": "Nenhum", "body": "guardado",
        "auth_type": "Nenhuma", "auth_name": "", "auth_value": "",
        "folder": folder, "campo_novo": { "de": id }
    })
}

fn document() -> Value {
    json!({
        "version": 2,
        "futuro": [1, 2],
        "active_environment": "e1",
        "collections": [{
            "id": "c1", "name": "Primeira", "variables": {}, "cor": "azul",
            "folders": [{ "id": "f1", "path": "Contas", "icone": "x" }],
            "requests": [request_json("r2", "Contas"), request_json("r1", "")]
        }, {
            "id": "c2", "name": "Segunda", "variables": {}, "requests": []
        }],
        "environments": [{
            "id": "e1", "name": "Local", "dono": "eu",
            "variables": { "baseUrl": "http://localhost" }
        }]
    })
}

fn write(path: &Path, value: &Value) {
    fs::write(path, serde_json::to_vec(value).unwrap()).unwrap();
}

fn open(path: &Path) -> Store {
    let store = Store::open(Some(path.to_owned()));
    assert_eq!(store.load_error(), None);
    store
}

fn form_at(store: &Store, collection: usize, index: usize) -> Form {
    form_from_request(&store.workspace().collections[collection].requests[index])
}

fn query_of(workspace: &Workspace, id: &str) -> String {
    let prepared = workspace.prepare(id).unwrap();
    prepared.url.query().unwrap_or_default().to_owned()
}

#[test]
fn opening_saving_and_reopening_preserves_unknown_fields_and_order() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let before = Workspace::load(&dir.file()).unwrap();
    let mut store = open(&dir.file());

    let mut form = form_at(&store, 0, 1);
    form.name = "Renomeada".into();
    store
        .save_request(Some((0, 1)), &form, Active::Keep)
        .unwrap();

    let mut expected = before.clone();
    expected.collections[0].requests[1].name = "Renomeada".into();
    assert!(open(&dir.file()).workspace() == &expected);
}

#[test]
fn a_new_request_creates_a_collection_when_there_is_none() {
    let dir = TempDir::new();
    write(
        &dir.file(),
        &json!({ "version": 2, "collections": [], "environments": [] }),
    );
    let mut store = open(&dir.file());
    let mut form = form_from_request(&new_request());
    form.url = "http://localhost/novo?a=1".into();
    form.params = vec![Row::new("a", "1")];
    let position = store.save_request(None, &form, Active::Keep).unwrap();
    assert_eq!(position, (0, 0));

    let reopened = open(&dir.file());
    let collection = &reopened.workspace().collections[0];
    assert_eq!(collection.name, "Minha coleção");
    assert_eq!(collection.requests[0].url, "http://localhost/novo?a=1");
    assert!(!collection.requests[0].id.is_empty());
    assert_eq!(reopened.tree()[0].requests, [0]);
}

#[test]
fn untouched_authentication_stays_intact() {
    for kind in [
        AuthType::Inherit,
        AuthType::Basic,
        AuthType::ApiHeader,
        AuthType::ApiQuery,
    ] {
        let mut original = new_request();
        original.auth_type = kind;
        original.auth_name = "usuario".into();
        original.auth_value = "segredo".into();
        let mut form = form_from_request(&original);
        assert_eq!(form.auth, kind);
        form.name = "Outro".into();
        let saved = apply_form(&original, &form).unwrap();
        assert_eq!(saved.auth_type, kind);
        assert_eq!(saved.auth_name, "usuario");
        assert_eq!(saved.auth_value, "segredo");
    }

    // Sem autenticação não grava o token sugerido pela janela.
    let original = new_request();
    let mut form = form_from_request(&original);
    form.name = "Outro".into();
    assert_eq!(apply_form(&original, &form).unwrap().auth_value, "");
    form.auth = AuthType::Bearer;
    let saved = apply_form(&original, &form).unwrap();
    assert_eq!(saved.auth_type, AuthType::Bearer);
    assert_eq!(saved.auth_value, "{{token}}");
}

#[test]
fn replaced_authentication_is_written_again_from_what_the_window_shows() {
    let mut original = new_request();
    original.auth_type = AuthType::Basic;
    original.auth_name = "ana".into();
    original.auth_value = "senha".into();
    for choice in [AuthType::Bearer, AuthType::None] {
        let mut form = form_from_request(&original);
        form.auth = choice;
        let replaced = apply_form(&original, &form).unwrap();
        assert_eq!(replaced.auth_type, choice);
        form.auth = AuthType::Basic;
        let back = apply_form(&replaced, &form).unwrap();
        assert_eq!(back.auth_type, AuthType::Basic);
        assert_eq!(
            (back.auth_name, back.auth_value),
            ("ana".into(), "senha".into())
        );
    }
}

#[test]
fn a_hash_in_a_parameter_value_is_refused_instead_of_dropped() {
    let original = new_request();
    let mut form = form_from_request(&original);
    form.url = "http://localhost/?cor=#fff".into();
    form.params = vec![Row::new("cor", "#fff")];
    assert!(apply_form(&original, &form).is_err());

    // Um fragmento de verdade continua salvo, fora da tabela.
    form.url = "http://localhost/?q=1#topo".into();
    form.params = vec![Row::new("q", "1")];
    let saved = apply_form(&original, &form).unwrap();
    assert_eq!(saved.url, form.url);
    assert_eq!(form_from_request(&saved).params, form.params);
}

#[test]
fn rebuilding_the_url_from_the_table_keeps_the_fragment() {
    for (url, query, expected) in [
        ("/a?q=1#topo", "q=2", "/a?q=2#topo"),
        ("/a#topo", "q=2", "/a?q=2#topo"),
        ("/a?q=1", "q=2", "/a?q=2"),
        ("/a", "q=2", "/a?q=2"),
        ("/a?q=1#topo", "", "/a#topo"),
        ("/a?q=1", "", "/a"),
        ("/a?q=1#topo?x=2", "q=2", "/a?q=2#topo?x=2"),
        ("/a#topo?x=2", "q=2", "/a?q=2#topo?x=2"),
        ("/a#topo?x=2", "", "/a#topo?x=2"),
    ] {
        assert_eq!(url_with_query(url, query), expected, "{url} + {query}");
    }

    // A janela remonta a cada tecla: um `#` digitado num valor não pode virar fragmento.
    let url = ["cor=#", "cor=#f", "cor=%23f"]
        .into_iter()
        .fold("/a?cor=x#topo".to_owned(), |url, query| {
            url_with_query(&url, query)
        });
    assert_eq!(url, "/a?cor=%23f#topo");
}

#[test]
fn line_endings_alone_do_not_rewrite_the_body() {
    let mut original = new_request();
    original.body_type = BodyType::Text;
    original.body = "um\r\ndois".into();
    let mut form = form_from_request(&original);
    form.raw = "um\ndois".into();
    form.name = "Outro".into();
    assert_eq!(apply_form(&original, &form).unwrap().body, original.body);
}

#[test]
fn a_file_that_was_not_read_is_never_overwritten() {
    for bytes in [
        "isto não é JSON",
        r#"{"version": 3, "collections": [], "environments": []}"#,
    ] {
        let dir = TempDir::new();
        fs::write(dir.file(), bytes).unwrap();
        let mut store = Store::open(Some(dir.file()));
        assert!(store.load_error().is_some());
        let form = form_from_request(&new_request());
        assert!(store.save_request(None, &form, Active::Keep).is_err());
        assert!(store.save_active_environment(String::new()).is_err());
        assert_eq!(fs::read_to_string(dir.file()).unwrap(), bytes);
    }
}

#[test]
fn a_file_created_or_changed_after_opening_is_not_overwritten() {
    let dir = TempDir::new();
    let mut store = open(&dir.file());
    write(&dir.file(), &document());
    let bytes = fs::read(dir.file()).unwrap();
    assert!(store.save_active_environment(String::new()).is_err());
    assert_eq!(fs::read(dir.file()).unwrap(), bytes);

    let mut store = open(&dir.file());
    let mut changed = document();
    changed["collections"][0]["name"] = "Outra janela".into();
    write(&dir.file(), &changed);
    let bytes = fs::read(dir.file()).unwrap();
    assert!(store.save_active_environment(String::new()).is_err());
    assert_eq!(fs::read(dir.file()).unwrap(), bytes);
}

#[test]
fn the_first_save_writes_the_examples_and_later_saves_keep_working() {
    let dir = TempDir::new();
    let mut store = open(&dir.file());
    assert!(!dir.file().exists());
    let mut form = form_at(&store, 0, 0);
    assert_eq!(form.params[0].description, "Inclui limites da conta");
    form.name = "Conta".into();
    store
        .save_request(Some((0, 0)), &form, Active::Keep)
        .unwrap();
    store
        .save_request(Some((0, 0)), &form, Active::Keep)
        .unwrap();

    let reopened = open(&dir.file());
    assert_eq!(reopened.workspace().collections[0].requests.len(), 5);
    assert_eq!(form_at(&reopened, 0, 0), form);
}

#[test]
fn a_failed_write_keeps_the_previous_state_and_does_not_duplicate_on_retry() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    // Um diretório no lugar do arquivo de bloqueio faz a gravação falhar.
    let lock = dir.0.join("desktop.json.lock");
    fs::create_dir(&lock).unwrap();
    let form = form_from_request(&new_request());
    assert!(store.save_request(None, &form, Active::Keep).is_err());
    assert_eq!(store.workspace().collections[0].requests.len(), 2);

    fs::remove_dir(&lock).unwrap();
    store.save_request(None, &form, Active::Keep).unwrap();
    assert_eq!(
        open(&dir.file()).workspace().collections[0].requests.len(),
        3
    );
}

#[test]
fn examples_with_a_query_are_not_sent_with_duplicated_parameters() {
    let workspace = demo_workspace();
    let requests = &workspace.collections[0].requests;
    assert_eq!(query_of(&workspace, &requests[0].id), "expand=limites");
    assert_eq!(query_of(&workspace, &requests[2].id), "pagina=1&limite=20");
}

#[test]
fn params_are_shown_in_the_url_without_changing_what_is_sent() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let original = store.workspace().collections[0].requests[0].clone();
    let sent = query_of(store.workspace(), "r2");
    assert_eq!(sent, "q=um+dois%26q%3Dx&sinal=a%2Bb");

    let mut form = form_at(&store, 0, 0);
    assert_eq!(form.url, "http://localhost/a?q=um%20dois%26q=x&sinal=a%2Bb");

    // Mudar só o nome ou só o endereço mantém `params` como estava.
    form.name = "Outro".into();
    let renamed = apply_form(&original, &form).unwrap();
    assert_eq!(renamed.url, original.url);
    assert_eq!(renamed.params, original.params);
    assert_eq!(renamed.headers, original.headers);
    form.url = form.url.replace("/a?", "/b?");
    let moved = apply_form(&original, &form).unwrap();
    assert_eq!(moved.url, "http://localhost/b");
    assert_eq!(moved.params, original.params);

    // Mudar a query leva tudo para a URL, sem duplicar nem recodificar.
    form.url = "http://localhost/a?q=a%2Bb&q=c d&v={{nome do cliente}}".into();
    form.params = vec![
        Row::new("q", "a%2Bb"),
        Row::new("q", "c d"),
        Row::new("v", "{{nome do cliente}}"),
    ];
    store
        .save_request(Some((0, 0)), &form, Active::Keep)
        .unwrap();
    let saved = &store.workspace().collections[0].requests[0];
    assert_eq!(saved.params, "");
    assert_eq!(
        saved.url,
        "http://localhost/a?q=a%2Bb&q=c%20d&v={{nome do cliente}}"
    );
    let mut workspace = store.workspace().clone();
    workspace.environments[0]
        .variables
        .insert("nome do cliente".into(), "ana".into());
    assert_eq!(query_of(&workspace, "r2"), "q=a%2Bb&q=c%20d&v=ana");
}

#[test]
fn content_that_the_file_cannot_represent_is_refused() {
    let original = new_request();
    let base = form_from_request(&original);
    let refused: [fn(&mut Form); 4] = [
        |form| form.headers = vec![Row::new("", "sem nome")],
        // Seria lido de volta como desativado.
        |form| form.headers = vec![Row::new("# a", "1")],
        |form| {
            form.body_kind = BodyKind::FormData;
            form.multipart = vec![MultipartRow::text("", "sem nome")];
        },
        |form| {
            form.body_kind = BodyKind::Raw;
            form.raw_format = 2;
        },
    ];
    for change in refused {
        let mut form = base.clone();
        change(&mut form);
        assert!(apply_form(&original, &form).is_err(), "{form:?}");
    }

    // A tabela não pode divergir da URL que será gravada.
    let mut form = base.clone();
    form.url = "http://localhost/?a=x&y".into();
    form.params = vec![Row::new("a", "x&y")];
    assert!(apply_form(&original, &form).is_err());
}

#[test]
fn graphql_is_saved_and_comes_back_on_reopen() {
    let mut original = new_request();
    original.url = "http://localhost/".into();
    let mut form = form_from_request(&original);
    form.body_kind = BodyKind::GraphQl;
    form.graphql_query = "query($id: ID) { item(id: $id) { nome } }".into();
    form.graphql_variables = "{\"id\": \"{{id}}\"}".into();
    let saved = apply_form(&original, &form).unwrap();
    assert_eq!(saved.body_type, BodyType::None);
    assert!(saved.body.is_empty());
    assert_eq!(form_from_request(&saved), form);

    // Sair do GraphQL leva a consulta junto.
    let mut raw = form_from_request(&saved);
    raw.body_kind = BodyKind::Raw;
    raw.raw = "{}".into();
    let back = apply_form(&saved, &raw).unwrap();
    assert!(back.graphql.is_none());
    assert_eq!(back.body_type, BodyType::Json);
}

#[test]
fn graphql_without_variables_reopens_with_an_empty_object() {
    let mut original = new_request();
    original.url = "http://localhost/".into();
    original.graphql = Some(myhttp_core::GraphQl {
        query: "{ a }".into(),
        ..Default::default()
    });
    let form = form_from_request(&original);
    assert_eq!(form.body_kind, BodyKind::GraphQl);
    assert_eq!(form.graphql_variables, "{}");
    // Sem mudança, salvar devolve a requisição como estava.
    assert_eq!(apply_form(&original, &form).unwrap(), original);
}

#[test]
fn graphql_draft_keeps_the_query_and_unfinished_variables() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let mut tab = edit(Some((0, 0)), form_at(&store, 0, 0));
    tab.form.body_kind = BodyKind::GraphQl;
    tab.form.graphql_query = "{ item { nome } }".into();
    // Variáveis ainda incompletas são rascunho: o erro só aparece no envio.
    tab.form.graphql_variables = "{\"id\": ".into();
    let states = store.store_drafts(std::slice::from_ref(&tab)).unwrap();
    assert_eq!(states, [DraftState::Stored], "{states:?}");

    let recovered = open(&dir.file()).recover_drafts().0;
    assert_eq!(recovered.len(), 1);
    let form = form_from_request(&recovered[0].request);
    assert_eq!(form.body_kind, BodyKind::GraphQl);
    assert_eq!(form.graphql_query, "{ item { nome } }");
    assert_eq!(form.graphql_variables, "{\"id\": ");
}

#[test]
fn bodies_authentication_and_descriptions_survive_a_round_trip() {
    let mut original = new_request();
    original.url = "http://localhost/".into();
    for (kind, raw_format, body_type) in [
        (BodyKind::Raw, 0, BodyType::Json),
        (BodyKind::Raw, 1, BodyType::Text),
        (BodyKind::UrlEncoded, 0, BodyType::Form),
    ] {
        let mut form = form_from_request(&original);
        form.body_kind = kind;
        form.raw_format = raw_format;
        if kind == BodyKind::Raw {
            form.raw = "{\n  \"a\": 1\n}".into();
        } else {
            form.raw = String::new();
            form.urlencoded = vec![Row {
                description: "explica".into(),
                ..Row::new("a", " b=c")
            }];
        }
        form.headers = vec![Row {
            description: "cabeçalho".into(),
            ..Row::new("Accept", "*/*")
        }];
        let saved = apply_form(&original, &form).unwrap();
        assert_eq!(saved.body_type, body_type);
        assert_eq!(form_from_request(&saved), form);
    }
}

#[test]
fn malformed_lines_from_a_file_are_kept_as_they_are() {
    let mut original = new_request();
    original.method = "G E T".into();
    original.headers = "linha solta\n# X: y".into();
    original.params = "solto".into();
    let mut form = form_from_request(&original);
    assert_eq!(form.headers[0], Row::new("", "linha solta"));
    assert_eq!(
        form.headers[1],
        Row {
            enabled: false,
            ..Row::new("X", "y")
        }
    );
    form.name = "Outro".into();
    let saved = apply_form(&original, &form).unwrap();
    assert_eq!(saved.method, original.method);
    assert_eq!(saved.headers, original.headers);
    assert_eq!(saved.params, original.params);
}

#[test]
fn disabled_and_secret_variables_survive_saving() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let variable = |name: &str, value: &str, enabled, secret| Variable {
        name: name.into(),
        value: value.into(),
        enabled,
        secret,
    };
    let form = EnvForm {
        name: "Local".into(),
        variables: vec![
            variable("baseUrl", "http://localhost", true, false),
            variable("token", "abc", true, true),
            variable("antiga", "1", false, true),
            variable("baseUrl", "http://outro", false, false),
        ],
    };
    store
        .save_environment(Some(0), &form, Active::Keep)
        .unwrap();

    let reopened = open(&dir.file());
    let environment = &reopened.workspace().environments[0];
    assert_eq!(env_form(environment), form);
    assert_eq!(environment.extra["dono"], "eu");
    assert!(!environment.variables.contains_key("antiga"));
    assert!(apply_env_form(environment, &form).unwrap() == *environment);

    let mut workspace = reopened.workspace().clone();
    workspace.collections[0].requests[0].url = "{{antiga}}".into();
    assert!(workspace.prepare("r2").is_err());

    let repeated = EnvForm {
        name: "Local".into(),
        variables: vec![
            variable("a", "1", true, false),
            variable("a", "2", true, false),
        ],
    };
    assert!(apply_env_form(environment, &repeated).is_err());
}

#[test]
fn a_new_environment_can_be_saved_as_the_active_one() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let form = env_form(&new_environment());
    let position = store.save_environment(None, &form, Active::Saved).unwrap();
    assert_eq!(position, 1);
    let workspace = open(&dir.file()).workspace().clone();
    assert_eq!(workspace.active_environment, workspace.environments[1].id);
    assert_eq!(env_form(&workspace.environments[1]), form);
}

#[test]
fn the_tree_nests_folders_and_follows_the_file_order() {
    let mut collection = Workspace::from_json(document().to_string().as_bytes())
        .unwrap()
        .collections
        .remove(0);
    collection.folders[0].path = "Z / Declarada".into();
    for (request, folder) in collection
        .requests
        .iter_mut()
        .zip(["A /  / B", "Z / Declarada"])
    {
        request.folder = folder.into();
    }
    let root = tree(&collection);
    let names: Vec<_> = root.folders.iter().map(|node| node.name.as_str()).collect();
    assert_eq!(names, ["Z", "A"]);
    assert_eq!(root.folders[0].folders[0].path, "Z / Declarada");
    assert_eq!(root.folders[0].folders[0].requests, [1]);
    assert_eq!(root.folders[1].folders[0].path, "A / B");
    assert_eq!(root.folders[1].folders[0].requests, [0]);
    assert!(root.requests.is_empty());
}

#[test]
fn the_argument_replaces_the_default_path() {
    let path = |argument: Option<&str>, data: Option<&str>, home: Option<&str>| {
        file_path(
            argument.map(Into::into),
            data.map(Into::into),
            home.map(Into::into),
        )
    };
    assert_eq!(
        path(Some("x.json"), Some("/dados"), Some("/casa")),
        Some("x.json".into())
    );
    assert_eq!(
        path(None, Some("/dados"), Some("/casa")),
        Some("/dados/myhttp/desktop.json".into())
    );
    assert_eq!(
        path(None, Some("relativo"), Some("/casa")),
        Some("/casa/.local/share/myhttp/desktop.json".into())
    );
    assert_eq!(path(None, None, None), None);
}

#[test]
fn variable_names_that_references_cannot_use_are_not_saved() {
    let dir = TempDir::new();
    write(&dir.file(), &document());
    let mut store = open(&dir.file());
    let before = fs::read(dir.file()).unwrap();
    for name in ["a\"b", "a{b", "a}b", "a\nb", " a", "a ", "\ta"] {
        let form = EnvForm {
            name: "Local".into(),
            variables: vec![Variable {
                name: name.into(),
                value: "x".into(),
                enabled: true,
                secret: false,
            }],
        };
        let error = store
            .save_environment(Some(0), &form, Active::Keep)
            .unwrap_err();
        assert!(error.contains("Nome de variável inválido"), "{error}");
        assert_eq!(fs::read(dir.file()).unwrap(), before);
    }

    let collection = NodeRef::Collection("c1".into());
    let folder = NodeRef::Folder {
        collection: "c1".into(),
        path: "Contas".into(),
    };
    for node in [collection, folder] {
        for name in ["a\"b", " a", "a ", "\ta"] {
            let mut form = store.scope_form(&node).unwrap();
            form.variables = vec![(name.into(), "x".into())];
            let error = store.save_scope(&node, &form, Active::Keep).unwrap_err();
            assert!(error.contains("Nome de variável inválido"), "{error}");
            assert_eq!(fs::read(dir.file()).unwrap(), before);
        }
    }

    assert!(variable_name_error("nome do cliente").is_none());
    assert!(variable_name_error("x-api-key").is_none());
    assert!(variable_name_error("a\"b").is_some());
}

#[test]
fn the_window_accepts_exactly_the_names_of_the_core() {
    for name in [
        "",
        "  ",
        "a",
        "nome do cliente",
        "x-api-key",
        " a",
        "a ",
        "\ta",
        "a\"b",
        "a\nb",
        "a\rb",
        "a{",
        "}b",
        "a'b",
    ] {
        assert_eq!(
            variable_name_error(name).is_none(),
            myhttp_core::is_variable_name(name),
            "{name:?}"
        );
    }
}
