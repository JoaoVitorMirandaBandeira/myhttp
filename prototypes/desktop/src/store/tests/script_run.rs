use std::{
    cell::Cell,
    fs,
    time::{Duration, SystemTime},
};

use myhttp_history::{History, HttpVersion, Outcome};
use myhttp_script::{Body, ScriptRequest, ScriptResponse};
use myhttp_secrets::{MapEnv, Redactor, SecretResolver, UnavailableStore};
use myhttp_transport::CancelHandle;

use super::*;
use crate::{
    body::BodyKind,
    store::{
        Dispatch, from_session,
        scripts::{
            Phase, ScriptJob, VaultKind, apply_env_changes, run_script, run_script_with,
            script_request,
        },
        vault::save_session_in,
    },
};

/// A tela com o ambiente salvo na posição dada e sem edições pendentes.
fn screen_of(store: &Store, slot: usize) -> Screen {
    Screen {
        environment: Some(env_form(&store.workspace().environments[slot])),
        environment_slot: Some(slot),
        scopes: Vec::new(),
    }
}

/// Um script de antes, rodado como o envio roda: no segundo plano, com o ambiente da tela.
fn before(store: &Store, edit: &Edit, screen: &Screen, script: &str) -> ScriptResult {
    let plan = store.script_plan(edit, screen).unwrap();
    let has_environment = screen.environment.is_some();
    run_script(ScriptJob::new(
        Phase::Before,
        script.to_owned(),
        plan,
        has_environment,
        CancelHandle::new(),
    ))
}

/// Ambiente com o token do arquivo e uma requisição que o usa na URL.
fn document_with_token() -> Value {
    let mut document = document();
    document["environments"][0]["variables"]["token"] = json!("antigo");
    document["collections"][0]["requests"][0]["url"] = json!("{{baseUrl}}/{{token}}");
    document
}

#[test]
fn o_login_grava_e_a_requisicao_seguinte_usa_o_valor() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let mut store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));

    let result = before(&store, &login, &screen_of(&store, 0), "env.token = 'novo';");
    assert!(result.report.failure.is_none());
    assert_eq!(
        result.changes,
        [("token".to_owned(), Some("novo".to_owned()))]
    );
    store.save_script_env(0, &result.changes).unwrap();

    let saved = &store.workspace().environments[0];
    assert_eq!(saved.variables["token"], "novo");
    let next = store
        .prepare(&login, &screen_of(&store, 0))
        .unwrap_or_else(|error| panic!("{}", error.detail));
    // A consulta da requisição de exemplo fica; o caminho é o que a variável troca.
    assert_eq!(next.request.url.path(), "/novo");
}

#[test]
fn um_login_que_falha_nao_apaga_o_token_anterior() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));

    let result = before(
        &store,
        &login,
        &screen_of(&store, 0),
        "env.token = 'novo';\nthrow new Error('falhou');",
    );
    let failure = result.report.failure.expect("o script falhou");
    assert!(failure.message.contains("falhou"), "{}", failure.message);
    assert_eq!(failure.line, Some(2));
    assert!(result.changes.is_empty());
    assert!(result.request.is_none());
    assert_eq!(
        store.workspace().environments[0].variables["token"],
        "antigo"
    );
}

#[test]
fn a_edicao_pendente_do_ambiente_nao_vai_para_o_arquivo() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let mut store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let mut screen = screen_of(&store, 0);
    // Edição que o usuário ainda não salvou na tela.
    let environment = screen.environment.as_mut().unwrap();
    environment
        .variables
        .iter_mut()
        .find(|variable| variable.name == "baseUrl")
        .unwrap()
        .value = "http://pendente".to_owned();

    let result = before(&store, &login, &screen, "env.token = 'novo';");
    store.save_script_env(0, &result.changes).unwrap();

    let saved = &store.workspace().environments[0];
    assert_eq!(saved.variables["token"], "novo");
    assert_eq!(saved.variables["baseUrl"], "http://localhost");
}

#[test]
fn o_script_usa_o_ambiente_da_tela_e_nao_o_outro_salvo() {
    let dir = TempDir::new();
    let mut document = document_with_token();
    document["environments"]
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "e2", "name": "Outra", "variables": {"token": "dois"}}));
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));

    // O script lê o ambiente da tela do envio, e não outro ambiente salvo no arquivo.
    let result = before(
        &store,
        &login,
        &screen_of(&store, 0),
        "env.lido = env.token;",
    );
    assert_eq!(
        result.changes,
        [("lido".to_owned(), Some("antigo".to_owned()))]
    );
}

