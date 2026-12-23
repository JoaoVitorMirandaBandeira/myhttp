use std::{
    cell::{Cell, RefCell},
    fs,
    time::{Duration, SystemTime},
};

use myhttp_history::{History, HttpVersion, Outcome};
use myhttp_script::{Body, ScriptRequest, ScriptResponse};
use myhttp_secrets::{MapEnv, Redactor, SecretRef, SecretResolver, UnavailableStore};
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
    const NEW: &str = "valor-gravado-no-cofre-77";
    let dir = TempDir::new();
    let resolver = session_resolver();
    let (document, reference) = document_with_session_token(&resolver);
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let plan = store.script_plan(&login, &screen_of(&store, 0)).unwrap();

    // Grava no cofre de sessão, registra o valor em log e em nome de teste.
    let script = format!(
        "console.log('pronto'); env.token = '{NEW}'; console.log('gravou ' + env.token);\n\
         teste('ok', 1 === 1); teste('com ' + env.token, env.token === '{NEW}');"
    );
    let writes = Cell::new(0);
    let result = run_script_with(
        ScriptJob::new(Phase::Before, script, plan, true, CancelHandle::new()),
        |_, _, value| {
            writes.set(writes.get() + 1);
            save_session_in(&resolver, value).map_err(|error| error.message)
        },
    );
    assert_eq!(writes.get(), 1, "a gravação foi ao cofre");
    assert!(
        result.report.failure.is_none(),
        "{:?}",
        result.report.failure
    );
    assert_eq!(result.report.logs.len(), 2, "{:?}", result.report.logs);
    assert_eq!(result.report.logs[0], "pronto");
    assert!(result.report.logs[1].starts_with("gravou "));
    assert!(
        !result.report.logs[1].contains(NEW),
        "{:?}",
        result.report.logs
    );
    assert_eq!(result.report.passed(), 2);
    assert!(
        !result.report.tests[1].name.contains(NEW),
        "{:?}",
        result.report.tests
    );

    let [(name, Some(new_reference))] = result.changes.as_slice() else {
        panic!("uma mudança: {:?}", result.changes);
    };
    assert_eq!(name, "token");
    assert!(from_session(new_reference), "{new_reference}");
    assert_ne!(new_reference, &reference);
    assert!(
        result.secrets.contains(&NEW.to_owned()),
        "{:?}",
        result.secrets
    );
}

#[test]
fn valor_gravado_em_variavel_oculta_nao_aparece_nos_registros_nem_no_erro() {
    const SECRET: &str = "codigo-secreto-em-texto-claro-42";
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let mut screen = screen_of(&store, 0);
    // Secreta, sem nome sensível e fora do cofre: o valor gravado é gravado em texto claro.
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(crate::store::Variable {
            name: "codigo".into(),
            value: String::new(),
            enabled: true,
            secret: true,
        });

    let result = before(
        &store,
        &login,
        &screen,
        &format!(
            "env.codigo = '{SECRET}';\nconsole.log('codigo ' + env.codigo);\nteste('valor ' + env.codigo, false);"
        ),
    );
    assert_eq!(result.report.logs.len(), 1, "{:?}", result.report.logs);
    assert!(
        !result.report.logs[0].contains(SECRET),
        "{:?}",
        result.report.logs
    );
    assert!(
        !result.report.tests[0].name.contains(SECRET),
        "{:?}",
        result.report.tests
    );
    assert_eq!(
        result.changes,
        [("codigo".to_owned(), Some(SECRET.to_owned()))]
    );
    assert!(result.secrets.contains(&SECRET.to_owned()));

    // Antes que falha depois de gravar: o motor descarta a gravação, mas o erro não a pode citar.
    let result = before(
        &store,
        &login,
        &screen,
        &format!("env.codigo = '{SECRET}';\nthrow new Error('falhou com ' + env.codigo);"),
    );
    let failure = result.report.failure.expect("o script falhou");
    assert!(failure.message.contains("falhou"), "{}", failure.message);
    assert!(!failure.message.contains(SECRET), "{}", failure.message);

    // Nome sensível fora do cofre também fica fora dos registros.
    let result = before(
        &store,
        &login,
        &screen,
        &format!("env.token = '{SECRET}';\nconsole.log('token ' + env.token);"),
    );
    assert_eq!(result.report.logs.len(), 1, "{:?}", result.report.logs);
    assert!(
        !result.report.logs[0].contains(SECRET),
        "{:?}",
        result.report.logs
    );
}

