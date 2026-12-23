//! Cabeçalhos de coleção e pastas: gravação, herança, desativação na requisição e cópia como cURL.

use myhttp_core::{HeaderState, PreparedRequest};
use myhttp_secrets::{MapEnv, MemorySecretStore, SecretResolver};

use crate::store::preview::MASK;

use super::*;

/// `document()` com a requisição `r2` dentro da pasta "Contas". O ambiente tem `segredo`, um
/// nome de credencial, e `indireta`, um nome neutro.
fn tree() -> (TempDir, Store) {
    let dir = TempDir::new();
    let mut value = document();
    value["environments"][0]["variables"]["segredo"] = "abc".into();
    value["environments"][0]["variables"]["indireta"] = "valor-da-indireta".into();
    value["environments"][0]["variables"]["neutro"] = "valor-neutro-7".into();
    write(&dir.file(), &value);
    let store = open(&dir.file());
    (dir, store)
}

/// Mesma árvore, com cabeçalhos na coleção e na pasta. A pasta ganha da coleção no mesmo nome.
fn tree_with_headers() -> (TempDir, Store) {
    let (dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![
        Row::new("X-Colecao", "c"),
        Row::new("X-Api-Key", "{{segredo}}"),
        Row::new("", ""),
    ];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let mut form = store.scope_form(&folder()).unwrap();
    form.headers = vec![Row::new("X-Pasta", "p"), Row::new("x-colecao", "pasta")];
    store.save_scope(&folder(), &form, Active::Keep).unwrap();
    (dir, store)
}

fn screen(store: &Store) -> Screen {
    Screen {
        environment: store.workspace().environments.first().map(env_form),
        environment_slot: Some(0),
        scopes: Vec::new(),
    }
}

/// A requisição `r2`, que está dentro da pasta "Contas".
fn inside_folder(store: &Store) -> Edit {
    edit(Some((0, 0)), form_at(store, 0, 0))
}

fn collection() -> NodeRef {
    NodeRef::Collection("c1".into())
}

fn folder() -> NodeRef {
    NodeRef::Folder {
        collection: "c1".into(),
        path: "Contas".into(),
    }
}

/// Todos os valores enviados com esse nome, para ver também as repetições.
fn sent_values(request: &PreparedRequest, name: &str) -> Vec<String> {
    request
        .headers
        .iter()
        .filter(|(key, _)| key == name)
        .map(|(_, value)| value.to_str().unwrap().to_owned())
        .collect()
}

#[test]
fn without_scope_headers_nothing_is_inherited() {
    let (_dir, store) = tree();
    let edit = inside_folder(&store);
    let inspected = store.inspect(&edit, &screen(&store)).unwrap();
    assert!(inspected.headers.is_empty(), "{:?}", inspected.headers);
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap().request;
    assert!(sent_values(&sent, "x-colecao").is_empty());
}

#[test]
fn scope_headers_are_saved_inherited_and_copied_as_curl() {
    let (dir, store) = tree_with_headers();
    let reopened = open(&dir.file());
    let folder_rows: Vec<(String, String)> = reopened
        .scope_form(&folder())
        .unwrap()
        .headers
        .iter()
        .map(|row| (row.key.clone(), row.value.clone()))
        .collect();
    assert_eq!(
        folder_rows,
        [
            ("X-Pasta".to_owned(), "p".to_owned()),
            ("x-colecao".to_owned(), "pasta".to_owned())
        ]
    );
    let collection_rows = reopened.scope_form(&collection()).unwrap().headers;
    assert_eq!(collection_rows.len(), 2, "linha vazia não é gravada");

    let edit = inside_folder(&store);
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap().request;
    // A pasta ganha da coleção, sem repetir o nome; a coleção ainda envia o que é só dela.
    assert_eq!(sent_values(&sent, "x-colecao"), ["pasta"]);
    assert_eq!(sent_values(&sent, "x-pasta"), ["p"]);
    assert_eq!(sent_values(&sent, "x-api-key"), ["abc"]);

    let copied = store.copy_curl(&edit, &screen(&store)).unwrap();
    assert!(copied.command.contains("x-pasta: p"), "{}", copied.command);
    assert!(
        copied.command.contains("x-colecao: pasta"),
        "{}",
        copied.command
    );
    assert!(
        !copied.command.contains("x-colecao: c"),
        "{}",
        copied.command
    );

    // Desativado nesta requisição, em qualquer caixa, o herdado some do envio e do cURL.
    let mut off = inside_folder(&store);
    off.form.inherited_off = vec!["X-PASTA".into()];
    let sent = store.prepare(&off, &screen(&store)).ok().unwrap().request;
    assert!(sent_values(&sent, "x-pasta").is_empty());
    assert_eq!(sent_values(&sent, "x-colecao"), ["pasta"]);
    let copied = store.copy_curl(&off, &screen(&store)).unwrap();
    assert!(!copied.command.contains("x-pasta"), "{}", copied.command);
}

#[test]
fn inspection_lists_origin_state_and_masks_inherited_headers() {
    let (_dir, store) = tree_with_headers();
    let mut edit = inside_folder(&store);
    edit.form.inherited_off = vec!["X-PASTA".into()];
    let inspected = store.inspect(&edit, &screen(&store)).unwrap();

    let rows: Vec<(&str, &str, HeaderState, &str)> = inspected
        .headers
        .iter()
        .map(|header| {
            (
                header.name.as_str(),
                header.value.as_str(),
                header.state,
                header.origin.as_str(),
            )
        })
        .collect();
    assert_eq!(
        rows,
        [
            ("X-Colecao", "c", HeaderState::Replaced, "Coleção Primeira"),
            ("X-Api-Key", MASK, HeaderState::Active, "Coleção Primeira"),
            ("X-Pasta", "p", HeaderState::Disabled, "Pasta Contas"),
            ("x-colecao", "pasta", HeaderState::Active, "Pasta Contas"),
        ]
    );
    assert_eq!(inspected.headers[0].node, Some(collection()));
    assert_eq!(inspected.headers[2].node, Some(folder()));
}

#[test]
fn disabled_inherited_names_are_saved_without_blank_lines() {
    let (dir, mut store) = tree();
    let mut form = form_at(&store, 0, 0);
    form.inherited_off = vec!["X-Pasta".into(), "  ".into()];
    store
        .save_request(Some((0, 0)), &form, Active::Keep)
        .unwrap();

    let reopened = open(&dir.file());
    assert_eq!(form_at(&reopened, 0, 0).inherited_off, ["X-Pasta"]);
    assert_eq!(
        reopened.workspace().collections[0].requests[0].disabled_inherited_headers,
        ["X-Pasta"]
    );
}

#[test]
fn an_undefined_variable_in_an_inherited_header_does_not_hide_the_auth_rule() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.auth = AuthType::Bearer;
    form.auth_fields.token = "{{segredo}}".into();
    form.headers = vec![Row::new("X-A", "{{sumiu}}")];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let mut edit = inside_folder(&store);
    edit.form.auth = AuthType::Inherit;
    let inspected = store.inspect(&edit, &screen(&store)).unwrap();
    assert_eq!(inspected.auth.kind, AuthType::Bearer);
    assert_eq!(inspected.auth.origin, "Coleção Primeira");
    assert!(
        inspected
            .errors
            .iter()
            .any(|error| error.contains("sumiu") && error.contains("cabeçalhos da coleção")),
        "{:?}",
        inspected.errors
    );
    let error = match store.prepare(&edit, &screen(&store)) {
        Err(error) => error,
        Ok(_) => panic!("envio deveria ser recusado"),
    };
    assert_eq!(error.title, "Variável não definida");
    assert!(error.detail.contains("sumiu"), "{}", error.detail);
}

