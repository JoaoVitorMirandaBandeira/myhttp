//! Envio, inspeção e escopos.

use super::{
    super::{
        keep_origins,
        preview::{MASK, UsedVariable},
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

    post.form.body_kind = BodyKind::GraphQl;
    let error = refusal(&store, &post, &screen(&store));
    assert!(error.detail.contains("GraphQL"), "{}", error.detail);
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
    assert_eq!(sent.auth.kind, AuthType::ApiQuery);
    assert_eq!(sent.auth.origin, "Requisição");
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
    assert_eq!(sent.auth.origin, "Pasta Contas");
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
    let error = refusal(&store, &tab(&store, 0), &screen);
    assert_eq!(error.title, "Credencial não suportada");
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
    ] {
        assert!(sensitive_name(name), "{name}");
    }
    for name in ["Accept", "Content-Type", "X-Request-Id", ""] {
        assert!(!sensitive_name(name), "{name}");
    }
}
