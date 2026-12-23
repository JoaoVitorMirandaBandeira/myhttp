//! Envio, inspeção e escopos.

use myhttp_secrets::{
    MapEnv, MemorySecretStore, SecretResolver, SecretStore, SecretValue, UnavailableStore,
};

use crate::auth_response::masker;

use super::{
    super::{
        keep_origins,
        preview::{FAKE_ORIGIN, MASK, UsedVariable},
        sensitive_header,
    },
    *,
};

/// Coleção com `host` e auth; pasta "Contas" com `host`; requisição `r2` dentro dela.
fn scoped() -> (TempDir, Store) {
    let dir = TempDir::new();
    let mut value = document();
    let collection = &mut value["collections"][0];
    collection["variables"] = json!({ "host": "colecao.test", "base": "http://{{host}}" });
    collection["auth_type"] = "Bearer".into();
    collection["auth_value"] = "{{cracha}}".into();
    collection["folders"][0]["variables"] = json!({ "host": "pasta.test" });
    for request in collection["requests"].as_array_mut().unwrap() {
        request["url"] = "{{base}}/a".into();
        request["params"] = "".into();
        request["headers"] = "".into();
        request["auth_type"] = "Herdar".into();
    }
    value["environments"][0]["variables"] = json!({ "host": "ambiente.test", "cracha": "abc" });
    write(&dir.file(), &value);
    let store = open(&dir.file());
    (dir, store)
}

fn screen(store: &Store) -> Screen {
    Screen {
        environment: store.workspace().environments.first().map(env_form),
        environment_slot: Some(0),
        scopes: Vec::new(),
    }
}

fn tab(store: &Store, index: usize) -> Edit {
    edit(Some((0, index)), form_at(store, 0, index))
}

fn header<'a>(request: &'a myhttp_core::PreparedRequest, name: &str) -> &'a str {
    request
        .headers
        .iter()
        .find(|(key, _)| key == name)
        .map_or("", |(_, value)| value.to_str().unwrap())
}

fn used<'a>(inspected: &'a Inspected, name: &str) -> &'a UsedVariable {
    inspected
        .variables
        .iter()
        .find(|variable| variable.name == name)
        .unwrap_or_else(|| panic!("{name} ausente em {inspected:?}"))
}

fn refusal(store: &Store, edit: &Edit, screen: &Screen) -> crate::demo::SendError {
    match store.prepare(edit, screen) {
        Err(error) => error,
        Ok(_) => panic!("envio deveria ser recusado"),
    }
}

#[test]
fn sending_uses_the_precedence_and_authentication_of_the_core() {
    let (_dir, store) = scoped();
    // Na pasta, o ambiente vence a pasta e a coleção.
    let sent = store
        .prepare(&tab(&store, 0), &screen(&store))
        .ok()
        .unwrap()
        .request;
    assert_eq!(sent.url.as_str(), "http://ambiente.test/a");
    assert_eq!(header(&sent, "authorization"), "Bearer abc");

    // Sem `host` no ambiente, a pasta vence a coleção; fora dela sobra a coleção.
    let none = Screen::default();
    let mut screen = screen(&store);
    screen.environment.as_mut().unwrap().variables.remove(1);
    let sent = store
        .prepare(&tab(&store, 0), &screen)
        .ok()
        .unwrap()
        .request;
    assert_eq!(sent.url.host_str(), Some("pasta.test"));
    let error = refusal(&store, &tab(&store, 0), &none);
    assert_eq!(error.title, "Variável não definida");
    assert!(
        error.detail.contains("autenticação: cracha"),
        "{}",
        error.detail
    );
    let mut free = tab(&store, 1);
    free.form.auth = AuthType::None;
    let sent = store.prepare(&free, &none).ok().unwrap().request;
    assert_eq!(sent.url.host_str(), Some("colecao.test"));
    assert_eq!(header(&sent, "authorization"), "");
}

#[test]
fn sensitive_variables_are_listed_wherever_they_are_sent() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    // Marcada como secreta, com nome comum e usada num corpo.
    let variables = &mut screen.environment.as_mut().unwrap().variables;
    let host = variables
        .iter_mut()
        .find(|variable| variable.name == "host");
    host.unwrap().secret = true;
    let mut post = tab(&store, 0);
    post.form.method = "POST".into();
    post.form.body_kind = BodyKind::Raw;
    post.form.raw = "{\"nota\": \"{{host}}\"}".into();
    let prepared = store.prepare(&post, &screen).ok().unwrap();
    assert!(prepared.secrets.contains(&"ambiente.test".to_owned()));
    // `cracha` vem da autenticação herdada da coleção.
    assert!(prepared.secrets.contains(&"abc".to_owned()));
}

