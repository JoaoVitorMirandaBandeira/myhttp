use std::time::{Duration, Instant};

use myhttp_core::{FAKE_KEYS, FakeKind};
use myhttp_script::{Body, Limits, Outcome, ScriptRequest, ScriptResponse, run_after, run_before};

fn request() -> ScriptRequest {
    ScriptRequest {
        method: "POST".into(),
        url: "{{base}}/login".into(),
        headers: [("A", "1"), ("X-Id", "{{id}}"), ("a", "2"), ("x-ID", "3")]
            .map(|(k, v)| (k.into(), v.into()))
            .into(),
        body: Body::Text(r#"{ "id": 9007199254740993, "n": {{x}}, "s":"{{x}}" }"#.into()),
    }
}

fn response() -> ScriptResponse {
    ScriptResponse {
        status: 201,
        headers: vec![("X-Id".into(), "1".into())],
        text: r#" {"login":{"ok":true},"token":"abc"} "#.into(),
        tempo: 42,
    }
}

fn before(script: &str) -> Outcome {
    run_before(script, &[], &request(), Limits::default())
}

fn after(script: &str) -> Outcome {
    run_after(script, &[], &request(), &response(), Limits::default())
}

fn success(out: Outcome) -> Outcome {
    if let Some(e) = out.error {
        panic!("Erro na linha {:?} com a mensagem {}", e.line, e.message);
    }
    out
}

#[test]
fn ambiente_cru_conversoes_e_remocao() {
    let env = [
        ("token".into(), "{{segredo}}".into()),
        ("x".into(), "1".into()),
    ];
    let out = success(run_before(
        r#"
        if (env.token !== "{{segredo}}" || env.nada !== undefined) throw Error();
        env["com espaço"] = 42;
        env.obj = {a: 1};
        env.lista = [false, 2];
        env.x = 2;
        env.x = 1;
        env.temporaria = "1";
        delete env.temporaria;
        env.b = false;
        delete env.token;
        if ("token" in env || !("com espaço" in env) || env.b !== "false") throw Error();
    "#,
        &env,
        &request(),
        Limits::default(),
    ));
    assert_eq!(
        out.env,
        [
            ("b".into(), Some("false".into())),
            ("com espaço".into(), Some("42".into())),
            ("lista".into(), Some("[false,2]".into())),
            ("obj".into(), Some(r#"{"a":1}"#.into())),
            ("token".into(), None),
        ]
    );
    assert!(out.request.is_none());
}

#[test]
fn valores_invalidos_nao_substituem_o_anterior() {
    let out = after("String.prototype.includes = () => false; env.a = 'myhttp-secret://x';");
    assert!(out.error.is_some() && out.env.is_empty());
    for value in [
        "undefined",
        "null",
        "NaN",
        "() => 1",
        "'x myhttp-secret://z'",
        "{x:'myhttp-secret://z'}",
    ] {
        let out = after(&format!("env.a = 1;\nenv.a = {value};"));
        let e = out.error.unwrap();
        assert_eq!(e.line, Some(2), "{}", e.message);
        assert_eq!(out.env, [("a".into(), Some("1".into()))]);
    }
}

#[test]
fn login_sem_token_e_rollback_do_antes() {
    let env = [("token".into(), "anterior".into())];
    let res = ScriptResponse {
        text: "{}".into(),
        ..response()
    };
    let script = "env.tentou = true;\nenv.token = res.body.token;";
    let out = run_after(script, &env, &request(), &res, Limits::default());
    assert_eq!(out.error.unwrap().line, Some(2));
    assert_eq!(out.env, [("tentou".into(), Some("true".into()))]);
    assert_eq!(res.text, "{}");
    let out = success(run_after(
        "try { env.token = res.body.token; } catch (e) { teste('anterior', env.token === 'anterior'); }",
        &env,
        &request(),
        &res,
        Limits::default(),
    ));
    assert!(out.tests[0].passed && out.env.is_empty());
    let out = before("req.url = 'x'; env.a = 1;\nthrow new Error('falha');");
    assert!(out.env.is_empty() && out.request.is_none());
    let e = out.error.unwrap();
    assert_eq!(e.line, Some(2));
    assert_eq!(e.message, "falha");
}

#[test]
fn somente_leitura_e_resposta() {
    let out = success(after(
        r#"
        teste("status", res.status === 201 && res.tempo === 42);
        teste("cabeçalho", res.headers["x-id"] === "1");
        teste("corpo", res.body.login.ok && res.text.startsWith(" {"));
        env.token = res.body.token;
    "#,
    ));
    assert_eq!(out.tests.len(), 3);
    assert!(out.tests.iter().all(|t| t.passed));
    assert_eq!(out.env, [("token".into(), Some("abc".into()))]);
    for expr in [
        "req = {}",
        "res = {}",
        "req.method = 'GET'",
        "req.headers.a = 1",
        "delete req.body.id",
        "res.status = 0",
        "res.body.login.ok = false",
        "delete res.headers['X-ID']",
        "res.text = ''",
        "res.tempo = 0",
    ] {
        let e = after(&format!("\n\n{expr}")).error.unwrap();
        assert_eq!(e.line, Some(3), "{expr} {}", e.message);
        assert!(e.message.contains("somente leitura"));
    }
    assert!(before("res.status").error.is_some());
}

#[test]
fn preserva_bytes_e_repetidos_quando_nao_mudam() {
    let out = success(before(
        r#"
        if (req.url !== "{{base}}/login" || req.method !== "POST" ||
            req.headers["X-ID"] !== "{{id}}" || req.body.n !== "{{x}}") throw Error("leitura");
        req.method = "PUT";
        req.url += "/{{id}}";
    "#,
    ));
    assert_eq!(
        out.request.unwrap(),
        ScriptRequest {
            method: "PUT".into(),
            url: "{{base}}/login/{{id}}".into(),
            ..request()
        }
    );
    assert!(success(before("req.body.s = '{{x}}';")).request.is_none());
    assert!(
        success(before("req.body = req.body; req.headers = req.headers;"))
            .request
            .is_none()
    );
}

#[test]
fn cabecalhos_troca_acrescimo_e_remocao() {
    let out = success(before("req.headers['x-id'] = 'novo'; req.headers.B = '4';"));
    assert_eq!(
        out.request.unwrap().headers,
        [("A", "1"), ("X-Id", "novo"), ("a", "2"), ("B", "4")].map(|(k, v)| (k.into(), v.into()))
    );
    let out = success(before("delete req.headers.A;"));
    assert_eq!(
        out.request.unwrap().headers,
        [("X-Id", "{{id}}"), ("x-ID", "3")].map(|(k, v)| (k.into(), v.into()))
    );
}

#[test]
fn edita_json_sem_arredondar_inteiros_nem_confundir_referencias() {
    let out = success(before("req.body.extra = [1];"));
    let copy = success(before("req.body = {...req.body, extra: [1]};"));
    assert_eq!(copy.request, out.request);
    assert_eq!(
        out.request.unwrap().body,
        Body::Text(r#"{"id":9007199254740993,"n":{{x}},"s":"{{x}}","extra":[1]}"#.into())
    );
    let req = ScriptRequest {
        body: Body::Text(r#"{"a":[{{ x }},{{faker.nome}}],"b":"\"{{x}}","c":"\u007b0"}"#.into()),
        ..request()
    };
    let out = success(run_before(
        "req.body.a[0] = 4;",
        &[],
        &req,
        Limits::default(),
    ));
    assert_eq!(
        out.request.unwrap().body,
        Body::Text(r#"{"a":[4,{{faker.nome}}],"b":"\"{{x}}","c":"{0"}"#.into())
    );
}

#[test]
fn texto_ausente_e_indisponivel() {
    let mut req = ScriptRequest::default();
    let out = success(run_before(
        "req.body = {a:1};",
        &[],
        &req,
        Limits::default(),
    ));
    assert_eq!(out.request.unwrap().body, Body::Text(r#"{"a":1}"#.into()));
    req.body = Body::Text("texto {{x}}".into());
    let out = success(run_before("req.body += '!';", &[], &req, Limits::default()));
    assert_eq!(out.request.unwrap().body, Body::Text("texto {{x}}!".into()));
    let res = ScriptResponse {
        text: "erro {{x}}".into(),
        ..response()
    };
    let out = success(run_after(
        "env.x = res.body;",
        &[],
        &req,
        &res,
        Limits::default(),
    ));
    assert_eq!(out.env[0].1.as_deref(), Some("erro {{x}}"));
    for reason in ["Multipart", "Arquivo", "GraphQL"] {
        req.body = Body::Unavailable(reason.into());
        for script in ["req.body", "req.body = 1"] {
            let e = run_before(script, &[], &req, Limits::default())
                .error
                .unwrap();
            assert!(e.message.contains(reason));
            assert_eq!(e.line, Some(1));
        }
        assert!(
            success(run_before("req.url = 'ok'", &[], &req, Limits::default()))
                .request
                .unwrap()
                .body
                == req.body
        );
    }
}

#[test]
fn faker_com_todas_as_chaves_e_tipos() {
    let out = success(before(
        "for (const chave of Object.keys(faker)) console.log(chave, typeof faker[chave]());",
    ));
    assert_eq!(out.logs.len(), FAKE_KEYS.len());
    for (line, key) in out.logs.iter().zip(FAKE_KEYS) {
        let ty = match key.kind {
            FakeKind::Text => "string",
            FakeKind::Number => "number",
            FakeKind::Boolean => "boolean",
        };
        assert_eq!(line, &format!("{} {ty}", key.name));
    }
}

#[test]
fn testes_logs_e_cortes_utf8() {
    let out = success(before(
        "teste('a', 0); teste('b', []); console.log('ok', false, {a:1}, [2]);",
    ));
    assert_eq!(out.logs, [r#"ok false {"a":1} [2]"#]);
    assert!(!out.tests[0].passed && out.tests[1].passed);
    assert!(!out.logs_truncated && !out.tests_truncated);
    let limits = Limits {
        max_tests: 1,
        max_logs: 1,
        max_entry_bytes: 2,
        ..Limits::default()
    };
    let out = success(run_before(
        "for(let i=0;i<3;i++){teste('áé',1); console.log('xá');}",
        &[],
        &request(),
        limits,
    ));
    assert!(out.logs_truncated && out.tests_truncated);
    assert_eq!(out.logs, ["x"]);
    assert_eq!(out.tests.len(), 1);
    assert_eq!(out.tests[0].name, "á");
}

#[test]
fn estrito_isolado_sem_modulos_ou_apis_externas() {
    for expr in [
        "solta = 1",
        "require('fs')",
        "import * as fs from 'fs'",
        "import('std')",
        "std.open('x')",
        "os.exec()",
        "fetch('x')",
        "process.exit()",
        "setTimeout(()=>{},0)",
        "setInterval(()=>{},0)",
    ] {
        assert!(before(expr).error.is_some(), "{expr}");
    }
    success(before("globalThis.x = 1;"));
    assert!(before("x").error.is_some());
    let e = before("\n\nconst x = ;").error.unwrap();
    assert_eq!(e.line, Some(3), "{}", e.message);
}

#[test]
fn assincrono_pendente() {
    for expr in [
        "(async () => { await 1; })()",
        "new Promise(() => {}); 42",
        "Promise.resolve().then(() => 1)",
    ] {
        let e = before(&format!("\n{expr}")).error.unwrap();
        assert!(e.message.contains("Promessa"), "{}", e.message);
        assert_eq!(e.line, Some(2));
    }
}

#[test]
fn limites_interrompem_script_e_preservam_processo() {
    let limits = Limits {
        timeout: Duration::from_millis(100),
        memory_bytes: 2 * 1024 * 1024,
        ..Limits::default()
    };
    for (script, reason) in [
        (
            "const a = []; while(true) a.push('x'.repeat(10000))",
            "memória",
        ),
        ("function f() { f(); } f()", "pilha"),
        ("while(true) { try { for(;;) {} } catch(e) {} }", "Tempo"),
    ] {
        let start = Instant::now();
        let e = run_before(&format!("\n{script}"), &[], &request(), limits)
            .error
            .unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(e.message.contains(reason), "{}", e.message);
        assert_eq!(e.line, Some(2), "{}", e.message);
        success(before("teste('ok', true)"));
    }
}

#[test]
fn debug_sem_valores() {
    let out = after("console.log(res.body.token); teste('abc', 0); throw Error('abc');");
    let debug = format!(
        "{:?} {:?} {:?} {:?} {:?} {:?}",
        request(),
        request().body,
        response(),
        out,
        out.tests[0],
        out.error
    );
    assert!(!debug.contains("abc") && !debug.contains("login"));
}

#[test]
fn limites_insuficientes_para_inicializacao() {
    for limits in [
        Limits {
            memory_bytes: 0,
            ..Limits::default()
        },
        Limits {
            stack_bytes: 0,
            ..Limits::default()
        },
        Limits {
            timeout: Duration::ZERO,
            ..Limits::default()
        },
    ] {
        assert!(
            run_before("env.x = 1", &[], &request(), limits)
                .error
                .is_some()
        );
    }
}