#[test]
fn a_variable_used_only_in_an_inherited_credential_header_is_masked_and_sent() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![Row::new("X-Api-Key", "{{indireta}}")];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let mut edit = inside_folder(&store);
    // A tabela de parâmetros precisa bater com a URL: sem query, ela fica vazia.
    edit.form.params.clear();
    edit.form.url = "http://localhost/{{indireta}}".into();
    let inspected = store.inspect(&edit, &screen(&store)).unwrap();
    let variable = inspected
        .variables
        .iter()
        .find(|variable| variable.name == "indireta")
        .unwrap();
    assert_eq!(variable.value, MASK);
    assert!(variable.sensitive);
    assert_eq!(inspected.headers[0].value, MASK);

    let prepared = store.prepare(&edit, &screen(&store)).ok().unwrap();
    assert_eq!(
        sent_values(&prepared.request, "x-api-key"),
        ["valor-da-indireta"]
    );
    assert!(prepared.secrets.contains(&"valor-da-indireta".to_owned()));
}

/// Cofre em memória e ambiente falso, como nas pré-visualizações.
fn vault(env: &[(&str, &str)]) -> SecretResolver {
    let env = MapEnv(
        env.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
    );
    SecretResolver::new(Box::new(MemorySecretStore::new()), Box::new(env))
}

/// Envia pelo cofre dado e devolve a requisição e as referências que foram lidas.
fn send_reading(
    store: &Store,
    edit: &Edit,
    screen: &Screen,
    vault: &SecretResolver,
) -> (Prepared, Vec<String>) {
    let mut reads = Vec::new();
    let prepared = store
        .outgoing(edit, screen)
        .ok()
        .unwrap()
        .prepare(|reference| {
            reads.push(reference.to_string());
            vault.resolve(reference)
        })
        .ok()
        .unwrap();
    (prepared, reads)
}