#[test]
fn variables_of_the_request_win_over_the_environment() {
    let (_dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    next.collections[0].requests[0]
        .variables
        .insert("base".into(), "http://propria.test".into());
    store.write(next).unwrap();
    let sent = store
        .prepare(&tab(&store, 0), &screen(&store))
        .ok()
        .unwrap()
        .request;
    assert_eq!(sent.url.host_str(), Some("propria.test"));
    let inspected = store.inspect(&tab(&store, 0), &screen(&store)).unwrap();
    assert_eq!(used(&inspected, "base").origin, "Requisição");
    assert_eq!(used(&inspected, "base").overrides, ["Coleção Primeira"]);
}

#[test]
fn a_saved_invalid_name_only_blocks_the_requests_that_use_it() {
    let (_dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let variables = &mut next.environments[0].variables;
    variables.insert("a\"b".into(), "x".into());
    variables.insert(" solto ".into(), "y".into());
    variables.insert(String::new(), "sem nome".into());
    variables.insert("via".into(), "{{a\"b}}".into());
    store.write(next).unwrap();

    let screen = screen(&store);
    assert!(store.prepare(&tab(&store, 0), &screen).is_ok());

    for reference in ["{{a\"b}}", "{{via}}", "{{solto}}"] {
        let mut edit = tab(&store, 0);
        edit.form.headers = vec![Row::new("X-Uso", reference)];
        let error = refusal(&store, &edit, &screen);
        assert!(
            error.detail.contains("Nome de variável inválido"),
            "{reference}: {}",
            error.detail
        );
        let inspected = store.inspect(&edit, &screen).unwrap();
        assert!(inspected.errors.contains(&error.detail), "{reference}");
    }

    // Digitado na tela e ainda não salvo, continua recusado.
    let mut typed = screen.clone();
    let variables = &mut typed.environment.as_mut().unwrap().variables;
    variables.push(Variable {
        name: "novo\"".into(),
        value: "z".into(),
        enabled: true,
        secret: false,
    });
    assert!(store.prepare(&tab(&store, 0), &typed).is_err());

    // Salvar o ambiente também continua recusando.
    let mut form = screen.environment.unwrap();
    form.name = "Outro nome".into();
    let error = store
        .save_environment(Some(0), &form, Active::Keep)
        .unwrap_err();
    assert!(error.contains("sem nome"), "{error}");
    form.variables.retain(|variable| !variable.name.is_empty());
    let error = store
        .save_environment(Some(0), &form, Active::Keep)
        .unwrap_err();
    assert!(error.contains("Nome de variável inválido"), "{error}");
}

#[test]
fn a_name_saved_in_another_environment_does_not_release_a_new_one() {
    let (_dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let mut other = next.environments[0].clone();
    other.id = "e2".into();
    other.name = "Outro".into();
    other.variables.insert("a\"b".into(), "x".into());
    next.environments.push(other);
    store.write(next).unwrap();

    // O nome está salvo só no segundo ambiente; digitado no primeiro, é novo e recusado.
    let mut typed = screen(&store);
    typed
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "a\"b".into(),
            value: "y".into(),
            enabled: true,
            secret: false,
        });
    let error = refusal(&store, &tab(&store, 0), &typed);
    assert!(
        error.detail.contains("Nome de variável inválido"),
        "{}",
        error.detail
    );

    // Na tela do segundo, o nome é salvo e a requisição que não o usa segue.
    let second = Screen {
        environment: store.workspace().environments.get(1).map(env_form),
        environment_slot: Some(1),
        scopes: Vec::new(),
    };
    assert!(store.prepare(&tab(&store, 0), &second).is_ok());
}

#[test]
fn methods_and_bodies_of_the_core_are_sent_and_the_others_explain_why() {
    let (_dir, store) = scoped();
    let mut post = tab(&store, 0);
    post.form.method = "POST".into();
    post.form.body_kind = BodyKind::Raw;
    post.form.raw = "{\"host\": \"{{host}}\"}".into();
    let sent = store.prepare(&post, &screen(&store)).ok().unwrap().request;
    assert_eq!(sent.method, "POST");
    assert_eq!(
        sent.body.as_deref(),
        Some(&br#"{"host": "ambiente.test"}"#[..])
    );
    assert_eq!(header(&sent, "content-type"), "application/json");

    // GraphQL: POST JSON com a consulta e as variáveis resolvidas.
    post.form.body_kind = BodyKind::GraphQl;
    post.form.graphql_query = "{ viewer { id } }".into();
    post.form.graphql_variables = "{\"host\": \"{{host}}\"}".into();
    let sent = store.prepare(&post, &screen(&store)).ok().unwrap().request;
    let body: serde_json::Value = serde_json::from_slice(sent.body.as_deref().unwrap()).unwrap();
    assert_eq!(
        body,
        serde_json::json!({"query": "{ viewer { id } }", "variables": {"host": "ambiente.test"}})
    );
    assert_eq!(header(&sent, "content-type"), "application/json");

    // Com GET a recusa vem do núcleo, com o motivo.
    post.form.method = "GET".into();
    let error = refusal(&store, &post, &screen(&store));
    assert!(error.detail.contains("GET"), "{}", error.detail);
}

#[test]
fn graphql_preview_resolves_both_fields_and_masks_secrets() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    let secret = screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .iter_mut()
        .find(|variable| variable.name == "cracha")
        .unwrap();
    secret.secret = true;
    let mut edit = tab(&store, 0);
    edit.form.body_kind = BodyKind::GraphQl;
    edit.form.graphql_query = "query { viewer(host: \"{{host}}\") { id } }".into();
    edit.form.graphql_variables =
        "{\"host\": \"{{host}}\", \"token\": \"{{host}}\", \"nota\": \"{{cracha}}\"}".into();

    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(inspected.errors.is_empty(), "{:?}", inspected.errors);
    let graphql = inspected.graphql.expect("prévia do GraphQL");
    assert_eq!(
        graphql.query,
        "query { viewer(host: \"ambiente.test\") { id } }"
    );
    // Chave de nome sensível sai mascarada; o segredo da variável também.
    assert!(
        graphql.variables.contains("\"host\": \"ambiente.test\""),
        "{}",
        graphql.variables
    );
    assert!(
        graphql
            .variables
            .contains(&format!("\"token\": \"{MASK}\"")),
        "{}",
        graphql.variables
    );
    assert!(
        graphql.variables.contains(&format!("\"nota\": \"{MASK}\"")),
        "{}",
        graphql.variables
    );
    assert!(!graphql.variables.contains("abc"), "{}", graphql.variables);

    // Variáveis vazias aparecem como objeto vazio.
    edit.form.graphql_variables = String::new();
    let inspected = store.inspect(&edit, &screen).unwrap();
    assert_eq!(inspected.graphql.unwrap().variables, "{}");

    // JSON incompleto não é recusado na prévia: sai como texto, como ficou.
    edit.form.graphql_variables = "{\"host\": \"{{host}}\"".into();
    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(inspected.errors.is_empty(), "{:?}", inspected.errors);
    assert_eq!(
        inspected.graphql.unwrap().variables,
        "{\"host\": \"ambiente.test\""
    );

    // Variável que não existe aparece como erro da inspeção.
    edit.form.graphql_variables = "{\"id\": \"{{ausente}}\"}".into();
    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(!inspected.errors.is_empty());
}

#[test]
fn graphql_variables_with_fake_data_outside_quotes_are_json_and_masked_like_the_send() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    let environment = screen.environment.as_mut().unwrap();
    // `nome` vale outra referência, que vale dados falsos: a prévia resolve a cadeia como o envio.
    let mut chained = environment
        .variables
        .iter()
        .find(|variable| variable.name == "host")
        .unwrap()
        .clone();
    chained.name = "nome".into();
    chained.value = "{{faker.nome}}".into();
    environment.variables.push(chained);
    let mut edit = tab(&store, 0);
    edit.form.body_kind = BodyKind::GraphQl;
    edit.form.graphql_query = "{ viewer { id } }".into();

    // O exemplo da issue: dados falsos fora de aspas e uma senha literal.
    edit.form.graphql_variables = r#"{"nome": {{faker.nome}}, "senha": "literal"}"#.into();
    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(inspected.errors.is_empty(), "{:?}", inspected.errors);
    let variables = inspected.graphql.unwrap().variables;
    assert!(!variables.contains("literal"), "{variables}");
    assert!(
        variables.contains(&format!("\"senha\": \"{MASK}\"")),
        "{variables}"
    );
    let parsed: serde_json::Value = serde_json::from_str(&variables)
        .unwrap_or_else(|error| panic!("prévia deveria ser JSON: {error}\n{variables}"));
    assert!(parsed["nome"].is_string(), "{variables}");
    assert!(variables.contains('\n'), "{variables}");

    // Referência fora de aspas que aponta para dados falsos sai entre aspas, como no envio.
    edit.form.graphql_variables = r#"{"nome": {{nome}}, "senha": "literal"}"#.into();
    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(inspected.errors.is_empty(), "{:?}", inspected.errors);
    let variables = inspected.graphql.unwrap().variables;
    assert!(!variables.contains("literal"), "{variables}");
    let parsed: serde_json::Value = serde_json::from_str(&variables)
        .unwrap_or_else(|error| panic!("prévia deveria ser JSON: {error}\n{variables}"));
    assert!(parsed["nome"].is_string(), "{variables}");

    // Ciclo: a resolução do núcleo falha, mas a senha continua mascarada.
    let environment = screen.environment.as_mut().unwrap();
    let mut cycle = environment
        .variables
        .iter()
        .find(|variable| variable.name == "host")
        .unwrap()
        .clone();
    cycle.name = "ciclo".into();
    cycle.value = "{{ciclo}}".into();
    environment.variables.push(cycle);
    edit.form.graphql_variables = r#"{"id": "{{ciclo}}", "senha": "literal"}"#.into();
    let inspected = store.inspect(&edit, &screen).unwrap();
    let variables = inspected.graphql.unwrap().variables;
    assert!(!variables.contains("literal"), "{variables}");
    assert!(
        variables.contains(&format!("\"senha\": \"{MASK}\"")),
        "{variables}"
    );
}

#[test]
fn a_secret_used_only_in_graphql_is_collected_and_masked_in_the_preview() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    // Segredo que nenhuma autenticação ou cabeçalho usa: só a consulta ou só as variáveis.
    let environment = screen.environment.as_mut().unwrap();
    let mut secret = environment
        .variables
        .iter()
        .find(|variable| variable.name == "cracha")
        .unwrap()
        .clone();
    secret.name = "sigilo".into();
    secret.value = "sintetico-gql".into();
    secret.secret = true;
    environment.variables.push(secret);

    for (query, variables) in [
        ("{ viewer(id: \"{{sigilo}}\") { id } }", "{}"),
        ("{ viewer { id } }", "{\"id\": \"{{sigilo}}\"}"),
    ] {
        let mut edit = tab(&store, 0);
        edit.form.method = "POST".into();
        edit.form.auth = AuthType::None;
        edit.form.body_kind = BodyKind::GraphQl;
        edit.form.graphql_query = query.into();
        edit.form.graphql_variables = variables.into();

        let prepared = store.prepare(&edit, &screen).ok().unwrap();
        assert!(
            prepared.secrets.contains(&"sintetico-gql".to_owned()),
            "{:?}",
            prepared.secrets
        );
        let graphql = store.inspect(&edit, &screen).unwrap().graphql.unwrap();
        assert!(
            !graphql.query.contains("sintetico-gql"),
            "{}",
            graphql.query
        );
        assert!(
            !graphql.variables.contains("sintetico-gql"),
            "{}",
            graphql.variables
        );
    }
}

