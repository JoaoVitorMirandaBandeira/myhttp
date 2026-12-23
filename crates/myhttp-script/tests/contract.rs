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
        body: Body::Json(r#"{ "id": 9007199254740993, "n": {{x}}, "s":"{{x}}" }"#.into()),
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
        "env = {}",
        "teste = 1",
        "faker = {}",
        "console = {}",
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
    success(before("const token = 'livre'; env.token = token;"));
}

#[test]
fn valor_recusado_em_env_diz_o_nome_e_o_tipo_sem_o_valor() {
    for (expr, kind) in [
        ("undefined", "undefined"),
        ("null", "null"),
        ("() => 1", "function"),
        ("NaN", "um número não finito"),
        ("-Infinity", "um número não finito"),
        ("Symbol('x')", "symbol"),
    ] {
        let e = before(&format!("env.token = {expr};")).error.expect(expr);
        assert!(
            e.message.contains(&format!(
                "env.token recebeu {kind}. O valor anterior foi mantido."
            )),
            "{expr}: {}",
            e.message
        );
    }
    let e = before("env.token = { toJSON() { return undefined; } };")
        .error
        .expect("objeto que não vira texto");
    assert!(
        e.message.contains(
            "env.token recebeu object, que não vira texto. O valor anterior foi mantido."
        ),
        "{}",
        e.message
    );
}

#[test]
fn valor_recusado_em_env_mantem_o_anterior() {
    // O próprio script captura o erro e confere a variável: ela continua com o valor antigo, e
    // nenhuma mudança é registrada.
    let out = success(run_before(
        "try { env.token = undefined; } catch (e) {}\nif (env.token !== 'antigo') throw new Error('mudou');",
        &[("token".into(), "antigo".into())],
        &request(),
        Limits::default(),
    ));
    assert!(out.env.is_empty(), "{:?}", out.env);
}

#[test]
fn antes_que_falha_guarda_o_que_gravou_so_para_a_mascara() {
    let out = before("env.token = 'segredo-descartado';\nthrow new Error('falhou');");
    assert!(out.error.is_some());
    assert!(out.env.is_empty());
    assert_eq!(
        out.discarded,
        [("token".to_owned(), "segredo-descartado".to_owned())]
    );

    // Depois da resposta a gravação anterior ao erro vale e não é descartada.
    let out = after("env.token = 'mantido';\nthrow new Error('falhou');");
    assert!(out.error.is_some());
    assert_eq!(out.env, [("token".into(), Some("mantido".into()))]);
    assert!(out.discarded.is_empty());
}

#[test]
fn intermediarios_sobrescritos_restaurados_e_apagados_so_para_a_mascara() {
    let env = [("x".into(), "orig".into())];
    let out = success(run_before(
        "env.x = 'segredo-1'; env.x = 'segredo-2'; env.x = 'orig'; env.y = 'segredo-3'; delete env.y; env.z = 'final';",
        &env,
        &request(),
        Limits::default(),
    ));
    assert_eq!(out.env, [("z".into(), Some("final".into()))]);
    assert_eq!(
        out.discarded,
        [("x", "segredo-1"), ("x", "segredo-2"), ("y", "segredo-3")]
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
    );

    // Apagar a variável que o ambiente já tinha também descarta o valor que o script escreveu.
    let env = [("x".into(), "orig".into())];
    let out = success(run_before(
        "env.x = 'segredo-4'; delete env.x;",
        &env,
        &request(),
        Limits::default(),
    ));
    assert_eq!(out.env, [("x".into(), None)]);
    assert_eq!(out.discarded, [("x".to_owned(), "segredo-4".to_owned())]);
}

#[test]
fn regravar_o_mesmo_valor_nao_descarta() {
    let out = success(before("env.x = 'a'; env.x = 'a';"));
    assert_eq!(out.env, [("x".into(), Some("a".into()))]);
    assert!(out.discarded.is_empty());
}

#[test]
fn intermediarios_antes_e_depois_de_falha() {
    // No "antes" que falha, o valor anterior e o final vão para a máscara, e nada vira mudança.
    let out = before("env.t = 't1'; env.t = 't2';\nthrow new Error('falhou');");
    assert!(out.env.is_empty());
    assert_eq!(
        out.discarded,
        [
            ("t".to_owned(), "t1".to_owned()),
            ("t".to_owned(), "t2".to_owned())
        ]
    );

    // No "depois", a gravação final vale e só o que foi sobrescrito é descartado.
    let out = after("env.s = 's1'; env.s = 's2';\nthrow new Error('falhou');");
    assert_eq!(out.env, [("s".into(), Some("s2".into()))]);
    assert_eq!(out.discarded, [("s".to_owned(), "s1".to_owned())]);
}

