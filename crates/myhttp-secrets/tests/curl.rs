use myhttp_core::{
    AuthType, BodyType, Collection, PreparedRequest, Request, Upload, UploadField, Workspace,
    import_curl, split_curl_words,
};
use myhttp_secrets::{CurlCopy, CurlCopyError, copy_as_curl};

const SECRET: &str = "s3ntinela";

fn request() -> Request {
    Request {
        id: "r".into(),
        name: "teste".into(),
        method: "GET".into(),
        url: "https://api.example/itens".into(),
        headers: String::new(),
        params: String::new(),
        body_type: BodyType::None,
        body: String::new(),
        upload: None,
        auth_type: AuthType::None,
        auth_name: String::new(),
        auth_value: String::new(),
        folder: String::new(),
        variables: Default::default(),
        extra: Default::default(),
    }
}

fn copy(request: &Request) -> CurlCopy {
    copy_as_curl(request).expect("cópia")
}

/// Envio resultante, com os cabeçalhos ordenados porque a autenticação muda de posição.
fn prepared(mut request: Request) -> PreparedRequest {
    request.id = "r".into();
    request.variables.extend(
        [
            ("base", "https://api.example"),
            ("token", "a b&c=d"),
            ("nome", "é + %"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned())),
    );
    let workspace = Workspace {
        collections: vec![Collection {
            id: "c".into(),
            name: "c".into(),
            folders: Vec::new(),
            requests: vec![request],
            variables: Default::default(),
            auth_type: AuthType::None,
            auth_name: String::new(),
            auth_value: String::new(),
            extra: Default::default(),
        }],
        ..Default::default()
    };
    let mut prepared = workspace.prepare("r").expect("preparação");
    prepared
        .headers
        .sort_by(|left, right| left.0.as_str().cmp(right.0.as_str()));
    prepared
}

/// Copia, importa e confere que o envio é o mesmo, sem avisos.
fn round_trip(original: &Request) -> Request {
    let copied = copy(original);
    let imported = import_curl(&copied.command).expect(&copied.command);
    assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
    assert_eq!(
        prepared(imported.request.clone()),
        prepared(original.clone()),
        "{}",
        copied.command
    );
    imported.request
}

/// Compara os campos que o comando transporta.
fn assert_same_fields(left: &Request, right: &Request) {
    let fields = |r: &Request| {
        (
            r.method.clone(),
            r.url.clone(),
            r.headers.clone(),
            r.params.clone(),
            r.body_type,
            r.body.clone(),
            (r.auth_type, r.auth_name.clone(), r.auth_value.clone()),
        )
    };
    assert_eq!(fields(left), fields(right));
}

#[test]
fn linhas_desativadas_ficam_fora_do_comando() {
    let mut original = request();
    original.method = "POST".into();
    original.headers = format!("# Authorization: {SECRET}\n# sem separador\nAccept: */*");
    original.params = format!("# token={SECRET}\na=1\n# solta");
    original.body_type = BodyType::Form;
    original.body = format!("# senha={SECRET}\nb=2\n# outra");
    let copied = copy(&original);
    assert!(!copied.masked);
    assert!(copied.notes.is_empty(), "{:?}", copied.notes);
    assert!(!copied.command.contains(SECRET), "{}", copied.command);
    assert!(!copied.command.contains('#'), "{}", copied.command);
    round_trip(&original);
}

#[test]
fn round_trip_preserva_os_campos() {
    let mut plain = request();
    plain.url = "{{base}}/itens?x=1#parte".into();
    plain.headers = "Accept: application/json\nX-Vazio:\nX-Aspas: a'b \"c\" \\d".into();
    plain.params = "q={{token}}\nnome com espaço=a b&c=d\n+x=@arquivo".into();
    let copied = copy(&plain);
    assert!(!copied.masked);
    assert!(!copied.inherited_auth);
    assert!(!copied.unverified_body);
    assert!(copied.notes.is_empty());
    assert_same_fields(&round_trip(&plain), &plain);

    for method in ["POST", "PUT", "PATCH", "DELETE", "GET", "OPTIONS"] {
        for (body_type, body) in [
            (BodyType::Json, "{\n  \"a\": \"d'água\",\n\t\"b\": 1\n}"),
            (BodyType::Text, "@nao-e-arquivo\n$(nada) `nada`"),
            (BodyType::Form, "a={{nome}}\nb c=d&e=f\n@g=@h\nvazio="),
            (BodyType::Form, ""),
            (BodyType::Json, ""),
        ] {
            let mut original = request();
            original.method = method.into();
            original.body_type = body_type;
            original.body = body.into();
            assert_same_fields(&round_trip(&original), &original);
        }
    }

    let mut head = request();
    head.method = "head".into();
    assert!(copy(&head).command.contains("\n  -I"));
    round_trip(&head);
    let mut post = request();
    post.method = "POST".into();
    round_trip(&post);
}