#[test]
fn a_parameter_with_a_variable_is_encoded_after_resolution() {
    let (_dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let request = &mut next.collections[0].requests[0];
    request.url = "http://localhost/a?fixo={{cru}}".into();
    request.params = "q={{valor}}\nfim=1".into();
    request.variables.insert("valor".into(), "a&b=c".into());
    request.variables.insert("cru".into(), "x&y=1".into());
    store.write(next).unwrap();
    let query = |edit: &Edit| {
        let sent = store.prepare(edit, &screen(&store)).ok().unwrap().request;
        sent.url.query().unwrap().to_owned()
    };
    // O que está na URL continua cru; o que está em `params` é codificado.
    let expected = "fixo=x&y=1&q=a%26b%3Dc&fim=1";
    assert_eq!(query(&tab(&store, 0)), expected);

    let mut address = tab(&store, 0);
    address.form.url = address.form.url.replace("/a?", "/b?");
    assert_eq!(query(&address), expected);

    // Editar a tabela não leva o valor com variável para a URL crua.
    let mut table = tab(&store, 0);
    table.form.url = table.form.url.replace("fim=1", "fim=2%263&novo=um%20dois");
    table.form.params = query_pairs(&table.form.url)
        .map(|(key, value)| Row::new(key, value))
        .collect();
    assert_eq!(
        query(&table),
        "fixo=x&y=1&q=a%26b%3Dc&fim=2%263&novo=um+dois"
    );

    let mut store = open(&_dir.file());
    store.save_edit(&table, Active::Keep).unwrap();
    let saved = &store.workspace().collections[0].requests[0];
    assert_eq!(saved.url, "http://localhost/a?fixo={{cru}}");
    assert_eq!(saved.params, "q={{valor}}\nfim=2&3\nnovo=um dois");
}

/// Troca um trecho da URL e refaz a tabela, como a janela faz.
fn with_url(store: &Store, from: &str, to: &str) -> Edit {
    let mut edit = tab(store, 0);
    edit.form.url = edit.form.url.replace(from, to);
    edit.form.params = query_pairs(&edit.form.url)
        .map(|(key, value)| Row::new(key, value))
        .collect();
    edit
}

#[test]
fn a_literal_parameter_that_becomes_a_variable_is_still_encoded() {
    let (_dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let request = &mut next.collections[0].requests[0];
    request.url = "http://localhost/a".into();
    request.params = "q=abc".into();
    request.variables.insert("valor".into(), "a&b".into());
    store.write(next).unwrap();
    let edit = with_url(&store, "q=abc", "q={{valor}}");
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap().request;
    assert_eq!(sent.url.query(), Some("q=a%26b"));
}

#[test]
fn a_reference_written_in_the_url_stays_raw_when_params_has_the_same_key() {
    let (_dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let request = &mut next.collections[0].requests[0];
    request.url = "http://localhost/a?q={{cru}}".into();
    request.params = "q={{valor}}\nfim=1".into();
    request.variables.insert("valor".into(), "a&b".into());
    request.variables.insert("cru".into(), "x&y=1".into());
    store.write(next).unwrap();
    let edit = with_url(&store, "fim=1", "fim=2");
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap().request;
    assert_eq!(sent.url.query(), Some("q=x&y=1&q=a%26b&fim=2"));
}

/// Acrescenta um par ao fim da URL e da tabela; `from_table` diz por onde ele entrou.
fn appended(store: &Store, key: &str, value: &str, from_table: bool) -> Edit {
    let mut edit = tab(store, 0);
    edit.form.url = format!("{}&{key}={value}", edit.form.url);
    edit.form.params.push(Row {
        from_table,
        ..Row::new(key, value)
    });
    edit
}

#[test]
fn a_pair_created_in_the_table_is_encoded_and_one_typed_in_the_url_stays_raw() {
    let (dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let request = &mut next.collections[0].requests[0];
    request.url = "http://localhost/a?fixo=1".into();
    request.params = "".into();
    request.variables.insert("valor".into(), "a&b".into());
    store.write(next).unwrap();
    let query = |store: &Store, edit: &Edit| {
        let sent = store.prepare(edit, &screen(store)).ok().unwrap();
        sent.request.url.query().unwrap().to_owned()
    };

    let typed = appended(&store, "q", "{{valor}}", false);
    assert_eq!(query(&store, &typed), "fixo=1&q=a&b");
    let created = appended(&store, "q", "{{valor}}", true);
    assert_eq!(query(&store, &created), "fixo=1&q=a%26b");

    store.save_edit(&created, Active::Keep).unwrap();
    let store = open(&dir.file());
    let saved = &store.workspace().collections[0].requests[0];
    assert_eq!(saved.url, "http://localhost/a?fixo=1");
    assert_eq!(saved.params, "q={{valor}}");
    assert_eq!(query(&store, &tab(&store, 0)), "fixo=1&q=a%26b");
}

#[test]
fn a_renamed_pair_goes_to_params_without_taking_the_raw_ones_along() {
    let (dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let request = &mut next.collections[0].requests[0];
    request.url = "http://localhost/a".into();
    request.params = "q={{valor}}".into();
    request.variables.insert("valor".into(), "a&b".into());
    request.variables.insert("cru".into(), "x&y=1".into());
    store.write(next).unwrap();

    // `q` vira `r` na tabela; depois dele, `b` é digitado na URL.
    let mut edit = with_url(&store, "q={{valor}}", "r={{valor}}&b={{cru}}&fim=1");
    edit.form.params[0].from_table = true;
    for row in &mut edit.form.params {
        row.description = format!("sobre {}", row.key);
    }
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap();
    assert_eq!(sent.request.url.query(), Some("b=x&y=1&r=a%26b&fim=1"));

    // Gravar e enviar de novo o que ficou na tela não muda nada.
    store.save_edit(&edit, Active::Keep).unwrap();
    let store = open(&dir.file());
    let saved = &store.workspace().collections[0].requests[0];
    assert_eq!(saved.url, "http://localhost/a?b={{cru}}");
    assert_eq!(saved.params, "r={{valor}}\nfim=1");
    // A ordem mudou ao gravar, e cada descrição acompanhou o seu parâmetro.
    let reopened = tab(&store, 0).form.params;
    assert_eq!(reopened.len(), 3);
    for row in reopened {
        assert_eq!(row.description, format!("sobre {}", row.key));
    }
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap();
    assert_eq!(sent.request.url.query(), Some("b=x&y=1&r=a%26b&fim=1"));
}

#[test]
fn literals_of_the_file_url_stay_raw_after_a_pair_that_goes_to_params() {
    let (dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let request = &mut next.collections[0].requests[0];
    request.url = "http://localhost/a?a=1&flag&p=%FF".into();
    request.params = "".into();
    request.variables.insert("valor".into(), "a&b".into());
    store.write(next).unwrap();

    let mut edit = with_url(&store, "a=1", "a={{valor}}");
    edit.form.params[0].from_table = true;
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap();
    assert_eq!(sent.request.url.query(), Some("flag&p=%FF&a=a%26b"));

    store.save_edit(&edit, Active::Keep).unwrap();
    let store = open(&dir.file());
    let saved = &store.workspace().collections[0].requests[0];
    assert_eq!(saved.url, "http://localhost/a?flag&p=%FF");
    assert_eq!(saved.params, "a={{valor}}");
}

#[test]
fn a_rebuilt_table_keeps_where_each_pair_was_typed() {
    let previous = [
        Row::new("q", "1"),
        Row {
            from_table: true,
            ..Row::new("q", "1")
        },
    ];
    let next = || {
        [
            Row::new("q", "1"),
            Row::new("q", "1"),
            Row::new("novo", "2"),
        ]
    };
    for default in [false, true] {
        let mut rows = next();
        keep_origins(&previous, &mut rows, default);
        assert_eq!(rows.map(|row| row.from_table), [false, true, default]);
    }
}

#[test]
fn a_header_name_is_judged_after_its_variables_are_resolved() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    let variables = &mut screen.environment.as_mut().unwrap().variables;
    for (name, value) in [
        ("cabecalho", "Authorization"),
        ("sufixo", "Api-Key"),
        ("indireto", "{{cabecalho}}"),
        ("comum", "Accept"),
        ("cred", "muito-secreto"),
    ] {
        variables.push(Variable {
            name: name.into(),
            value: value.into(),
            enabled: true,
            secret: false,
        });
    }
    for (header_name, masked) in [
        ("{{cabecalho}}", true),
        ("X-{{sufixo}}", true),
        ("{{ indireto }}", true),
        ("{{comum}}", false),
        // Sem resolver, não dá para saber se é uma credencial.
        ("{{sumiu}}", true),
    ] {
        let mut edit = tab(&store, 0);
        edit.form.headers = vec![Row::new(header_name, "{{cred}}")];
        let inspected = store.inspect(&edit, &screen).unwrap();
        let cred = used(&inspected, "cred");
        assert_eq!(cred.sensitive, masked, "{header_name}");
        assert_eq!(cred.value == MASK, masked, "{header_name}");
    }

    // O editor decide pela mesma função.
    let values = |name: &str| (name == "comum").then_some("Accept");
    assert!(!sensitive_header("{{comum}}", values));
    assert!(sensitive_header("{{sumiu}}", values));
    assert!(sensitive_header("{{comum", values));
    assert!(!sensitive_header("Content-Type", values));
}

#[test]
fn explicit_headers_and_parameters_lose_to_the_authentication_rule() {
    let (_dir, store) = scoped();
    let mut edit = tab(&store, 0);
    edit.form.headers = vec![
        Row::new("Authorization", "manual"),
        Row::new("X-K", "manual"),
    ];
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap().request;
    assert_eq!(header(&sent, "authorization"), "Bearer abc");
    assert_eq!(header(&sent, "x-k"), "manual");

    edit.form.auth = AuthType::ApiHeader;
    edit.form.auth_name = "X-K".into();
    edit.form.auth_value = "{{cracha}}".into();
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap().request;
    assert_eq!(header(&sent, "x-k"), "abc");
    assert_eq!(header(&sent, "authorization"), "manual");

    edit.form.auth = AuthType::ApiQuery;
    edit.form.auth_name = "chave".into();
    edit.form.url = "{{base}}/a?token=%77%78%79%7a&token_curto=%78%79%7a&chave=manual".into();
    edit.form.params = query_pairs(&edit.form.url)
        .map(|(key, value)| Row::new(key, value))
        .collect();
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap();
    assert_eq!(
        sent.request.url.query(),
        Some("token=%77%78%79%7a&token_curto=%78%79%7a&chave=abc")
    );
    let rule = store.outgoing(&edit, &screen(&store)).ok().unwrap().auth;
    assert_eq!(rule.kind, AuthType::ApiQuery);
    assert_eq!(rule.origin, "Requisição");
    for value in ["abc", "xyz", "wxyz", "%77%78%79%7a"] {
        assert!(sent.credentials.iter().any(|candidate| candidate == value));
    }
    assert!(!sent.credentials.iter().any(|value| value == "%78%79%7a"));
}

#[test]
fn inspection_shows_origins_masks_secrets_and_names_the_field() {
    let (_dir, store) = scoped();
    let mut edit = tab(&store, 0);
    edit.form.headers = vec![
        Row::new("X-Ok", "{{host}}"),
        Row::new("X-Api-Key", "{{indireta}}{{sumiu}}"),
    ];
    let mut screen = screen(&store);
    let variables = &mut screen.environment.as_mut().unwrap().variables;
    for (name, value, secret) in [
        ("indireta", "{{fundo}}", false),
        ("fundo", "muito-secreto", false),
        ("marcada", "s", true),
        ("volta", "{{volta}}", false),
    ] {
        variables.push(Variable {
            name: name.into(),
            value: value.into(),
            enabled: true,
            secret,
        });
    }
    edit.form.body_kind = BodyKind::Raw;
    edit.form.raw = "{{marcada}} {{volta}}".into();

    let inspected = store.inspect(&edit, &screen).unwrap();
    let host = used(&inspected, "host");
    assert_eq!(
        (host.value.as_str(), host.sensitive),
        ("ambiente.test", false)
    );
    assert_eq!(host.origin, "Ambiente Local");
    assert_eq!(host.overrides, ["Pasta Contas", "Coleção Primeira"]);
    assert_eq!(used(&inspected, "base").origin, "Coleção Primeira");
    // Credencial por uso: cabeçalho sensível, autenticação, marca e referência indireta.
    for name in ["cracha", "indireta", "fundo", "marcada"] {
        assert_eq!(used(&inspected, name).value, MASK, "{name}");
    }
    assert!(!format!("{inspected:?}").contains("muito-secreto"));
    assert!(
        inspected
            .errors
            .contains(&"Variável indefinida em cabeçalhos, linha 2: sumiu.".to_owned()),
        "{:?}",
        inspected.errors
    );
    assert!(
        inspected
            .errors
            .iter()
            .any(|error| error.contains("circular") && error.contains("corpo: volta")),
        "{:?}",
        inspected.errors
    );

    assert_eq!(inspected.auth.kind, AuthType::Bearer);
    assert_eq!(inspected.auth.origin, "Coleção Primeira");
    assert_eq!(inspected.auth.node, Some(NodeRef::Collection("c1".into())));

    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    let masked = scopes.values(true, None);
    assert_eq!(masked["cracha"], MASK);
    assert_eq!(masked["base"], "http://ambiente.test");
    assert_eq!(scopes.values(false, None)["indireta"], "muito-secreto");
    assert!(!scopes.values(false, None).contains_key("volta"));
}

#[test]
fn the_effective_rule_appears_even_with_a_missing_variable() {
    let (_dir, store) = scoped();
    let inspected = store.inspect(&tab(&store, 0), &Screen::default()).unwrap();
    assert_eq!(inspected.auth.origin, "Coleção Primeira");
    assert_eq!(
        inspected.errors,
        ["Variável indefinida em autenticação: cracha."]
    );
}

#[test]
fn unsaved_scopes_are_applied_to_what_is_sent() {
    let (_dir, store) = scoped();
    let folder = NodeRef::Folder {
        collection: "c1".into(),
        path: "Contas".into(),
    };
    let mut form = store.scope_form(&folder).unwrap();
    form.auth = AuthType::Basic;
    form.auth_fields.name = "ana".into();
    form.auth_fields.value = "senha".into();
    let mut screen = screen(&store);
    screen.scopes.push((folder.clone(), form));
    let sent = store.prepare(&tab(&store, 0), &screen).ok().unwrap();
    assert_eq!(header(&sent.request, "authorization"), "Basic YW5hOnNlbmhh");
    let rule = store.outgoing(&tab(&store, 0), &screen).ok().unwrap().auth;
    assert_eq!(rule.origin, "Pasta Contas");
    for part in ["ana", "senha", "YW5hOnNlbmhh"] {
        assert!(sent.credentials.iter().any(|value| value == part));
    }
    let inspected = store.inspect(&tab(&store, 0), &screen).unwrap();
    assert_eq!(inspected.auth.origin, "Pasta Contas");
    assert_eq!(inspected.auth.node, Some(folder));
    // A requisição fora da pasta continua com a regra da coleção.
    let sent = store
        .prepare(&tab(&store, 1), &screen)
        .ok()
        .unwrap()
        .request;
    assert_eq!(header(&sent, "authorization"), "Bearer abc");
}

#[test]
fn a_vault_reference_is_never_sent_as_text() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen.environment.as_mut().unwrap().variables[0].value = "myhttp-secret://env/TOKEN".into();
    // O cofre falso está vazio: sem o valor, nada é enviado.
    let error = refusal(&store, &tab(&store, 0), &screen);
    assert_eq!(error.title, "Credencial indisponível");
    assert!(error.detail.contains("TOKEN"), "{}", error.detail);

    let vault = vault_with(&[], &[("TOKEN", "valor-do-ambiente")]);
    let sent = send_with(&store, &tab(&store, 0), &screen, &vault)
        .ok()
        .unwrap();
    assert_eq!(
        header(&sent.request, "authorization"),
        "Bearer valor-do-ambiente"
    );
}

/// Cofre em memória e ambiente falso.
fn vault_with(keyring: &[(&str, &str)], env: &[(&str, &str)]) -> SecretResolver {
    let store = MemorySecretStore::new();
    for (id, value) in keyring {
        store.set(id, id, &SecretValue::new(*value)).unwrap();
    }
    let env = MapEnv(
        env.iter()
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect(),
    );
    SecretResolver::new(Box::new(store), Box::new(env))
}

fn send_with(
    store: &Store,
    edit: &Edit,
    screen: &Screen,
    vault: &SecretResolver,
) -> Result<Prepared, crate::demo::SendError> {
    store
        .outgoing(edit, screen)?
        .prepare(|reference| vault.resolve(reference))
}

const KEY: &str = "myhttp-secret://keyring/chave";

#[test]
fn references_are_resolved_like_the_send_command() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen.environment.as_mut().unwrap().variables[0].value = KEY.into();
    let mut edit = tab(&store, 0);
    edit.form.headers = vec![
        Row::new("X-Direto", "myhttp-secret://env/OUTRO"),
        Row::new("X-Esquema", "Basic myhttp-secret://env/OUTRO"),
        Row::new("X-Composto", "id-{{cracha}}"),
        Row::new("X-Livre", "texto"),
    ];
    let vault = vault_with(
        &[("chave", "valor-do-keyring")],
        &[("OUTRO", "outro-valor")],
    );
    let mut reads = Vec::new();
    let sent = store
        .outgoing(&edit, &screen)
        .ok()
        .unwrap()
        .prepare(|reference| {
            reads.push(reference.to_string());
            vault.resolve(reference)
        })
        .ok()
        .unwrap();
    // Uma leitura por referência, mesmo usada várias vezes.
    assert_eq!(reads, ["myhttp-secret://env/OUTRO", KEY]);
    for (name, value) in [
        ("x-direto", "outro-valor"),
        ("x-esquema", "Basic outro-valor"),
        ("x-composto", "id-valor-do-keyring"),
        ("authorization", "Bearer valor-do-keyring"),
        ("x-livre", "texto"),
    ] {
        let found = sent.request.headers.iter().find(|(key, _)| key == name);
        let (_, found) = found.unwrap_or_else(|| panic!("{name} ausente"));
        assert_eq!(found.as_bytes(), value.as_bytes(), "{name}");
        assert_eq!(found.is_sensitive(), name != "x-livre", "{name}");
    }
    assert_eq!(
        sent.redactor
            .redact_text("falha em valor-do-keyring e outro-valor"),
        "falha em [REDACTED] e [REDACTED]"
    );
}

#[test]
fn a_misplaced_or_invalid_reference_is_refused_without_reading_the_vault() {
    let (_dir, store) = scoped();
    for value in [
        "prefixo myhttp-secret://env/TOKEN",
        "Token myhttp-secret://env/TOKEN",
        "myhttp-secret://outro/TOKEN",
    ] {
        let mut edit = tab(&store, 0);
        edit.form.auth = AuthType::None;
        edit.form.headers = vec![Row::new("X-Chave", value)];
        let result = store
            .outgoing(&edit, &screen(&store))
            .ok()
            .unwrap()
            .prepare(|_| panic!("o cofre não deveria ser lido: {value}"));
        assert_eq!(
            result.err().unwrap().title,
            "Credencial indisponível",
            "{value}"
        );
    }
}

#[test]
fn a_request_without_references_never_reads_the_vault() {
    let (_dir, store) = scoped();
    let sent = store
        .outgoing(&tab(&store, 0), &screen(&store))
        .ok()
        .unwrap()
        .prepare(|_| panic!("o cofre não deveria ser lido"));
    assert!(sent.is_ok());
}

#[test]
fn a_vault_failure_is_a_send_error_without_any_value() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen.environment.as_mut().unwrap().variables[0].value = KEY.into();
    let locked = SecretResolver::new(
        Box::new(UnavailableStore::locked()),
        Box::<MapEnv>::default(),
    );
    let error = send_with(&store, &tab(&store, 0), &screen, &locked)
        .err()
        .unwrap();
    assert_eq!(error.title, "Credencial indisponível");
    assert!(error.detail.contains("bloqueado"), "{}", error.detail);

    // O que já tinha sido lido não vai para a mensagem da falha seguinte.
    let mut edit = tab(&store, 0);
    edit.form.auth = AuthType::None;
    edit.form.headers = vec![
        Row::new("X-Um", "{{cracha}}"),
        Row::new("X-Dois", "myhttp-secret://env/AUSENTE"),
    ];
    let vault = vault_with(&[("chave", "valor-do-keyring")], &[]);
    let error = send_with(&store, &edit, &screen, &vault).err().unwrap();
    assert!(error.detail.contains("AUSENTE"), "{}", error.detail);
    assert!(
        !error.detail.contains("valor-do-keyring"),
        "{}",
        error.detail
    );
}

#[test]
fn a_credential_from_the_vault_is_listed_for_masking() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen.environment.as_mut().unwrap().variables[0].value = KEY.into();
    let vault = vault_with(
        &[("chave", "valor-do-keyring")],
        &[
            ("USUARIO", "usuario-do-cofre"),
            ("CORPO", "segredo-do-corpo"),
        ],
    );
    // O corpo não tem nome de credencial: só a lista do cofre alcança o valor.
    let mut bearer = tab(&store, 0);
    bearer.form.method = "POST".into();
    bearer.form.body_kind = BodyKind::Raw;
    bearer.form.raw = "myhttp-secret://env/CORPO".into();
    // A senha do Basic é composta, e o servidor a devolve já decodificada.
    let mut basic = tab(&store, 0);
    basic.form.auth = AuthType::Basic;
    basic.form.auth_name = "myhttp-secret://env/USUARIO".into();
    basic.form.auth_value = "prefixo-{{cracha}}".into();

    for (edit, echo, masked) in [
        (
            &bearer,
            "valor-do-keyring e segredo-do-corpo",
            "•••• e ••••",
        ),
        (
            &basic,
            "usuario-do-cofre:prefixo-valor-do-keyring",
            "••••:••••",
        ),
    ] {
        let sent = send_with(&store, edit, &screen, &vault).ok().unwrap();
        // O servidor devolve as credenciais do envio, em texto e em cabeçalho.
        let body = format!(r#"{{"message":"Recusado {echo}"}}"#);
        let mask = masker(&sent.credentials);
        assert_eq!(mask(&body), format!(r#"{{"message":"Recusado {masked}"}}"#));
        assert_eq!(
            mask(&format!("Basic realm=\"{echo}\"")),
            format!("Basic realm=\"{masked}\"")
        );
    }
}

#[test]
fn the_preview_says_the_value_comes_from_the_vault() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    let variables = &mut screen.environment.as_mut().unwrap().variables;
    variables[0].value = KEY.into();
    // Um nome sem cara de credencial também não mostra a referência como valor.
    variables[1].value = "myhttp-secret://env/SERVIDOR".into();

    let inspected = store.inspect(&tab(&store, 0), &screen).unwrap();
    for name in ["cracha", "host"] {
        assert_eq!(used(&inspected, name).value, FROM_VAULT, "{name}");
        assert!(used(&inspected, name).sensitive, "{name}");
    }
    assert!(!inspected.auth.from_vault);

    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    for masked in [true, false] {
        let values = scopes.values(masked, None);
        assert_eq!(values["cracha"], FROM_VAULT);
        assert_eq!(values["base"], format!("http://{FROM_VAULT}"));
    }

    let mut direct = tab(&store, 0);
    direct.form.auth = AuthType::Bearer;
    direct.form.token = KEY.into();
    assert!(store.inspect(&direct, &screen).unwrap().auth.from_vault);
}

#[test]
fn the_rule_line_follows_what_is_on_screen() {
    let (_dir, mut store) = scoped();
    let rule = |store: &Store, edit: &Edit, screen: &Screen| {
        let edited = store.edited(edit).unwrap();
        store
            .scopes(edit.slot, None, edit.base.as_ref(), screen)
            .unwrap()
            .rule(edit.form.auth, Some(&edited))
    };
    let typed = |store: &Store, token: &str| {
        let mut edit = tab(store, 0);
        edit.form.auth = AuthType::Bearer;
        edit.form.token = token.into();
        edit
    };
    let none = Screen::default();
    assert!(rule(&store, &typed(&store, KEY), &none).from_vault);

    // O que está salvo tem a referência, mas a tela já mostra outro texto.
    let mut next = store.workspace().clone();
    next.collections[0].requests[0].auth_type = AuthType::Bearer;
    next.collections[0].requests[0].auth_value = KEY.into();
    store.write(next).unwrap();
    assert!(!rule(&store, &typed(&store, "texto"), &none).from_vault);

    // Regra herdada com a referência escrita direto na coleção.
    let node = NodeRef::Collection("c1".into());
    let mut form = store.scope_form(&node).unwrap();
    form.auth_fields.token = KEY.into();
    let mut screen = screen(&store);
    screen.scopes.push((node, form));
    let inherited = store
        .scopes(Some((0, 1)), None, None, &screen)
        .unwrap()
        .rule(AuthType::Inherit, None);
    assert!(inherited.from_vault);
}

#[test]
fn saving_a_scope_keeps_the_tree_order_and_declares_implicit_folders() {
    let dir = TempDir::new();
    let mut value = document();
    value["collections"][0]["folders"] = json!([]);
    value["collections"][0]["requests"] = json!([request_json("r0", "A"), request_json("r1", "B")]);
    write(&dir.file(), &value);
    let mut store = open(&dir.file());
    let node = NodeRef::Folder {
        collection: "c1".into(),
        path: "B".into(),
    };
    let mut form = store.scope_form(&node).unwrap();
    assert_eq!(form.auth, AuthType::Inherit);
    let before = fs::read(dir.file()).unwrap();
    store.save_scope(&node, &form, Active::Keep).unwrap();
    assert_eq!(fs::read(dir.file()).unwrap(), before);

    form.variables = vec![
        ("host".into(), "b.test".into()),
        (String::new(), String::new()),
    ];
    form.auth = AuthType::Bearer;
    form.auth_fields.token = "{{t}}".into();
    store.save_scope(&node, &form, Active::Keep).unwrap();
    let reopened = open(&dir.file());
    let names: Vec<_> = reopened.tree()[0]
        .folders
        .iter()
        .map(|folder| folder.name.as_str())
        .collect();
    assert_eq!(names, ["A", "B"]);
    let saved = reopened.scope_form(&node).unwrap();
    assert_eq!(saved.normalized(), form.normalized());

    form.variables = vec![("x".into(), "1".into()), ("x".into(), "2".into())];
    assert!(store.save_scope(&node, &form, Active::Keep).is_err());
    let gone = NodeRef::Folder {
        collection: "c1".into(),
        path: "C".into(),
    };
    assert!(store.save_scope(&gone, &saved, Active::Keep).is_err());
}

#[test]
fn prepares_get_and_preserves_headers_and_query() {
    let (_dir, store) = scoped();
    let mut edit = tab(&store, 0);
    edit.form.auth = AuthType::None;
    edit.form.url = "http://127.0.0.1/items?q=a%2Bb#local".into();
    edit.form.params = vec![Row::new("q", "a%2Bb")];
    edit.form.headers = vec![
        Row::new("X-Example", "one"),
        Row::new("X-Example", "two"),
        Row::new("Cookie", "s=1"),
    ];
    let sent = store.prepare(&edit, &screen(&store)).ok().unwrap();
    let request = sent.request;
    assert_eq!(request.url.as_str(), "http://127.0.0.1/items?q=a%2Bb");
    assert_eq!(request.headers.len(), 3);
    assert_eq!(request.headers[0].1, "one");
    assert_eq!(request.headers[1].1, "two");
    assert!(request.headers[2].1.is_sensitive());
    assert_eq!(sent.credentials, ["1"]);
}

#[test]
fn a_scheme_without_a_token_is_not_collected_as_a_credential() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "token".into(),
            value: String::new(),
            enabled: true,
            secret: false,
        });
    let mut edit = tab(&store, 0);
    edit.form.auth = AuthType::None;
    let mut collected = |value: &str| {
        edit.form.headers = vec![Row::new("Authorization", value)];
        store.prepare(&edit, &screen).ok().unwrap().credentials
    };
    assert!(collected("Bearer {{token}}").is_empty());
    assert_eq!(collected("abc123"), ["abc123"]);
}