#[test]
fn variavel_repetida_desativada_nao_impede_a_ativa() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let mut form = env_form(&store.workspace().environments[0]);
    form.variables.push(Variable {
        name: "token".to_owned(),
        value: "velho".to_owned(),
        enabled: false,
        secret: false,
    });

    apply_env_changes(&mut form, &[("token".to_owned(), Some("novo".to_owned()))]);
    let token: Vec<_> = form
        .variables
        .iter()
        .filter(|variable| variable.name == "token")
        .map(|variable| (variable.enabled, variable.value.as_str()))
        .collect();
    assert_eq!(token, [(true, "novo"), (false, "velho")]);

    // A desativada continua no arquivo, e a ativa, gravada, não repete o nome.
    let saved = apply_env_form(&store.workspace().environments[0], &form).unwrap();
    assert_eq!(saved.variables["token"], "novo");
    assert_eq!(
        saved.extra["desktop_disabled_variables"][0]["value"],
        "velho"
    );
}

#[test]
fn apagar_no_script_tira_so_a_linha_ativa() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));

    let result = before(&store, &login, &screen_of(&store, 0), "delete env.token;");
    assert_eq!(result.changes, [("token".to_owned(), None)]);
    let mut form = env_form(&store.workspace().environments[0]);
    apply_env_changes(&mut form, &result.changes);
    assert!(
        form.variables
            .iter()
            .all(|variable| variable.name != "token")
    );
}

#[test]
fn sem_ambiente_a_gravacao_e_recusada_com_mensagem_clara() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = Screen::default();

    let result = before(&store, &login, &screen, "env.token = 'novo';");
    let failure = result.report.failure.expect("gravar sem ambiente falha");
    assert_eq!(
        failure.message,
        "Escolha um ambiente para o script gravar variáveis."
    );
    assert!(result.changes.is_empty());
}

#[test]
fn variavel_da_requisicao_vence_o_ambiente_e_gera_aviso() {
    let dir = TempDir::new();
    let mut document = document_with_token();
    document["collections"][0]["requests"][0]["variables"] = json!({"token": "da-requisicao"});
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen_of(&store, 0);

    assert_eq!(
        store.shadowed_names(&login, &screen, &["token", "baseUrl"]),
        ["token"]
    );
}

#[test]
fn corpo_json_com_variavel_sem_aspas_chega_como_objeto_e_volta_como_texto() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let mut login = edit(Some((0, 0)), form_at(&store, 0, 0));
    login.form.body_kind = BodyKind::Raw;
    login.form.raw_format = 0;
    login.form.raw = r#"{"n": {{x}}}"#.to_owned();
    let input = script_request(&login.form);
    assert_eq!(input.body, Body::Json(r#"{"n": {{x}}}"#.to_owned()));

    let result = before(&store, &login, &screen_of(&store, 0), "req.body.m = 1;");
    let output = result.request.expect("o script mudou o corpo");
    assert_eq!(output.body, Body::Json(r#"{"n":{{x}},"m":1}"#.to_owned()));
    apply_script_request(&mut login, &input, &output).unwrap();
    assert_eq!(login.form.raw, r#"{"n":{{x}},"m":1}"#);
}

#[test]
fn corpo_de_texto_que_parece_json_continua_texto_para_o_script() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let mut login = edit(Some((0, 0)), form_at(&store, 0, 0));
    login.form.body_kind = BodyKind::Raw;
    login.form.raw_format = 1;
    login.form.raw = r#"{"a":1}"#.to_owned();

    let result = before(
        &store,
        &login,
        &screen_of(&store, 0),
        "env.tipo = typeof req.body;",
    );
    assert_eq!(
        result.changes,
        [("tipo".to_owned(), Some("string".to_owned()))]
    );
}

#[test]
fn parametro_e_cabecalho_desativados_nao_chegam_ao_script() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let mut login = edit(Some((0, 0)), form_at(&store, 0, 0));
    login.form.url = "http://localhost/x?a=1".to_owned();
    login.form.params = vec![
        Row {
            key: "a".to_owned(),
            value: "1".to_owned(),
            enabled: true,
            ..Row::default()
        },
        Row {
            key: "b".to_owned(),
            value: "2".to_owned(),
            enabled: false,
            ..Row::default()
        },
    ];
    login.form.headers = vec![
        Row {
            key: "X-On".to_owned(),
            value: "1".to_owned(),
            enabled: true,
            ..Row::default()
        },
        Row {
            key: "X-Off".to_owned(),
            value: "2".to_owned(),
            enabled: false,
            ..Row::default()
        },
    ];
    let input = script_request(&login.form);
    assert_eq!(input.url, "http://localhost/x?a=1");
    assert_eq!(input.headers, [("X-On".to_owned(), "1".to_owned())]);

    let output = ScriptRequest {
        url: "http://localhost/x?a=3".to_owned(),
        ..input.clone()
    };
    apply_script_request(&mut login, &input, &output).unwrap();
    assert_eq!(login.form.url, "http://localhost/x?a=3");
    let rows: Vec<_> = login
        .form
        .params
        .iter()
        .map(|row| (row.key.as_str(), row.value.as_str(), row.enabled))
        .collect();
    assert_eq!(rows, [("a", "3", true), ("b", "2", false)]);
}

#[test]
fn cabecalho_mudado_pelo_script_mantem_os_desativados() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let mut login = edit(Some((0, 0)), form_at(&store, 0, 0));
    login.form.headers = vec![Row {
        key: "X-Off".to_owned(),
        value: "2".to_owned(),
        enabled: false,
        ..Row::default()
    }];
    let input = script_request(&login.form);
    let output = ScriptRequest {
        headers: vec![("X-Novo".to_owned(), "9".to_owned())],
        ..input.clone()
    };
    apply_script_request(&mut login, &input, &output).unwrap();
    let rows: Vec<_> = login
        .form
        .headers
        .iter()
        .map(|row| (row.key.as_str(), row.enabled))
        .collect();
    assert_eq!(rows, [("X-Novo", true), ("X-Off", false)]);
}

#[test]
fn corpo_multipart_nao_fica_disponivel_para_o_script() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let mut login = edit(Some((0, 0)), form_at(&store, 0, 0));
    login.form.body_kind = BodyKind::FormData;

    let result = before(&store, &login, &screen_of(&store, 0), "req.body;");
    let failure = result.report.failure.expect("multipart não tem corpo");
    assert!(
        failure.message.contains("Corpo indisponível em multipart"),
        "{}",
        failure.message
    );
}