#[test]
fn falha_de_gravacao_no_antes_cancela_e_nao_mostra_o_valor() {
    const NEW: &str = "novo-que-nao-entrou-55";
    let dir = TempDir::new();
    let resolver = session_resolver();
    let (document, _) = document_with_session_token(&resolver);
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let plan = store.script_plan(&login, &screen_of(&store, 0)).unwrap();

    let writes = Cell::new(0);
    let result = run_script_with(
        ScriptJob::new(
            Phase::Before,
            format!("env.token = '{NEW}';\nconsole.log('tentei ' + env.token);"),
            plan,
            true,
            CancelHandle::new(),
        ),
        |_, _, value| {
            writes.set(writes.get() + 1);
            Err(format!("cofre recusou {value}"))
        },
    );
    assert_eq!(writes.get(), 1);
    let failure = result
        .report
        .failure
        .expect("a gravação que falhou cancela o antes");
    assert!(
        failure
            .message
            .contains("\"token\" não foi gravada no cofre"),
        "{}",
        failure.message
    );
    assert!(
        failure.message.contains("cofre recusou"),
        "{}",
        failure.message
    );
    assert!(!failure.message.contains(NEW), "{}", failure.message);
    assert_eq!(result.report.logs.len(), 1, "{:?}", result.report.logs);
    assert!(
        !result.report.logs[0].contains(NEW),
        "{:?}",
        result.report.logs
    );
    assert!(result.changes.is_empty());
    assert!(result.request.is_none());
    assert!(result.secrets.contains(&NEW.to_owned()));
}

#[test]
fn falha_de_gravacao_no_depois_so_anota_e_mantem_a_variavel() {
    const NEW: &str = "depois-que-nao-entrou-66";
    let dir = TempDir::new();
    let resolver = session_resolver();
    let (document, _) = document_with_session_token(&resolver);
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let plan = store.script_plan(&login, &screen_of(&store, 0)).unwrap();
    let response = ScriptResponse {
        status: 200,
        headers: Vec::new(),
        text: "{}".to_owned(),
        tempo: 1,
    };

    let writes = Cell::new(0);
    let result = run_script_with(
        ScriptJob::new(
            Phase::After,
            format!(
                "env.token = '{NEW}';\nenv.baseUrl = 'http://outro';\nconsole.log('depois ' + env.token);"
            ),
            plan,
            true,
            CancelHandle::new(),
        )
        .after_response(response, Redactor::new(Vec::<String>::new())),
        |_, _, value| {
            writes.set(writes.get() + 1);
            Err(format!("cofre recusou {value}"))
        },
    );
    assert_eq!(writes.get(), 1);
    assert!(
        result.report.failure.is_none(),
        "{:?}",
        result.report.failure
    );
    assert_eq!(result.report.notes.len(), 1, "{:?}", result.report.notes);
    assert!(result.report.notes[0].contains("não foi gravada no cofre"));
    assert!(
        result.report.notes[0].contains("cofre recusou"),
        "{:?}",
        result.report.notes
    );
    assert!(
        !result.report.notes[0].contains(NEW),
        "{:?}",
        result.report.notes
    );
    assert!(
        !result.report.logs[0].contains(NEW),
        "{:?}",
        result.report.logs
    );
    // A variável que falhou fica como estava; a gravação comum do mesmo script vale.
    assert_eq!(
        result.changes,
        [("baseUrl".to_owned(), Some("http://outro".to_owned()))]
    );
}

#[test]
fn a_tela_vence_o_arquivo_no_tipo_de_cofre() {
    let dir = TempDir::new();
    let resolver = session_resolver();
    let keyring = SecretRef::keyring("secret-do-arquivo").unwrap().to_string();
    let mut document = document_with_token();
    document["environments"][0]["variables"]["token"] = json!(keyring);
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let mut screen = screen_of(&store, 0);
    let token = |screen: &mut Screen, value: String| {
        screen
            .environment
            .as_mut()
            .unwrap()
            .variables
            .iter_mut()
            .find(|variable| variable.name == "token")
            .unwrap()
            .value = value;
    };

    // Arquivo com referência do cofre do sistema e tela com a de sessão: vale a da tela.
    token(&mut screen, save_session_in(&resolver, "na-tela").unwrap());
    let plan = store.script_plan(&login, &screen).unwrap();
    assert_eq!(plan.vault.get("token"), Some(&VaultKind::Session));

    // Tela com valor literal: ela não define tipo de cofre, então a referência do arquivo vale.
    // Assim o valor novo vai para o cofre, e não para o arquivo em texto claro.
    token(&mut screen, "literal".to_owned());
    let plan = store.script_plan(&login, &screen).unwrap();
    assert_eq!(plan.vault.get("token"), Some(&VaultKind::Keyring));

    // Sem environment na tela, o arquivo é o que vale.
    let screen = Screen {
        environment: None,
        environment_slot: Some(0),
        scopes: Vec::new(),
    };
    let plan = store.script_plan(&login, &screen).unwrap();
    assert_eq!(plan.vault.get("token"), Some(&VaultKind::Keyring));
}