#[test]
fn refuses_urls_with_credentials_and_invalid_headers() {
    let (_dir, store) = scoped();
    let mut edit = tab(&store, 0);
    edit.form.url = "https://user:password@localhost/".into();
    assert_eq!(
        refusal(&store, &edit, &screen(&store)).title,
        "URL inválida"
    );

    let mut edit = tab(&store, 0);
    edit.form.headers = vec![Row::new("X-Example", "{{quebra}}")];
    let mut screen = screen(&store);
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "quebra".into(),
            value: "line\r\nbreak".into(),
            enabled: true,
            secret: false,
        });
    assert_eq!(refusal(&store, &edit, &screen).title, "Cabeçalho inválido");
}

#[test]
fn credential_headers_are_recognized_by_name() {
    for name in [
        "Authorization",
        "proxy-authorization",
        "Cookie",
        "Set-Cookie",
        "X-Api-Key",
        "X-Auth-Token",
        "Client-Secret",
        "X-Goog-Api-Key",
        "Private-Key",
        "session_cookie",
    ] {
        assert!(sensitive_name(name), "{name}");
    }
    for name in ["Accept", "Content-Type", "X-Request-Id", ""] {
        assert!(!sensitive_name(name), "{name}");
    }
}

#[test]
fn available_variables_use_the_sending_precedence_and_mask_secrets() {
    let (_dir, store) = scoped();
    let scopes = store
        .scopes(Some((0, 0)), None, None, &screen(&store))
        .unwrap();
    let available = scopes.available();
    let find = |name: &str| {
        available
            .iter()
            .find(|variable| variable.name == name)
            .unwrap_or_else(|| panic!("{name} ausente em {available:?}"))
    };
    let host = find("host");
    assert_eq!(host.origin, "Ambiente Local");
    assert_eq!(host.value, "ambiente.test");
    let base = find("base");
    assert_eq!(base.origin, "Coleção Primeira");
    assert_eq!(base.value, "http://ambiente.test");
    // `cracha` é usado na autenticação e não pode mostrar "abc".
    assert_eq!(find("cracha").value, MASK);
    assert!(!format!("{available:?}").contains("abc"));

    // Sem ambiente ativo, a pasta vence a coleção.
    let mut none = screen(&store);
    none.environment = None;
    let scopes = store.scopes(Some((0, 0)), None, None, &none).unwrap();
    let available = scopes.available();
    let host = available
        .iter()
        .find(|variable| variable.name == "host")
        .unwrap();
    assert_eq!(host.origin, "Pasta Contas");
    assert_eq!(host.value, "pasta.test");
}