#[test]
fn o_resultado_do_script_nao_mostra_o_valor_gravado_no_cofre_em_registros() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));

    let result = before(
        &store,
        &login,
        &screen_of(&store, 0),
        "console.log('pronto'); teste('ok', 1 === 1);",
    );
    assert_eq!(result.report.logs, ["pronto"]);
    assert_eq!(result.report.passed(), 1);
    assert!(result.changes.is_empty());
}

/// Cofre de sessão de teste: a memória do envio, sem o keyring do sistema.
fn session_resolver() -> SecretResolver {
    SecretResolver::new(
        Box::new(UnavailableStore::locked()),
        Box::<MapEnv>::default(),
    )
}

/// Ambiente com o token numa referência do cofre de sessão, e a requisição que o usa na URL.
fn document_with_session_token(resolver: &SecretResolver) -> (Value, String) {
    let reference = save_session_in(resolver, "antigo-na-sessao").unwrap();
    let mut document = document();
    document["environments"][0]["variables"]["token"] = json!(reference);
    document["collections"][0]["requests"][0]["url"] = json!("{{baseUrl}}/{{token}}");
    (document, reference)
}

/// Um script de depois, rodado como o envio roda, com uma resposta de teste.
fn after(store: &Store, edit: &Edit, screen: &Screen, script: &str) -> ScriptResult {
    let plan = store.script_plan(edit, screen).unwrap();
    let response = ScriptResponse {
        status: 200,
        headers: Vec::new(),
        text: "{}".to_owned(),
        tempo: 1,
    };
    run_script(
        ScriptJob::new(
            Phase::After,
            script.to_owned(),
            plan,
            screen.environment.is_some(),
            CancelHandle::new(),
        )
        .after_response(response, Redactor::new(Vec::<String>::new())),
    )
}