#[test]
fn round_trip_das_autenticacoes_com_variaveis() {
    for auth_type in [
        AuthType::Bearer,
        AuthType::Basic,
        AuthType::ApiHeader,
        AuthType::ApiQuery,
    ] {
        let mut original = request();
        original.auth_type = auth_type;
        original.auth_name = match auth_type {
            AuthType::Basic => "{{nome}}".into(),
            AuthType::ApiHeader => "X-Chave".into(),
            AuthType::ApiQuery => "chave".into(),
            _ => String::new(),
        };
        original.auth_value = "{{token}}".into();
        // A autenticação substitui o que tiver o mesmo nome.
        original.url = "https://api.example/?chave=consulta-antiga&outro=1".into();
        original.headers = if auth_type == AuthType::ApiHeader {
            "x-chave: cabecalho-antigo".into()
        } else if auth_type == AuthType::ApiQuery {
            String::new()
        } else {
            "authorization: cabecalho-antigo".into()
        };
        original.params = "chave={{nome}}\na=1".into();
        let copied = copy(&original);
        assert!(!copied.masked, "{}", copied.command);
        assert!(!copied.command.contains("cabecalho-antigo"));
        // Só a API key na URL remove o parâmetro; nos demais casos ele continua.
        assert_eq!(
            copied.command.contains("consulta-antiga"),
            auth_type != AuthType::ApiQuery
        );
        let imported = round_trip(&original);
        if matches!(auth_type, AuthType::Bearer | AuthType::Basic) {
            assert_eq!(imported.auth_type, auth_type);
            assert_eq!(imported.auth_name, original.auth_name);
            assert_eq!(imported.auth_value, original.auth_value);
        }
    }
}

#[test]
fn autenticacao_herdada_e_sinalizada() {
    let mut original = request();
    original.auth_type = AuthType::Inherit;
    original.auth_value = SECRET.into();
    let copied = copy(&original);
    assert!(copied.inherited_auth);
    assert!(!copied.command.contains(SECRET));
}