#[test]
fn available_masks_variables_used_only_in_the_unsaved_request() {
    for use_case in ["bearer", "header", "query"] {
        let (_dir, store) = scoped();
        let mut screen = screen(&store);
        screen
            .environment
            .as_mut()
            .unwrap()
            .variables
            .push(Variable {
                name: "chave".into(),
                value: "valor-visivel".into(),
                enabled: true,
                secret: false,
            });
        assert!(!sensitive_name("chave"));
        let mut edit = tab(&store, 0);
        edit.form.auth = AuthType::None;
        match use_case {
            "bearer" => {
                edit.form.auth = AuthType::Bearer;
                edit.form.token = "{{chave}}".into();
            }
            "header" => {
                edit.form.headers = vec![Row::new("X-Api-Key", "{{chave}}")];
            }
            "query" => {
                edit.form.url = "http://localhost/a?api_key={{chave}}".into();
                edit.form.params = vec![Row::new("api_key", "{{chave}}")];
            }
            _ => unreachable!(),
        }
        let request = store.edited(&edit).unwrap();
        let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
        let available = scopes.available_matching(Some(&request), "cha");
        let variable = available
            .iter()
            .find(|variable| variable.name == "chave")
            .unwrap_or_else(|| panic!("{use_case}: {available:?}"));
        assert_eq!(variable.value, MASK, "{use_case}");
        assert!(variable.sensitive, "{use_case}");
        assert!(
            !format!("{available:?}").contains("valor-visivel"),
            "{use_case}"
        );
        let inspected = store.inspect(&edit, &screen).unwrap();
        assert_eq!(used(&inspected, "chave").value, MASK, "{use_case}");
    }
}