/// Os exemplos do guia (seção Scripts) e os textos do editor vazio rodam como escritos.
#[test]
fn exemplos_do_guia_e_do_editor_rodam_como_escritos() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen_of(&store, 0);

    // Antes de enviar: id e data. `new Date()` é o do motor, com a hora de agora.
    let result = before(
        &store,
        &login,
        &screen,
        "req.headers[\"X-Correlation-Id\"] = faker.uuid();\nreq.headers[\"X-Enviado-Em\"] = new Date().toISOString();",
    );
    assert!(
        result.report.failure.is_none(),
        "{:?}",
        result.report.failure
    );
    let request = result.request.expect("o script mudou os cabeçalhos");
    let sent = request
        .headers
        .iter()
        .find(|(name, _)| name == "X-Enviado-Em")
        .map(|(_, value)| value.clone())
        .unwrap_or_default();
    assert!(sent.len() >= 20 && sent.ends_with('Z'), "{sent}");

    // Depois da resposta: login que grava o token, com a resposta de um login.
    let response = ScriptResponse {
        status: 200,
        headers: Vec::new(),
        text: "{\"token\":\"novo\"}".to_owned(),
        tempo: 3,
    };
    let plan = store.script_plan(&login, &screen).unwrap();
    let login_result = run_script(
        ScriptJob::new(
            Phase::After,
            "teste(\"login deu 200\", res.status === 200);\nif (res.body && res.body.token) env.token = res.body.token;".to_owned(),
            plan,
            true,
            CancelHandle::new(),
        )
        .after_response(response, Redactor::new(Vec::<String>::new())),
    );
    assert!(login_result.report.failure.is_none());
    assert_eq!(login_result.report.passed(), 1);
    assert_eq!(
        login_result.changes,
        [("token".to_owned(), Some("novo".to_owned()))]
    );

    // Depois da resposta: teste de status e de tempo, e uma linha de console.
    let result = after(
        &store,
        &login,
        &screen,
        "teste(\"status 2xx\", res.status >= 200 && res.status < 300);\nteste(\"responde em menos de 1 s\", res.tempo < 1000);\nconsole.log(\"tempo:\", res.tempo, \"ms\");",
    );
    assert!(
        result.report.failure.is_none(),
        "{:?}",
        result.report.failure
    );
    assert_eq!(result.report.passed(), 2);
    assert_eq!(result.report.logs, ["tempo: 1 ms"]);

    // Os dois textos de exemplo do editor são comentários: não gravam nem enviam nada.
    for hint in [
        crate::script_tab::BEFORE_HINT,
        crate::script_tab::AFTER_HINT,
    ] {
        let result = after(&store, &login, &screen, hint);
        assert!(result.report.failure.is_none(), "{hint}");
        assert!(
            result.changes.is_empty() && result.request.is_none(),
            "{hint}"
        );
    }
}

#[test]
fn o_depois_que_falha_mantem_o_que_gravou_antes_do_erro() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));

    let result = after(
        &store,
        &login,
        &screen_of(&store, 0),
        "env.token = 'depois';\nthrow new Error('falhou');",
    );
    let failure = result.report.failure.expect("o script falhou");
    assert_eq!(failure.line, Some(2));
    assert_eq!(
        result.changes,
        [("token".to_owned(), Some("depois".to_owned()))]
    );
    assert!(result.request.is_none());
}

#[test]
fn antes_que_falha_nao_chega_ao_cofre_nem_muda_o_req() {
    let dir = TempDir::new();
    let resolver = session_resolver();
    let (document, _) = document_with_session_token(&resolver);
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let plan = store.script_plan(&login, &screen_of(&store, 0)).unwrap();
    let job = ScriptJob::new(
        Phase::Before,
        "env.token = 'novo';\nreq.url = req.url + '?x=1';\nthrow new Error('falhou');".to_owned(),
        plan,
        true,
        CancelHandle::new(),
    );

    let writes = Cell::new(0);
    let result = run_script_with(job, |_, _, value| {
        writes.set(writes.get() + 1);
        save_session_in(&resolver, value).map_err(|error| error.message)
    });
    assert!(result.report.failure.is_some());
    assert_eq!(writes.get(), 0, "o cofre não pode receber nada");
    assert!(result.changes.is_empty());
    assert!(result.request.is_none());
}

#[test]
fn antes_cancelado_nao_grava_nada() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let plan = store.script_plan(&login, &screen_of(&store, 0)).unwrap();
    let cancel = CancelHandle::new();
    cancel.cancel();

    let result = run_script(ScriptJob::new(
        Phase::Before,
        "env.token = 'novo';\nwhile (true) {}".to_owned(),
        plan,
        true,
        cancel,
    ));
    let failure = result.report.failure.expect("cancelado é falha");
    assert_eq!(failure.message, "O script foi cancelado.");
    assert!(result.changes.is_empty());
    assert!(result.request.is_none());
}