#[test]
fn gravar_o_valor_que_ja_estava_visivel_fica_registrado_como_restaurado() {
    let env = [("x".into(), "orig".into())];
    let out = success(run_before(
        "env.x = 'orig';",
        &env,
        &request(),
        Limits::default(),
    ));
    assert!(out.env.is_empty());
    assert_eq!(out.restored, ["x"]);
    assert!(out.discarded.is_empty());

    // Só o estado final conta: voltar ao inicial depois de mudar conta; mudar de novo, não.
    let out = success(run_before(
        "env.x = 'a'; env.x = 'orig';",
        &env,
        &request(),
        Limits::default(),
    ));
    assert!(out.env.is_empty());
    assert_eq!(out.restored, ["x"]);
    let out = success(run_before(
        "env.x = 'orig'; env.x = 'a';",
        &env,
        &request(),
        Limits::default(),
    ));
    assert_eq!(out.env, [("x".into(), Some("a".into()))]);
    assert!(out.restored.is_empty());
    let out = success(run_before(
        "delete env.x; env.x = 'orig';",
        &env,
        &request(),
        Limits::default(),
    ));
    assert_eq!(out.restored, ["x"]);
    assert!(out.env.is_empty());

    // Apagar o que não existia e não pode voltar a existir não é registro.
    let out = success(run_before(
        "delete env.y;",
        &env,
        &request(),
        Limits::default(),
    ));
    assert!(out.restored.is_empty() && out.env.is_empty());

    // Antes que falha: nada vale. Depois que falha: vale, como as demais gravações.
    let out = run_before(
        "env.x = 'orig'; throw new Error('falhou');",
        &env,
        &request(),
        Limits::default(),
    );
    assert!(out.restored.is_empty());
    let out = run_after(
        "env.x = 'orig'; throw new Error('falhou');",
        &env,
        &request(),
        &response(),
        Limits::default(),
    );
    assert_eq!(out.restored, ["x"]);
}

#[test]
fn limite_de_intermediarios_falha_sem_trocar_o_valor_anterior() {
    let limits = Limits {
        max_discarded: 2,
        ..Limits::default()
    };
    let script = "env.a = '1'; env.a = '2'; env.a = '3'; env.a = '4';";

    let out = run_after(script, &[], &request(), &response(), limits);
    let e = out.error.expect("passou do limite de intermediários");
    assert_eq!(e.line, Some(1));
    assert!(e.message.contains("intermediários"), "{}", e.message);
    assert_eq!(out.env, [("a".into(), Some("3".into()))]);
    assert_eq!(
        out.discarded,
        [
            ("a".to_owned(), "1".to_owned()),
            ("a".to_owned(), "2".to_owned())
        ]
    );

    // No "antes", o valor pendente também vai para a máscara, porque não será gravado.
    let out = run_before(script, &[], &request(), limits);
    assert!(out.env.is_empty());
    assert_eq!(out.discarded.len(), 3);
}

#[test]
fn limite_de_memoria_conta_os_intermediarios() {
    // O mesmo limite vale para o heap do QuickJS, então ele precisa caber o texto de 300 KB uma
    // vez. Cada `v` apagado continua guardado para a máscara: três cabem em 1 MiB e o quarto
    // estoura a conta, antes da gravação dele.
    let limits = Limits {
        memory_bytes: 1024 * 1024,
        ..Limits::default()
    };
    let out = run_before(
        "const v = 'x'.repeat(300000); for (let i = 0; i < 5; i++) { env['k' + i] = v; delete env['k' + i]; }",
        &[],
        &request(),
        limits,
    );
    let e = out.error.expect("estourou a memória");
    assert!(e.message.contains("memória"), "{}", e.message);
    assert!(out.env.is_empty());
    assert_eq!(out.discarded.len(), 3);
}