#[test]
fn request_that_does_not_build_hides_every_listed_value() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "chave".into(),
            value: "valor-visivel".into(),
            enabled: true,
            secret: false,
        });
    let mut edit = tab(&store, 0);
    edit.form.auth = AuthType::Bearer;
    edit.form.token = "{{chave}}".into();
    // Uma linha com valor e sem nome: a requisição da tela não monta.
    edit.form.headers = vec![Row::new("", "sem-nome")];
    assert!(store.edited(&edit).is_err());
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    for query in ["", "cha"] {
        let available = scopes.available_for_screen(None, query);
        let variable = available
            .iter()
            .find(|variable| variable.name == "chave")
            .unwrap_or_else(|| panic!("{query:?}: {available:?}"));
        assert_eq!(variable.value, MASK, "{query:?}");
        assert!(variable.sensitive, "{query:?}");
        assert_eq!(variable.origin, "Ambiente Local", "{query:?}");
        assert!(
            !format!("{available:?}").contains("valor-visivel"),
            "{query:?}"
        );
        assert!(
            available.iter().all(|variable| variable.value == MASK),
            "{query:?}"
        );
    }
}

#[test]
fn available_keeps_a_variable_with_a_missing_or_cyclic_value() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    let variables = &mut screen.environment.as_mut().unwrap().variables;
    for (name, value) in [
        ("quebrada", "{{ausente}}"),
        ("ciclo", "{{ciclo}}"),
        ("token_quebrado", "{{ausente}}"),
    ] {
        variables.push(Variable {
            name: name.into(),
            value: value.into(),
            enabled: true,
            secret: false,
        });
    }
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    let available = scopes.available();
    let find = |name: &str| {
        available
            .iter()
            .find(|variable| variable.name == name)
            .unwrap_or_else(|| panic!("{name} ausente em {available:?}"))
    };
    for name in ["quebrada", "ciclo"] {
        assert_eq!(find(name).origin, "Ambiente Local", "{name}");
        assert!(find(name).value.is_empty(), "{name}");
    }
    assert_eq!(find("token_quebrado").value, MASK);
    assert!(!format!("{available:?}").contains("ausente"));
}