#[test]
fn gravacao_no_cofre_de_sessao_troca_a_referencia_e_o_envio_le_o_valor_novo() {
    let dir = TempDir::new();
    let resolver = session_resolver();
    let (document, reference) = document_with_session_token(&resolver);
    write(&dir.file(), &document);
    let mut store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen_of(&store, 0);
    let plan = store.script_plan(&login, &screen).unwrap();
    assert_eq!(plan.vault.get("token"), Some(&VaultKind::Session));

    let job = ScriptJob::new(
        Phase::Before,
        "env.token = 'novo-valor';".to_owned(),
        plan,
        true,
        CancelHandle::new(),
    );
    let result = run_script_with(job, |_, _, value| {
        save_session_in(&resolver, value).map_err(|error| error.message)
    });
    assert!(result.report.failure.is_none());
    // O arquivo recebe a referência nova, nunca o valor.
    let [(name, Some(new_reference))] = result.changes.as_slice() else {
        panic!("uma mudança: {:?}", result.changes);
    };
    assert_eq!(name, "token");
    assert!(from_session(new_reference), "{new_reference}");
    assert_ne!(new_reference, &reference);
    assert!(!new_reference.contains("novo-valor"), "{new_reference}");
    // O valor novo fica para o mascaramento do envio.
    assert_eq!(result.secrets, ["novo-valor"]);

    store.save_script_env(0, &result.changes).unwrap();
    assert_eq!(
        store.workspace().environments[0].variables["token"],
        new_reference.as_str()
    );
    // O envio seguinte resolve a referência nova no cofre e usa o valor novo.
    let outgoing = store
        .outgoing(&login, &screen_of(&store, 0))
        .unwrap_or_else(|error| panic!("{}", error.detail));
    let sent = outgoing
        .prepare(|reference| resolver.resolve(reference))
        .unwrap_or_else(|error| panic!("{}", error.detail));
    assert_eq!(sent.request.url.path(), "/novo-valor");
}

#[test]
fn antes_mascara_o_segredo_lido_no_registro_e_na_falha() {
    let dir = TempDir::new();
    let mut document = document_with_token();
    document["environments"][0]["variables"]["token"] = json!("segredo-literal-123");
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));

    let result = before(
        &store,
        &login,
        &screen_of(&store, 0),
        "console.log('lido: ' + env.token);\nthrow new Error('falhou com ' + env.token);",
    );
    assert_eq!(result.report.logs.len(), 1);
    assert!(
        result.report.logs[0].starts_with("lido: "),
        "{:?}",
        result.report.logs
    );
    assert!(!result.report.logs[0].contains("segredo-literal-123"));
    let failure = result.report.failure.expect("o script falhou");
    assert!(failure.message.contains("falhou"), "{}", failure.message);
    assert!(
        !failure.message.contains("segredo-literal-123"),
        "{}",
        failure.message
    );
}

#[test]
fn segredo_copiado_para_a_url_pelo_script_nao_vai_para_o_historico() {
    const SECRET: &str = "segredo-do-login-987";
    let dir = TempDir::new();
    let mut document = document_with_token();
    document["environments"][0]["variables"]["token"] = json!(SECRET);
    // A URL não cita {{token}}: o valor só chega à requisição pelo script.
    document["collections"][0]["requests"][0]["url"] = json!("{{baseUrl}}/ok");
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let mut login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen_of(&store, 0);
    let input = script_request(&login.form);

    // O script copia o valor sensível do ambiente para a URL, onde ele não é mais uma variável.
    let ScriptResult {
        request, secrets, ..
    } = before(
        &store,
        &login,
        &screen,
        "req.url = req.url + '?k=' + env.token;",
    );
    let output = request.expect("o script mudou a URL");
    apply_script_request(&mut login, &input, &output).unwrap();

    // Como a janela monta o envio: o que o script trouxe entra no envio e no histórico.
    let resolver = session_resolver();
    let sent = store
        .outgoing(&login, &screen)
        .unwrap_or_else(|error| panic!("{}", error.detail))
        .with_secrets(secrets.clone())
        .prepare(|reference| resolver.resolve(reference))
        .unwrap_or_else(|error| panic!("{}", error.detail));
    assert!(sent.request.url.to_string().contains(SECRET));
    let dispatch = Dispatch {
        url: sent.request.url.to_string(),
        credentials: sent.credentials,
        redactor: sent.redactor,
        sent_at: SystemTime::now(),
    };
    let path = dir.0.join("dados/history.json");
    let history = History::new(&path);
    store
        .history_snapshot(&login, &screen, "e1")
        .unwrap()
        .with_secrets(secrets)
        .record(
            &history,
            &dispatch,
            Outcome::Response {
                status: 201,
                version: HttpVersion::Http11,
                size: 2,
            },
            Duration::from_millis(1),
            SystemTime::now(),
        )
        .unwrap();

    let written = fs::read_to_string(&path).unwrap();
    assert!(!written.contains(SECRET), "{written}");
}