#[test]
fn linha_nova_com_referencia_do_cofre_nasce_secreta() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let mut form = env_form(&store.workspace().environments[0]);
    let reference = save_session_in(&session_resolver(), "valor").unwrap();

    apply_env_changes(
        &mut form,
        &[
            ("nova".to_owned(), Some(reference)),
            ("simples".to_owned(), Some("abc".to_owned())),
        ],
    );
    let row = |name: &str| form.variables.iter().find(|v| v.name == name).unwrap();
    assert!(row("nova").secret);
    assert!(!row("simples").secret);
}

#[test]
fn o_curl_avisa_quando_ha_script_que_nao_entra_no_comando() {
    const AVISO: &str = "não foram executados";
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let mut login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen_of(&store, 0);

    let sem = store.copy_curl(&login, &screen).unwrap();
    assert!(
        sem.warnings.iter().all(|w| !w.contains(AVISO)),
        "{:?}",
        sem.warnings
    );

    login.form.script_before = "// antes".to_owned();
    let antes = store.copy_curl(&login, &screen).unwrap();
    assert!(
        antes.warnings.iter().any(|w| w.contains(AVISO)),
        "{:?}",
        antes.warnings
    );

    login.form.script_before.clear();
    login.form.script_after = "// depois".to_owned();
    let depois = store.copy_curl(&login, &screen).unwrap();
    assert!(
        depois.warnings.iter().any(|w| w.contains(AVISO)),
        "{:?}",
        depois.warnings
    );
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
            None,
            SystemTime::now(),
        )
        .unwrap();

    let written = fs::read_to_string(&path).unwrap();
    assert!(!written.contains(SECRET), "{written}");
}

/// Tela com uma variável secreta, com o valor dado de partida.
fn screen_with_secret(store: &Store, slot: usize, name: &str, value: &str) -> Screen {
    let mut screen = screen_of(store, slot);
    screen
        .environment
        .as_mut()
        .unwrap()
        .variables
        .push(crate::store::Variable {
            name: name.into(),
            value: value.into(),
            enabled: true,
            secret: true,
        });
    screen
}

#[test]
fn intermediario_secreto_sobrescrito_nao_aparece_nos_registros_antes_nem_depois() {
    const MIDDLE: &str = "intermediario-secreto-88";
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen_with_secret(&store, 0, "codigo", "");
    let script = format!(
        "env.codigo = '{MIDDLE}';\nconst copia = env.codigo;\nenv.codigo = 'final';\n\
         console.log('copia ' + copia);\nteste('nome ' + copia, false);"
    );

    let result = before(&store, &login, &screen, &script);
    assert!(
        result.report.failure.is_none(),
        "{:?}",
        result.report.failure
    );
    assert!(result.report.logs[0].starts_with("copia "));
    assert!(
        !result.report.logs[0].contains(MIDDLE),
        "{:?}",
        result.report.logs
    );
    assert!(!result.report.tests[0].name.contains(MIDDLE));
    assert_eq!(
        result.changes,
        [("codigo".to_owned(), Some("final".to_owned()))]
    );
    assert!(result.secrets.contains(&MIDDLE.to_owned()));

    let result = after(&store, &login, &screen, &script);
    assert!(
        !result.report.logs[0].contains(MIDDLE),
        "{:?}",
        result.report.logs
    );
    assert!(!result.report.tests[0].name.contains(MIDDLE));
    assert_eq!(
        result.changes,
        [("codigo".to_owned(), Some("final".to_owned()))]
    );
    assert!(result.secrets.contains(&MIDDLE.to_owned()));

    // Antes que falha: a mensagem de erro cita o intermediário, e nada é gravado.
    let result = before(
        &store,
        &login,
        &screen,
        &format!(
            "env.codigo = '{MIDDLE}';\nconst copia = env.codigo;\nenv.codigo = 'final';\nthrow new Error('falhou com ' + copia);"
        ),
    );
    let failure = result.report.failure.expect("o script falhou");
    assert!(!failure.message.contains(MIDDLE), "{}", failure.message);
    assert!(result.changes.is_empty());
    assert!(result.secrets.contains(&MIDDLE.to_owned()));
}