#[test]
fn faker_suggestions_come_after_user_variables_and_need_a_query() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "faker.nome".into(),
            value: "fixo".into(),
            enabled: true,
            secret: false,
        });
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();

    // Sem texto digitado, nenhum dado falso é sugerido.
    assert!(
        scopes
            .available_matching(None, "")
            .iter()
            .all(|variable| variable.origin != FAKE_ORIGIN)
    );
    // Letras que só aparecem em `faker` não puxam a lista inteira.
    for query in ["ke", "ker", "zzz"] {
        assert!(
            scopes
                .available_matching(None, query)
                .iter()
                .all(|variable| variable.origin != FAKE_ORIGIN),
            "{query}"
        );
    }

    // Um trecho do nome acha a chave, e a variável do usuário com o mesmo nome vence sem repetição.
    let named = scopes.available_matching(None, "nome");
    let user: Vec<_> = named
        .iter()
        .filter(|variable| variable.name == "faker.nome")
        .collect();
    assert_eq!(user.len(), 1, "{named:?}");
    assert_eq!(user[0].origin, "Ambiente Local");
    let primeiro = named
        .iter()
        .find(|variable| variable.name == "faker.primeiro_nome")
        .unwrap_or_else(|| panic!("{named:?}"));
    assert_eq!(primeiro.origin, FAKE_ORIGIN);
    let example = myhttp_core::FAKE_KEYS
        .iter()
        .find(|key| key.name == "primeiro_nome")
        .unwrap()
        .example;
    assert_eq!(primeiro.value, example);

    // `faker` lista todas as chaves, depois das variáveis do usuário.
    let all = scopes.available_matching(None, "faker");
    assert_eq!(all.len(), myhttp_core::FAKE_KEYS.len(), "{all:?}");
    let first_fake = all
        .iter()
        .position(|variable| variable.origin == FAKE_ORIGIN)
        .unwrap();
    assert_eq!(first_fake, 1, "{all:?}");
    assert_eq!(all[0].name, "faker.nome");

    // Sem requisição montada, os exemplos aparecem e as variáveis do usuário continuam ocultas.
    let screen_list = scopes.available_for_screen(None, "faker");
    let uuid = screen_list
        .iter()
        .find(|variable| variable.name == "faker.uuid")
        .unwrap();
    assert_eq!(uuid.origin, FAKE_ORIGIN);
    assert!(!uuid.sensitive);
    assert_ne!(uuid.value, MASK);
    let user_screen = screen_list
        .iter()
        .find(|variable| variable.name == "faker.nome")
        .unwrap();
    assert_eq!(user_screen.value, MASK);
}

#[test]
fn faker_references_are_not_reported_missing_and_change_on_send() {
    let (_dir, store) = scoped();
    let screen = screen(&store);
    let mut edit = tab(&store, 0);
    edit.form.headers = vec![Row::new("X-Id", "{{faker.uuid}}")];

    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(inspected.errors.is_empty(), "{:?}", inspected.errors);
    let variable = used(&inspected, "faker.uuid");
    assert_eq!(variable.value, "muda a cada envio");
    assert_eq!(variable.origin, FAKE_ORIGIN);

    let first = store.prepare(&edit, &screen).ok().unwrap().request;
    let second = store.prepare(&edit, &screen).ok().unwrap().request;
    assert_ne!(header(&first, "x-id"), header(&second, "x-id"));
}

#[test]
fn user_variable_named_like_fake_data_is_not_labeled_as_fake() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    // Definida pelo usuário com um valor que não resolve: é a variável dele, não um dado falso.
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "faker.nome".into(),
            value: "{{nao_existe}}".into(),
            enabled: true,
            secret: false,
        });
    let mut edit = tab(&store, 0);
    edit.form.headers = vec![Row::new("X-Nome", "{{faker.nome}}")];

    let inspected = store.inspect(&edit, &screen).unwrap();
    assert!(
        inspected
            .variables
            .iter()
            .all(|variable| variable.origin != FAKE_ORIGIN),
        "{:?}",
        inspected.variables
    );
    assert!(
        inspected
            .errors
            .iter()
            .any(|error| error.contains("nao_existe")),
        "{:?}",
        inspected.errors
    );
}