#[test]
fn mascara_credenciais_em_todas_as_posicoes() {
    type Change = fn(&mut Request);
    let cases: &[Change] = &[
        |r| {
            r.auth_type = AuthType::Bearer;
            r.auth_value = SECRET.into();
        },
        |r| {
            r.auth_type = AuthType::Basic;
            r.auth_name = SECRET.into();
        },
        |r| {
            r.auth_type = AuthType::Basic;
            r.auth_value = format!("{SECRET}{{{{token}}}}");
        },
        |r| {
            r.auth_type = AuthType::ApiHeader;
            r.auth_name = "X-Qualquer".into();
            r.auth_value = SECRET.into();
        },
        |r| {
            r.auth_type = AuthType::ApiQuery;
            r.auth_name = "qualquer".into();
            r.auth_value = SECRET.into();
            r.url.push_str("?qualquer=s3ntinela");
            r.params = format!("qualquer={SECRET}");
        },
        |r| r.headers = format!("Authorization: Bearer {SECRET}"),
        |r| r.headers = format!("Authorization: {SECRET} resto"),
        |r| r.headers = format!("Proxy-Authorization: Basic {SECRET}"),
        |r| r.headers = format!("Cookie: sessao={SECRET}"),
        |r| r.headers = format!("X-API-Key: {SECRET}"),
        |r| r.headers = format!("X-Access-Key: {SECRET}"),
        |r| r.headers = format!("X-Client-Secret: {SECRET}"),
        |r| r.headers = format!("Referer: https://a.example/?access_token={SECRET}"),
        |r| r.headers = format!("sem dois-pontos {SECRET}"),
        |r| r.headers = format!("@{SECRET}: a"),
        |r| r.params = format!("access_token={SECRET}"),
        |r| r.params = format!("privateKey={SECRET}"),
        |r| r.params = format!("accessKey={SECRET}"),
        |r| {
            r.body_type = BodyType::Json;
            r.body = format!(r#"{{"privateKey":"{SECRET}","awsAccessKey":"{SECRET}"}}"#);
        },
        |r| r.params = format!("sem igual {SECRET}"),
        |r| r.url.push_str("?api_key=s3ntinela&a=1"),
        |r| r.url.push_str("?a=1&pass%77ord=s3ntinela"),
        |r| r.url.push_str("#access_token=s3ntinela"),
        |r| r.url = format!("https://ana:{SECRET}@api.example"),
        |r| {
            r.body_type = BodyType::Json;
            r.body = format!(r#"{{"a":[{{"password":"{SECRET}"}}]}}"#);
        },
        |r| {
            r.body_type = BodyType::Json;
            r.body = format!(r#"{{"auth":{{"valor":"{SECRET}"}}}}"#);
        },
        // A chave repetida não pode esconder o primeiro valor.
        |r| {
            r.body_type = BodyType::Json;
            r.body = format!(r#"{{"token":"{SECRET}","token":""}}"#);
        },
        |r| {
            r.body_type = BodyType::Text;
            r.body = format!(r#"{{"client_secret":"{SECRET}"}}"#);
        },
        |r| {
            r.body_type = BodyType::Text;
            r.headers = "Content-Type: application/x-www-form-urlencoded".into();
            r.body = format!("a=1&senha={SECRET}");
        },
        |r| {
            r.body_type = BodyType::Form;
            r.body = format!("a=1\npassword={SECRET}");
        },
    ];
    for (index, change) in cases.iter().enumerate() {
        let mut original = request();
        original.method = "POST".into();
        change(&mut original);
        let copied = copy(&original);
        assert!(
            !copied.command.contains(SECRET),
            "{index}: {}",
            copied.command
        );
        assert!(!format!("{copied:?}").contains(SECRET), "{index}");
        // Linhas inválidas são omitidas e anotadas, em vez de mascaradas.
        assert!(copied.masked || !copied.notes.is_empty(), "{index}");
        assert!(!copied.unverified_body, "{index}");
        import_curl(&copied.command).expect(&copied.command);
    }
}

#[test]
fn mascara_referencias_em_qualquer_posicao() {
    let reference = "myhttp-secret://env/S3NTINELA";
    let mut original = request();
    original.method = "POST".into();
    original.url = format!("https://api.example/{reference}/a?q=myhttp-secret%3A%2F%2Fenv%2FX");
    original.headers = format!("X-Um: {reference}\nX-Dois: Bearer {reference}");
    original.params = format!("p={reference}");
    original.body_type = BodyType::Text;
    original.body = format!("antes {reference} depois");
    original.auth_type = AuthType::Basic;
    original.auth_name = reference.into();
    original.auth_value = reference.into();
    let copied = copy(&original);
    assert!(copied.masked);
    assert!(
        !copied.command.contains("myhttp-secret"),
        "{}",
        copied.command
    );
    assert!(!copied.command.contains("S3NTINELA"), "{}", copied.command);
    assert!(copied.command.contains("antes [REDACTED] depois"));
}

#[test]
fn mascara_so_o_que_e_sensivel() {
    let mut original = request();
    original.method = "POST".into();
    original.url = "https://api.example/?token={{token}}&pagina=2".into();
    original.headers = "Authorization: Bearer {{token}}\nAccept: */*".into();
    original.body_type = BodyType::Json;
    original.body = r#"{"z": 1, "password": "{{token}}", "a": null}"#.into();
    let copied = copy(&original);
    assert!(!copied.masked);
    assert!(copied.command.contains(&original.body));
    assert!(copied.command.contains("token={{token}}&pagina=2"));

    original.body = r#"{"z": 1, "password": 123, "a": "fica"}"#.into();
    let copied = copy(&original);
    assert!(copied.masked);
    assert!(
        copied
            .command
            .contains(r#"{"z": 1, "password": "[REDACTED]", "a": "fica"}"#)
    );

    // Só os valores sensíveis mudam; números, escapes e formatação ficam intactos.
    original.body = concat!(
        "\n{ \"id\": 123456789012345678901234567890,\n  \"preco\": 1.10, \"e\": 1e3,",
        " \"t\": \"\\u00e9\", \"password\": \"x\", \"token\": [ 1, true, null ] }\n"
    )
    .into();
    let imported = import_curl(&copy(&original).command).unwrap().request;
    assert_eq!(
        imported.body,
        original.body.replace("\"x\"", "\"[REDACTED]\"").replace(
            "[ 1, true, null ]",
            "[ \"[REDACTED]\", \"[REDACTED]\", null ]"
        )
    );

    // Fora o que foi mascarado, a requisição volta igual.
    original = request();
    original.headers = "Accept: */*\nCookie: a=1".into();
    original.params = "senha=abc\npagina=2".into();
    let imported = import_curl(&copy(&original).command).unwrap().request;
    assert_eq!(imported.headers, "Accept: */*\nCookie: [REDACTED]");
    assert_eq!(imported.params, "senha=[REDACTED]\npagina=2");
    assert_eq!(imported.url, original.url);

    original = request();
    original.method = "POST".into();
    original.body_type = BodyType::Form;
    original.body = "usuario=ana\nsenha=abc".into();
    let imported = import_curl(&copy(&original).command).unwrap().request;
    assert_eq!(imported.body_type, BodyType::Form);
    assert_eq!(imported.body, "usuario=ana\nsenha=[REDACTED]");

    original = request();
    original.auth_type = AuthType::Bearer;
    original.auth_value = "abc".into();
    let imported = import_curl(&copy(&original).command).unwrap().request;
    assert_eq!(imported.auth_type, AuthType::Bearer);
    assert_eq!(imported.auth_value, "[REDACTED]");
}

#[test]
fn mascara_nomes_exatos_de_assinatura_e_chave() {
    for name in ["sig", "Signature", "KEY", "pwd", "x-amz-SIGNATURE"] {
        let mut original = request();
        original.method = "POST".into();
        original.url.push_str(&format!("?{name}={SECRET}"));
        original.params = format!("{name}={SECRET}");
        original.body_type = BodyType::Form;
        original.body = format!("{name}={SECRET}");
        let command = copy(&original).command;
        assert!(!command.contains(SECRET), "{command}");

        original = request();
        original.method = "POST".into();
        original.body_type = BodyType::Json;
        original.body = format!(r#"{{"{name}":"{SECRET}"}}"#);
        let command = copy(&original).command;
        assert!(!command.contains(SECRET), "{command}");
    }

    let mut original = request();
    original.url.push_str("?design=a&monkey=b");
    original.params = "design=c\nmonkey=d".into();
    assert!(!copy(&original).masked);
}

/// Um nome que só se conhece no envio pode ser o de uma credencial.
#[test]
fn mascara_valores_cujo_nome_usa_variavel() {
    type Change = fn(&mut Request);
    let cases: &[Change] = &[
        |r| r.headers = format!("{{{{cabecalho}}}}: {SECRET}"),
        |r| r.headers = format!("X-{{{{sufixo}}}}: {SECRET}"),
        |r| r.params = format!("{{{{nome}}}}={SECRET}"),
        |r| r.url.push_str("?{{nome}}=s3ntinela"),
        |r| {
            r.body_type = BodyType::Form;
            r.body = format!("{{{{nome}}}}={SECRET}");
        },
        |r| {
            r.body_type = BodyType::Json;
            r.body = format!(r#"{{"{{{{nome}}}}":"{SECRET}"}}"#);
        },
    ];
    for (index, change) in cases.iter().enumerate() {
        let mut original = request();
        original.method = "POST".into();
        change(&mut original);
        let copied = copy(&original);
        assert!(
            !copied.command.contains(SECRET),
            "{index}: {}",
            copied.command
        );
        assert!(copied.masked, "{index}");
    }

    // Só o que é literal é mascarado.
    let mut original = request();
    original.headers = "{{cabecalho}}: {{valor}}".into();
    let copied = copy(&original);
    assert!(!copied.masked, "{}", copied.command);
}

#[test]
fn corpo_nao_analisavel_e_mantido_e_sinalizado() {
    for (body_type, headers, body) in [
        (BodyType::Json, "", "{\"a\": {{nome}}}"),
        (BodyType::Text, "", "senha: abc"),
        (BodyType::Text, "Content-Type: text/xml", "<a/>"),
        (
            BodyType::Text,
            "Content-Type: application/x-www-form-urlencoded",
            "a=1\nsenha=abc",
        ),
        (
            BodyType::Text,
            "Content-Type: application/x-www-form-urlencoded",
            "{\"senha\":\"a=b\"",
        ),
    ] {
        let mut original = request();
        original.method = "POST".into();
        original.body_type = body_type;
        original.headers = headers.into();
        original.body = body.into();
        let copied = copy(&original);
        assert!(copied.unverified_body, "{body}");
        assert!(copied.command.contains(body), "{}", copied.command);
    }
}

#[test]
fn valores_hostis_nao_criam_palavras_nem_flags() {
    let hostile = [
        "'; rm -rf / #",
        "$(id)",
        "`id`",
        "${HOME}",
        "a\nrm -rf /",
        "-o/tmp/x",
        "--next",
        "@/etc/passwd",
        "\\",
        "'\\''",
        "\u{1b}[201~\nid\n",
        "\r\t\u{7}\u{9b}fim'\\",
        "!! | & ; < > ( ) * ? [a] {b}",
    ];
    for value in hostile {
        let mut original = request();
        original.method = "POST".into();
        original.body_type = BodyType::Text;
        original.body = value.into();
        let copied = copy(&original);
        assert_eq!(
            split_curl_words(&copied.command).expect(&copied.command),
            [
                "curl",
                "--url",
                "https://api.example/itens",
                "-H",
                "Content-Type: text/plain; charset=utf-8",
                "--data-raw",
                value,
            ],
            "{}",
            copied.command
        );
        assert!(
            !copied
                .command
                .chars()
                .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t')),
            "{}",
            copied.command
        );

        if !value.contains(['\n', '\r']) {
            let mut original = request();
            original.headers = format!("X-Hostil: {value}");
            original.params = format!("{value}={value}");
            original.auth_type = AuthType::Basic;
            original.auth_name = value.into();
            let words = split_curl_words(&copy(&original).command).unwrap();
            assert_eq!(words.len(), 9, "{words:?}");
            assert_eq!(words[3..5], ["-H".to_owned(), format!("X-Hostil: {value}")]);
            assert_eq!(words[5..7], ["-u", "[REDACTED]:"]);
            assert_eq!(words[7], "--url-query");
            // Sem `=` ou começando por `@`, o `--url-query` poderia ler um arquivo.
            assert!(words[8].contains('='), "{words:?}");
            assert!(!words[8].starts_with(['@', '+']), "{words:?}");
        }
    }
}

#[test]
fn nao_gera_leitura_de_arquivo_nem_copia_invalida() {
    let mut original = request();
    original.headers = "@/etc/passwd: x\n@/etc/passwd\nX: @literal".into();
    let copied = copy(&original);
    assert!(!copied.command.contains("/etc/passwd"));
    assert_eq!(copied.notes.len(), 2);
    assert!(copied.command.contains("-H 'X: @literal'"));

    for url in [
        "",
        "@/etc/passwd",
        "file:///etc/passwd",
        "file:/etc/passwd",
        "-o/tmp/x",
        "http://a b",
        "ftp://x",
    ] {
        let mut original = request();
        original.url = url.into();
        assert_eq!(copy_as_curl(&original), Err(CurlCopyError::Url), "{url}");
    }
    let mut original = request();
    original.method = "GET -K".into();
    assert_eq!(copy_as_curl(&original), Err(CurlCopyError::Method));
    original = request();
    original.method = "HEAD".into();
    original.body_type = BodyType::Text;
    assert_eq!(copy_as_curl(&original), Err(CurlCopyError::HeadBody));
    original = request();
    original.auth_type = AuthType::Bearer;
    original.auth_value = "a\nb".into();
    assert_eq!(copy_as_curl(&original), Err(CurlCopyError::Header));
    original = request();
    original.auth_type = AuthType::ApiHeader;
    original.auth_name = "@arquivo".into();
    assert_eq!(copy_as_curl(&original), Err(CurlCopyError::ApiKey));
    original = request();
    original.body_type = BodyType::Text;
    original.body = "a\0b".into();
    assert_eq!(copy_as_curl(&original), Err(CurlCopyError::Nul));
}

#[test]
fn desliga_curingas_quando_a_url_precisa() {
    let mut original = request();
    original.url = "{{base}}/itens".into();
    assert!(copy(&original).command.starts_with("curl --globoff \\\n"));
    original.url = "https://api.example/itens".into();
    assert!(!copy(&original).command.contains("--globoff"));
}

#[test]
fn upload_avisa_que_nao_e_suportado_no_curl_e_respeita_head() {
    let mut original = request();
    original.method = "POST".into();
    original.upload = Some(Upload::Multipart {
        fields: vec![
            UploadField::Text {
                name: "senha".into(),
                value: SECRET.into(),
            },
            UploadField::File {
                name: "arquivo".into(),
                path: "/tmp/dados.bin".into(),
                file_name: Some("dados.bin".into()),
                content_type: None,
            },
        ],
    });
    let copied = copy(&original);
    assert_eq!(copied.notes.len(), 1);
    assert!(copied.notes[0].contains("não é suportado"));
    assert!(copied.command.contains("-X 'POST'"));
    assert!(!copied.command.contains(SECRET));
    assert!(!copied.command.contains("/tmp/dados.bin"));

    original.method = "HEAD".into();
    assert_eq!(copy_as_curl(&original), Err(CurlCopyError::HeadBody));
}