#[test]
fn intermediario_restaurado_ou_apagado_fica_so_na_mascara() {
    const MIDDLE: &str = "restaurado-secreto-99";
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen_with_secret(&store, 0, "codigo", "original");

    // Restaurado ao valor de partida: não há mudança, e o intermediário sai dos registros.
    let result = before(
        &store,
        &login,
        &screen,
        &format!(
            "env.codigo = '{MIDDLE}';\nconst copia = env.codigo;\nenv.codigo = 'original';\nconsole.log('copia ' + copia);"
        ),
    );
    assert!(
        result.report.failure.is_none(),
        "{:?}",
        result.report.failure
    );
    assert!(result.changes.is_empty(), "{:?}", result.changes);
    assert!(
        !result.report.logs[0].contains(MIDDLE),
        "{:?}",
        result.report.logs
    );
    assert!(result.secrets.contains(&MIDDLE.to_owned()));

    // Apagado: a remoção vale, e o intermediário também fica só na máscara.
    let result = after(
        &store,
        &login,
        &screen,
        &format!(
            "env.codigo = '{MIDDLE}';\nconst copia = env.codigo;\ndelete env.codigo;\nconsole.log('copia ' + copia);"
        ),
    );
    assert_eq!(result.changes, [("codigo".to_owned(), None)]);
    assert!(
        !result.report.logs[0].contains(MIDDLE),
        "{:?}",
        result.report.logs
    );
    assert!(result.secrets.contains(&MIDDLE.to_owned()));
}

#[test]
fn intermediario_que_e_prefixo_do_valor_final_nao_deixa_sufixo_visivel() {
    let dir = TempDir::new();
    write(&dir.file(), &document_with_token());
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let screen = screen_with_secret(&store, 0, "codigo", "");

    // 'abc' é prefixo de 'abcdef'. Se a máscara trocasse o curto primeiro, 'def' ficaria à vista.
    let result = before(
        &store,
        &login,
        &screen,
        "env.codigo = 'abc';\nenv.codigo += 'def';\nconsole.log('valor ' + env.codigo);",
    );
    let log = &result.report.logs[0];
    assert!(!log.contains("abc") && !log.contains("def"), "{log}");
}

#[test]
fn intermediario_do_cofre_nao_chega_ao_cofre() {
    const MIDDLE: &str = "intermediario-do-cofre-11";
    const LAST: &str = "final-do-cofre-12";
    let dir = TempDir::new();
    let resolver = session_resolver();
    let (document, reference) = document_with_session_token(&resolver);
    write(&dir.file(), &document);
    let store = open(&dir.file());
    let login = edit(Some((0, 0)), form_at(&store, 0, 0));
    let plan = store.script_plan(&login, &screen_of(&store, 0)).unwrap();

    let script = format!(
        "env.token = '{MIDDLE}';\nconst copia = env.token;\nenv.token = '{LAST}';\nconsole.log('copia ' + copia);"
    );
    let written = RefCell::new(Vec::new());
    let result = run_script_with(
        ScriptJob::new(Phase::Before, script, plan, true, CancelHandle::new()),
        |_, _, value| {
            written.borrow_mut().push(value.to_owned());
            save_session_in(&resolver, value).map_err(|error| error.message)
        },
    );
    assert!(
        result.report.failure.is_none(),
        "{:?}",
        result.report.failure
    );
    // Só o valor final vai ao cofre; o intermediário nunca é gravado.
    assert_eq!(*written.borrow(), [LAST.to_owned()]);
    let [(name, Some(new_reference))] = result.changes.as_slice() else {
        panic!("uma mudança: {:?}", result.changes);
    };
    assert_eq!(name, "token");
    assert!(from_session(new_reference), "{new_reference}");
    assert_ne!(new_reference, &reference);
    assert!(
        !result.report.logs[0].contains(MIDDLE),
        "{:?}",
        result.report.logs
    );
    assert!(result.secrets.contains(&MIDDLE.to_owned()));
}