#[test]
fn fake_data_stays_fake_when_only_a_sibling_folder_defines_its_name() {
    let (_dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    // A pasta "Contas" não é ancestral da requisição da raiz (índice 1): o núcleo não a usa.
    next.collections[0].folders[0]
        .variables
        .insert("faker.nome".into(), "da-pasta".into());
    store.write(next).unwrap();
    let screen = screen(&store);
    let mut edit = tab(&store, 1);
    edit.form.headers = vec![Row::new("X-Nome", "{{faker.nome}}")];

    let inspected = store.inspect(&edit, &screen).unwrap();
    assert_eq!(used(&inspected, "faker.nome").origin, FAKE_ORIGIN);
}

fn diagnose_scopes(scopes: &Scopes, template: &str) -> Option<String> {
    let variables: std::collections::HashMap<gpui_kit::SharedString, gpui_kit::SharedString> =
        scopes
            .raw_definitions()
            .into_iter()
            .map(|(name, value)| (name.into(), value.into()))
            .collect();
    crate::json_format::diagnose_json("JSON", template, &variables, "Local")
}

#[test]
fn json_warning_resolves_raw_winning_definitions_through_scopes() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "x".into(),
            value: "{{faker.nome}}".into(),
            enabled: true,
            secret: false,
        });
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    assert_eq!(scopes.raw_definitions()["x"], "{{faker.nome}}");
    assert_eq!(diagnose_scopes(&scopes, r#"{"n": {{x}}}"#), None);

    // A variável do usuário que sobrescreve `faker.nome` não some do aviso.
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "faker.nome".into(),
            value: "{{nao_existe}}".into(),
            enabled: true,
            secret: false,
        });
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    assert_eq!(scopes.raw_definitions()["faker.nome"], "{{nao_existe}}");
    let diagnostic = diagnose_scopes(&scopes, r#"{"nome": {{faker.nome}}}"#).unwrap();
    assert!(diagnostic.contains("variável não definida"), "{diagnostic}");
    assert!(diagnostic.contains("{{nao_existe}}"), "{diagnostic}");
    assert!(!diagnostic.contains("JSON inválido"), "{diagnostic}");
}

#[test]
fn json_warning_reports_a_variable_cycle_in_raw_definitions() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    let variables = &mut screen.environment.as_mut().unwrap().variables;
    variables.push(Variable {
        name: "faker.nome".into(),
        value: "{{ciclo}}".into(),
        enabled: true,
        secret: false,
    });
    variables.push(Variable {
        name: "ciclo".into(),
        value: "{{faker.nome}}".into(),
        enabled: true,
        secret: false,
    });
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    let raw = scopes.raw_definitions();
    assert_eq!(raw["faker.nome"], "{{ciclo}}");
    assert_eq!(raw["ciclo"], "{{faker.nome}}");
    let diagnostic = diagnose_scopes(&scopes, r#"{"nome": {{faker.nome}}}"#).unwrap();
    assert!(diagnostic.contains("circular"), "{diagnostic}");
    assert!(!diagnostic.contains("JSON inválido"), "{diagnostic}");
}

#[test]
fn json_warning_uses_the_core_precedence_for_raw_definitions() {
    let (_dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    next.collections[0]
        .variables
        .insert("escolha".into(), "{{ausente_colecao}}".into());
    next.environments[0]
        .variables
        .insert("escolha".into(), "{{ausente_ambiente}}".into());
    next.collections[0].requests[0]
        .variables
        .insert("escolha".into(), "{{ausente_requisicao}}".into());
    store.write(next).unwrap();

    let current = screen(&store);
    let scopes = store.scopes(Some((0, 0)), None, None, &current).unwrap();
    assert_eq!(
        scopes.raw_definitions()["escolha"],
        "{{ausente_requisicao}}"
    );
    let diagnostic = diagnose_scopes(&scopes, r#"{"v": {{escolha}}}"#).unwrap();
    assert!(diagnostic.contains("ausente_requisicao"), "{diagnostic}");

    let mut next = store.workspace().clone();
    next.collections[0].requests[0].variables.remove("escolha");
    store.write(next).unwrap();
    let current = screen(&store);
    let scopes = store.scopes(Some((0, 0)), None, None, &current).unwrap();
    assert_eq!(scopes.raw_definitions()["escolha"], "{{ausente_ambiente}}");
    let diagnostic = diagnose_scopes(&scopes, r#"{"v": {{escolha}}}"#).unwrap();
    assert!(diagnostic.contains("ausente_ambiente"), "{diagnostic}");

    let mut next = store.workspace().clone();
    next.environments[0].variables.remove("escolha");
    store.write(next).unwrap();
    let current = screen(&store);
    let scopes = store.scopes(Some((0, 0)), None, None, &current).unwrap();
    assert_eq!(scopes.raw_definitions()["escolha"], "{{ausente_colecao}}");
    let diagnostic = diagnose_scopes(&scopes, r#"{"v": {{escolha}}}"#).unwrap();
    assert!(diagnostic.contains("ausente_colecao"), "{diagnostic}");
}

/// Pasta irmã de "Contas", que não é ancestral da requisição `r2`, define só `so_b`; `x` vai
/// para o ambiente, como `{{faker.nome}}`.
fn sibling_folder_setup() -> (TempDir, Store, Screen) {
    let (dir, mut store) = scoped();
    let mut next = store.workspace().clone();
    let mut sibling = next.collections[0].folders[0].clone();
    sibling.id = "f2".into();
    sibling.path = "Outra".into();
    sibling.variables.clear();
    sibling.variables.insert("so_b".into(), "da-outra".into());
    next.collections[0].folders.push(sibling);
    store.write(next).unwrap();
    let mut screen = screen(&store);
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "x".into(),
            value: "{{faker.nome}}".into(),
            enabled: true,
            secret: false,
        });
    (dir, store, screen)
}

#[test]
fn a_name_of_a_sibling_folder_does_not_silence_the_json_warning() {
    let (_dir, store, screen) = sibling_folder_setup();
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    let raw = scopes.raw_definitions();
    assert_eq!(raw["x"], "{{faker.nome}}");
    assert!(!raw.contains_key("so_b"));
    assert_eq!(diagnose_scopes(&scopes, r#"{"n": {{x}}}"#), None);

    let diagnostic = diagnose_scopes(&scopes, r#"{"b": {{so_b}}}"#).unwrap();
    assert!(diagnostic.contains("variável não definida"), "{diagnostic}");
    assert!(diagnostic.contains("{{so_b}}"), "{diagnostic}");
}

#[test]
fn a_name_of_a_sibling_folder_does_not_empty_the_listed_variables() {
    let (_dir, store, screen) = sibling_folder_setup();
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    let available = scopes.available();
    let find = |name: &str| {
        available
            .iter()
            .find(|variable| variable.name == name)
            .unwrap_or_else(|| panic!("{name} ausente em {available:?}"))
    };
    assert_eq!(find("x").origin, "Ambiente Local");
    assert_eq!(find("host").origin, "Ambiente Local");
    assert_eq!(find("base").origin, "Coleção Primeira");
    assert!(available.iter().all(|variable| variable.name != "so_b"));
}

#[test]
fn raw_definitions_keep_vault_values_hidden() {
    let (_dir, store) = scoped();
    let mut screen = screen(&store);
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(Variable {
            name: "cofre".into(),
            value: "myhttp-secret://env/SEGREDO".into(),
            enabled: true,
            secret: false,
        });
    let scopes = store.scopes(Some((0, 0)), None, None, &screen).unwrap();
    let raw = scopes.raw_definitions();
    assert_eq!(raw["cofre"], FROM_VAULT);
    let diagnostic = diagnose_scopes(&scopes, r#"{"v": {{cofre}}}"#).unwrap();
    assert!(!diagnostic.contains("myhttp-secret"), "{diagnostic}");
    assert!(!diagnostic.contains("SEGREDO"), "{diagnostic}");
}