#[test]
fn resposta_so_interpreta_o_corpo_no_primeiro_acesso() {
    let res = ScriptResponse {
        text: format!("[{}0]", "0,".repeat(100_000)),
        ..response()
    };
    let limits = Limits {
        memory_bytes: 1024 * 1024,
        ..Limits::default()
    };
    let out = success(run_after(
        "console.log(res.status, res.text.length);",
        &[],
        &request(),
        &res,
        limits,
    ));
    assert_eq!(out.logs, ["201 200003"]);
    success(after(
        "if (res.body !== res.body) throw Error('corpo recriado');",
    ));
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
fn cabecalhos_por_objeto_e_por_chave_seguem_as_mesmas_regras() {
    assert!(success(before("req.headers.a = 1;")).request.is_none());
    assert!(
        success(before("req.headers = {...req.headers};"))
            .request
            .is_none()
    );
    let out = success(before(
        "req.headers = {...req.headers, 'x-id': 'novo', B: 4};",
    ));
    assert_eq!(
        out.request,
        success(before("req.headers['x-id'] = 'novo'; req.headers.B = 4;")).request
    );
    let out = success(before("req.headers = {a: 1, B: false};"));
    assert_eq!(
        out.request.unwrap().headers,
        [("A", "1"), ("a", "2"), ("B", "false")].map(|(k, v)| (k.into(), v.into()))
    );
    for value in ["null", "undefined"] {
        for script in [
            format!("req.headers.A = {value}"),
            format!("req.headers = {{A: {value}}}"),
        ] {
            let e = before(&script).error.unwrap();
            assert!(e.message.contains("cabeçalho"), "{}", e.message);
        }
    }
}

#[test]
fn edita_json_sem_arredondar_inteiros_nem_confundir_referencias() {
    let out = success(before("req.body.extra = [1];"));
    let copy = success(before("req.body = {...req.body, extra: [1]};"));
    assert_eq!(copy.request, out.request);
    assert_eq!(
        out.request.unwrap().body,
        Body::Json(r#"{"id":9007199254740993,"n":{{x}},"s":"{{x}}","extra":[1]}"#.into())
    );
    let req = ScriptRequest {
        body: Body::Json(r#"{"a":[{{ x }},{{faker.nome}}],"b":"\"{{x}}","c":"\u007b0"}"#.into()),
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
        Body::Json(r#"{"a":[4,{{faker.nome}}],"b":"\"{{x}}","c":"{0"}"#.into())
    );
}

#[test]
fn preserva_literais_em_copias_e_deslocamentos() {
    for (text, script, expected) in [
        (
            r#"{"cliente":{"id":{{id}},"conta":9007199254740993}}"#,
            "req.body.cliente = {...req.body.cliente, nome: 'x'};",
            r#"{"cliente":{"id":{{id}},"conta":9007199254740993,"nome":"x"}}"#,
        ),
        (
            r#"[{"id":{{a}},"conta":9007199254740993}]"#,
            "req.body = req.body.map(x => ({chave: x.id, numero: x.conta}));",
            r#"[{"chave":{{a}},"numero":9007199254740993}]"#,
        ),
        ("[{{a}},{{b}}]", "req.body.shift();", "[{{b}}]"),
        (
            r#"[{"conta":9007199254740992},{"conta":9007199254740993}]"#,
            "req.body.shift();",
            r#"[{"conta":9007199254740993}]"#,
        ),
        (
            r#"[{"id":"{{id}}"},{"id":{{id}}}]"#,
            "req.body.shift();",
            r#"[{"id":{{id}}}]"#,
        ),
        (
            r#"[{"x":1},{"a":"{{id}}","b":{{id}}}]"#,
            "req.body.shift();",
            r#"[{"a":"{{id}}","b":{{id}}}]"#,
        ),
        (
            r#"[["{{id}}"],[{{id}}]]"#,
            "req.body.reverse();",
            r#"[[{{id}}],["{{id}}"]]"#,
        ),
        (
            r#"[{"id":{{id}}},{"id":"{{id}}","ativo":true}]"#,
            "req.body = req.body.filter(x => x.ativo);",
            r#"[{"id":"{{id}}","ativo":true}]"#,
        ),
        (
            "[9007199254740993]",
            "req.body = req.body[0];",
            "9007199254740993",
        ),
        (
            "[1,1.00000000000000001,9007199254740992,9007199254740993]",
            "req.body.push(2);",
            "[1,1.00000000000000001,9007199254740992,9007199254740993,2]",
        ),
        (
            "[1.00000000000000001,1.0,2e0,-0]",
            "req.body = {n: req.body[0], outro: 2, zero: 0};",
            r#"{"n":1.00000000000000001,"outro":2,"zero":0}"#,
        ),
        (
            "[-1e-999,1e-999]",
            "req.body = {valores: req.body};",
            r#"{"valores":[-1e-999,1e-999]}"#,
        ),
        (
            r#"{"x":{"a":"{{id}}","b":{{id}}}}"#,
            "req.body.x = {...req.body.x, c: req.body.x.b};",
            r#"{"x":{"a":"{{id}}","b":{{id}},"c":{{id}}}}"#,
        ),
        // Limite conhecido: copiar e mover um item que tem `{{id}}` sem aspas e outro com aspas
        // pode trocar o literal. Editar o objeto no lugar mantém a origem de cada item.
        (
            r#"[{"id":"{{id}}"},{"id":{{id}}}]"#,
            "req.body = req.body.slice(1).map(x => { x.n = 1; return x; });",
            r#"[{"id":{{id}},"n":1}]"#,
        ),
    ] {
        let req = ScriptRequest {
            body: Body::Json(text.into()),
            ..request()
        };
        let out = success(run_before(script, &[], &req, Limits::default()));
        assert_eq!(
            out.request.unwrap().body,
            Body::Json(expected.into()),
            "{script}"
        );
    }
}

#[test]
fn referencia_como_chave_mantem_corpo_textual() {
    let req = ScriptRequest {
        body: Body::Json("{ {{k}}: 1 }".into()),
        ..request()
    };
    let out = success(run_before("req.body += '!';", &[], &req, Limits::default()));
    assert_eq!(
        out.request.unwrap().body,
        Body::Json("{ {{k}}: 1 }!".into())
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
fn mensagens_de_erro_no_log_e_no_throw() {
    let out = before("try { throw Error('falha'); } catch (e) { console.log(e); } throw 'texto';");
    assert!(out.logs[0].contains("falha"));
    assert_eq!(out.error.unwrap().message, "texto");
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
        "Promise.reject('falha'); 42",
    ] {
        let e = before(&format!("\n{expr}")).error.unwrap();
        assert!(e.message.contains("Promessa"), "{}", e.message);
        assert_eq!(e.line, Some(2));
    }
}

#[test]
fn tempo_limite_em_operacoes_nativas() {
    let limits = Limits {
        timeout: Duration::from_millis(50),
        ..Limits::default()
    };
    for script in [
        "Array.prototype.indexOf.call({length: 1e9}, 1)",
        "/^(a+)+$/.test('a'.repeat(28) + '!')",
    ] {
        let start = Instant::now();
        let e = run_before(script, &[], &request(), limits).error.unwrap();
        let elapsed = start.elapsed();
        eprintln!("{script} levou {elapsed:?}");
        assert!(e.message.contains("Tempo limite"), "{}", e.message);
        assert!(
            elapsed < Duration::from_secs(2),
            "{script} levou {elapsed:?}"
        );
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

#[test]
fn corpo_de_texto_nunca_vira_objeto_mesmo_com_json() {
    let script = "env.tipo = typeof req.body;";
    let json = ScriptRequest {
        body: Body::Json(r#"{"a":1}"#.into()),
        ..request()
    };
    let out = success(run_before(script, &[], &json, Limits::default()));
    assert_eq!(out.env, [("tipo".to_owned(), Some("object".to_owned()))]);
    let text = ScriptRequest {
        body: Body::Text(r#"{"a":1}"#.into()),
        ..request()
    };
    let out = success(run_before(script, &[], &text, Limits::default()));
    assert_eq!(out.env, [("tipo".to_owned(), Some("string".to_owned()))]);
    assert!(out.request.is_none());
}

#[test]
fn cancelamento_interrompe_o_antes_sem_aplicar_mudancas() {
    let out = myhttp_script::run(
        "env.x = 1; while (true) {}",
        &[],
        &request(),
        None,
        Limits::default(),
        myhttp_script::Hooks {
            cancelled: Box::new(|| true),
            ..Default::default()
        },
    );
    assert!(out.env.is_empty());
    assert!(!out.error.unwrap().message.contains("Tempo limite"));
}