#[test]
fn inherited_headers_add_their_variables_without_hiding_the_others() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![
        Row::new("X-A", "{{sumiu}}"),
        Row::new("X-Neutro", "{{indireta}}"),
    ];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let mut edit = inside_folder(&store);
    edit.form.params.clear();
    edit.form.url = "http://localhost/{{segredo}}".into();
    let inspected = store.inspect(&edit, &screen(&store)).unwrap();
    // A variável da URL continua listada, mesmo com um nome ausente nos herdados.
    assert!(
        inspected
            .variables
            .iter()
            .any(|variable| variable.name == "segredo"),
        "{:?}",
        inspected.variables
    );
    // A usada só num herdado aparece, com a origem do ambiente que a define.
    let indireta = inspected
        .variables
        .iter()
        .find(|variable| variable.name == "indireta")
        .unwrap();
    assert_eq!(indireta.value, "valor-da-indireta");
    assert_eq!(indireta.origin, "Ambiente Local");
    assert!(
        inspected.errors.iter().any(|error| error.contains("sumiu")),
        "{:?}",
        inspected.errors
    );
}

#[test]
fn a_request_header_replacing_an_undefined_inherited_one_causes_no_false_error() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![Row::new("X-A", "{{sumiu}}")];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let mut edit = inside_folder(&store);
    edit.form.params.clear();
    edit.form.url = "http://localhost/{{segredo}}".into();
    edit.form.headers = vec![Row::new("X-A", "ok")];
    let screen = screen(&store);
    let prepared = store.prepare(&edit, &screen).ok().unwrap();
    assert_eq!(sent_values(&prepared.request, "x-a"), ["ok"]);
    assert!(prepared.secrets.contains(&"abc".to_owned()));
    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(inspected.errors.is_empty(), "{:?}", inspected.errors);
    let values = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    assert_eq!(values.values(false, None)["segredo"], "abc");
}

#[test]
fn each_undefined_inherited_header_reports_its_own_line() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![Row::new("X-A", "{{sumiu}}"), Row::new("X-B", "{{faltou}}")];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let inspected = store
        .inspect(&inside_folder(&store), &screen(&store))
        .unwrap();
    let sumiu: Vec<_> = inspected
        .errors
        .iter()
        .filter(|error| error.contains("sumiu"))
        .collect();
    let faltou: Vec<_> = inspected
        .errors
        .iter()
        .filter(|error| error.contains("faltou"))
        .collect();
    assert_eq!(sumiu.len(), 1, "{:?}", inspected.errors);
    assert_eq!(faltou.len(), 1, "{:?}", inspected.errors);
    assert!(sumiu[0].contains("linha 1"), "{}", sumiu[0]);
    assert!(faltou[0].contains("linha 2"), "{}", faltou[0]);
}

#[test]
fn an_inherited_authorization_replaced_by_the_auth_rule_is_not_probed() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.auth = AuthType::Bearer;
    form.auth_fields.token = "{{segredo}}".into();
    form.headers = vec![Row::new("Authorization", "{{sumiu}}")];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let mut edit = inside_folder(&store);
    edit.form.auth = AuthType::Inherit;
    let screen = screen(&store);
    let prepared = store.prepare(&edit, &screen).ok().unwrap();
    assert_eq!(
        sent_values(&prepared.request, "authorization"),
        ["Bearer abc"]
    );
    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(
        inspected
            .errors
            .iter()
            .all(|error| !error.contains("sumiu")),
        "{:?}",
        inspected.errors
    );
}

#[test]
fn a_variable_in_an_inherited_header_name_is_listed() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![Row::new("X-{{indireta}}", "1")];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let inspected = store
        .inspect(&inside_folder(&store), &screen(&store))
        .unwrap();
    assert!(
        inspected
            .variables
            .iter()
            .any(|variable| variable.name == "indireta"),
        "{:?}",
        inspected.variables
    );
}

#[test]
fn a_scope_edited_in_the_table_and_saved_is_not_unsaved() {
    let (dir, mut store) = tree();
    let mut form = store.scope_form(&folder()).unwrap();
    // Como a tabela fica depois de digitar: espaços, descrição, origem da linha e a marca de digitada.
    form.headers = vec![Row {
        key: " X-Pasta ".into(),
        value: " p ".into(),
        description: "nota da tabela".into(),
        enabled: true,
        from_table: true,
        bare: true,
    }];
    store.save_scope(&folder(), &form, Active::Keep).unwrap();

    let reopened = open(&dir.file());
    let saved = reopened.scope_form(&folder()).unwrap();
    assert!(!scope_unsaved(&saved, &Ok(form)));
}

#[test]
fn a_batch_error_is_unsaved_whatever_the_file_holds() {
    let (_dir, store) = tree_with_headers();
    let saved = store.scope_form(&folder()).unwrap();
    assert!(scope_unsaved(
        &saved,
        &Err("Corrija a edição em lote.".into())
    ));
    // Uma linha desativada muda o que é gravado, então também não é igual ao arquivo.
    let mut disabled = saved.clone();
    disabled.headers[0].enabled = false;
    assert!(scope_unsaved(&saved, &Ok(disabled)));
}

#[test]
fn an_inherited_fake_and_a_valid_variable_beside_an_undefined_one_are_listed() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![
        Row::new("X-Gerado", "{{faker.nome}}"),
        Row::new("X-Misto", "{{sumiu}}{{indireta}}"),
    ];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let inspected = store
        .inspect(&inside_folder(&store), &screen(&store))
        .unwrap();
    let fake = inspected
        .variables
        .iter()
        .find(|variable| variable.name == "faker.nome")
        .unwrap_or_else(|| panic!("{:?}", inspected.variables));
    assert_eq!(fake.origin, crate::store::preview::FAKE_ORIGIN);
    let indireta = inspected
        .variables
        .iter()
        .find(|variable| variable.name == "indireta")
        .unwrap_or_else(|| panic!("{:?}", inspected.variables));
    assert_eq!(indireta.value, "valor-da-indireta");
    assert!(
        inspected
            .errors
            .iter()
            .any(|error| error.contains("sumiu") && error.contains("linha 2")),
        "{:?}",
        inspected.errors
    );
}

#[test]
fn a_replaced_inherited_header_does_not_hide_the_basic_password_or_read_the_vault() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![
        Row::new("X-A", "{{sumiu}}"),
        Row::new("X-Cofre", "myhttp-secret://env/OUTRO"),
    ];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();

    let mut edit = inside_folder(&store);
    edit.form.auth = AuthType::Basic;
    edit.form.auth_name = "ana".into();
    // Texto literal: sem variável, a senha só chega aos segredos pela própria autenticação.
    edit.form.auth_value = "senha-literal-9".into();
    edit.form.headers = vec![Row::new("X-A", "ok"), Row::new("X-Cofre", "ok")];
    let (prepared, reads) = send_reading(
        &store,
        &edit,
        &screen(&store),
        &vault(&[("OUTRO", "valor-do-cofre")]),
    );
    assert_eq!(sent_values(&prepared.request, "x-a"), ["ok"]);
    // A senha do Basic continua mascarada mesmo com o herdado quebrado por baixo.
    assert!(
        prepared.credentials.contains(&"senha-literal-9".to_owned()),
        "{:?}",
        prepared.credentials
    );
    // Substituída pela requisição, a referência da coleção não é lida do cofre.
    assert!(
        !reads.iter().any(|read| read.contains("OUTRO")),
        "{reads:?}"
    );
}

#[test]
fn inherited_vault_references_are_read_only_when_they_are_sent() {
    let (_dir, mut store) = tree();
    let mut form = store.scope_form(&collection()).unwrap();
    form.headers = vec![
        Row::new("X-Cofre", "myhttp-secret://env/OUTRO"),
        Row::new("X-Trocado", "myhttp-secret://env/TROCADO"),
    ];
    store
        .save_scope(&collection(), &form, Active::Keep)
        .unwrap();
    let mut form = store.scope_form(&folder()).unwrap();
    form.headers = vec![
        Row::new("x-trocado", "texto-da-pasta"),
        Row::new("X-Pasta-Cofre", "myhttp-secret://env/DOIS"),
    ];
    store.save_scope(&folder(), &form, Active::Keep).unwrap();

    let secrets = vault(&[("OUTRO", "valor-um"), ("DOIS", "valor-dois")]);
    let edit = inside_folder(&store);
    let (sent, reads) = send_reading(&store, &edit, &screen(&store), &secrets);
    assert_eq!(sent_values(&sent.request, "x-cofre"), ["valor-um"]);
    assert_eq!(sent_values(&sent.request, "x-pasta-cofre"), ["valor-dois"]);
    assert_eq!(sent_values(&sent.request, "x-trocado"), ["texto-da-pasta"]);
    assert!(reads.iter().any(|read| read.contains("OUTRO")), "{reads:?}");
    assert!(reads.iter().any(|read| read.contains("DOIS")), "{reads:?}");
    // Substituída pela pasta, a referência da coleção não é lida.
    assert!(
        !reads.iter().any(|read| read.contains("TROCADO")),
        "{reads:?}"
    );

    // Desativado nesta requisição, o herdado não lê o cofre.
    let mut off = inside_folder(&store);
    off.form.inherited_off = vec!["X-COFRE".into()];
    let (_, reads) = send_reading(&store, &off, &screen(&store), &secrets);
    assert!(
        !reads.iter().any(|read| read.contains("OUTRO")),
        "{reads:?}"
    );
}
