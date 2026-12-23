use std::process::Command;

use myhttp_core::{
    AuthType, BodyType, Collection, PreparedField, PreparedRequest, PreparedUpload, Request,
    Workspace, import_curl, split_curl_words,
};
use myhttp_secrets::{CurlCopy, CurlCopyError, copy_as_curl};

const SECRET: &str = "s3ntinela";

fn request() -> Request {
    Request {
        disabled_inherited_headers: Vec::new(),
        id: "r".into(),
        name: "teste".into(),
        method: "GET".into(),
        url: "https://api.example/itens".into(),
        headers: String::new(),
        params: String::new(),
        body_type: BodyType::None,
        body: String::new(),
        upload: None,
        graphql: None,
        auth_type: AuthType::None,
        auth_name: String::new(),
        auth_value: String::new(),
        script_before: String::new(),
        script_after: String::new(),
        folder: String::new(),
        variables: Default::default(),
        extra: Default::default(),
    }
}

fn workspace(mut request: Request) -> Workspace {
    request.id = "r".into();
    request.variables.extend(
        [
            ("base", "https://api.example"),
            ("token", "a b&c=d"),
            ("nome", "é + %"),
        ]
        .map(|(name, value)| (name.to_owned(), value.to_owned())),
    );
    Workspace {
        collections: vec![Collection {
            headers: String::new(),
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
    }
}

fn prepare(request: Request) -> PreparedRequest {
    workspace(request).prepare("r").expect("preparação")
}

fn copy(request: &PreparedRequest) -> CurlCopy {
    copy_as_curl(request, None).expect("cópia")
}

/// Envio resultante, com os cabeçalhos ordenados porque a autenticação muda de posição.
fn sorted(mut prepared: PreparedRequest) -> PreparedRequest {
    prepared
        .headers
        .sort_by(|left, right| left.0.as_str().cmp(right.0.as_str()));
    prepared
}

/// Copia, importa e confere que o envio é o mesmo, sem avisos.
fn round_trip(original: &Request) -> Request {
    let prepared = prepare(original.clone());
    let copied = copy(&prepared);
    let imported = import_curl(&copied.command).expect(&copied.command);
    assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
    assert_eq!(
        sorted(prepare(imported.request.clone())),
        sorted(prepared),
        "{}",
        copied.command
    );
    imported.request
}

#[test]
fn linhas_desativadas_ficam_fora_do_comando() {
    let mut original = request();
    original.method = "POST".into();
    original.headers = format!("# Authorization: {SECRET}\n# sem separador\nAccept: */*");
    original.params = format!("# token={SECRET}\na=1\n# solta");
    original.body_type = BodyType::Form;
    original.body = format!("# senha={SECRET}\nb=2\n# outra");
    let copied = copy(&prepare(original.clone()));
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
    let imported = round_trip(&plain);
    assert_eq!(imported.method, plain.method);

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
            round_trip(&original);
        }
    }

    let mut head = request();
    head.method = "head".into();
    assert!(copy(&prepare(head.clone())).command.contains("\n  -I"));
    round_trip(&head);
    let mut post = request();
    post.method = "POST".into();
    round_trip(&post);
}

#[test]
fn credenciais_e_variaveis_saem_resolvidas_no_comando() {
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
        let prepared = prepare(original.clone());
        let copied = copy(&prepared);
        assert!(!copied.command.contains("cabecalho-antigo"));
        assert!(!copied.command.contains("{{"), "{}", copied.command);
        let credential = match auth_type {
            AuthType::Bearer => "authorization: Bearer a b&c=d",
            AuthType::Basic => "authorization: Basic w6kgKyAlOmEgYiZjPWQ=",
            AuthType::ApiHeader => "x-chave: a b&c=d",
            AuthType::ApiQuery => "chave=a+b%26c%3Dd",
            AuthType::None | AuthType::Inherit => unreachable!("tipo sem credencial"),
        };
        assert!(
            copied.command.contains(credential),
            "{auth_type:?}: esperado {credential:?} em {}",
            copied.command
        );
        // Só a API key na URL remove o parâmetro; nos demais casos ele continua.
        assert_eq!(
            copied.command.contains("consulta-antiga"),
            auth_type != AuthType::ApiQuery
        );
        let imported = import_curl(&copied.command).unwrap();
        assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
        assert_eq!(sorted(prepare(imported.request)), sorted(prepared));
    }

    let mut original = request();
    original.method = "POST".into();
    original.auth_type = AuthType::Bearer;
    original.auth_value = SECRET.into();
    original.headers = format!("Cookie: sessao={SECRET}\nX-API-Key: {SECRET}");
    original.body_type = BodyType::Json;
    original.body = format!(r#"{{"senha":"{SECRET}"}}"#);
    let copied = copy(&prepare(original));
    assert!(copied.command.contains(&format!("Bearer {SECRET}")));
    assert!(copied.command.contains(&format!("sessao={SECRET}")));
    assert!(copied.command.contains(&format!("x-api-key: {SECRET}")));
    assert!(!copied.command.contains("[REDACTED]"));
}

fn shell_words(copied: &CurlCopy) -> Vec<String> {
    let script = format!(
        "curl() {{ for arg do printf '%s\\000' \"$arg\"; done; }}\n{}",
        copied.command
    );
    let output = Command::new("sh")
        .arg("-c")
        .arg(&script)
        .output()
        .expect("sh");
    assert!(
        output.status.success(),
        "{}: {}",
        copied.command,
        String::from_utf8_lossy(&output.stderr)
    );
    output
        .stdout
        .split(|byte| *byte == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8(part.to_vec()).expect("UTF-8"))
        .collect()
}

#[test]
fn o_comando_no_shell_preserva_aspas_quebras_e_acentos() {
    let mut original = request();
    original.method = "POST".into();
    original.url = "https://api.example/itens?q=ação".into();
    original.headers = "X-Aspas: O'Neil\nX-Acento: coração".into();
    original.body_type = BodyType::Json;
    original.body = "{\n  \"nome\": \"d'água\",\n  \"nota\": \"ação\"\n}".into();
    let copied = copy(&prepare(original));
    let words = shell_words(&copied);
    assert_eq!(words.first().map(String::as_str), Some("--url"));
    assert!(words.contains(&"https://api.example/itens?q=a%C3%A7%C3%A3o".to_owned()));
    assert!(words.contains(&"x-aspas: O'Neil".to_owned()));
    assert!(words.contains(&"x-acento: coração".to_owned()));
    let index = words
        .iter()
        .position(|word| word == "--data-raw")
        .expect("--data-raw");
    assert_eq!(
        words[index + 1],
        "{\n  \"nome\": \"d'água\",\n  \"nota\": \"ação\"\n}"
    );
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
        let copied = copy(&prepare(original));
        assert_eq!(
            split_curl_words(&copied.command).expect(&copied.command),
            [
                "curl",
                "--url",
                "https://api.example/itens",
                "-H",
                "content-type: text/plain; charset=utf-8",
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
            original.auth_type = AuthType::Bearer;
            original.auth_value = value.into();
            let words = split_curl_words(&copy(&prepare(original)).command).unwrap();
            assert!(
                words
                    .iter()
                    .any(|word| *word == format!("x-hostil: {value}")),
                "{words:?}"
            );
            assert!(
                words
                    .iter()
                    .any(|word| *word == format!("authorization: Bearer {value}")),
                "{words:?}"
            );
        }
    }
}

#[test]
fn cabecalho_vazio_nao_vira_remocao() {
    let mut original = request();
    original.headers = "X-Vazio:".into();
    let copied = copy(&prepare(original));
    assert!(
        copied.command.contains("-H 'x-vazio;'"),
        "{}",
        copied.command
    );
}

#[test]
fn corpo_com_nul_e_recusado() {
    let mut original = request();
    original.method = "POST".into();
    original.body_type = BodyType::Text;
    original.body = "a\0b".into();
    assert_eq!(
        copy_as_curl(&prepare(original), None),
        Err(CurlCopyError::Nul)
    );
}

#[test]
fn debug_nunca_mostra_o_comando() {
    let mut original = request();
    original.method = "POST".into();
    original.auth_type = AuthType::Bearer;
    original.auth_value = SECRET.into();
    original.body_type = BodyType::Json;
    original.body = format!(r#"{{"senha":"{SECRET}"}}"#);
    let copied = copy(&prepare(original));
    assert!(copied.command.contains(SECRET));
    let debug = format!("{copied:?}");
    assert!(!debug.contains(SECRET), "{debug}");
    assert!(!debug.contains("curl"), "{debug}");
}

#[test]
fn desliga_curingas_quando_a_url_precisa() {
    let mut original = request();
    original.url = "http://[::1]/itens".into();
    assert!(
        copy(&prepare(original))
            .command
            .starts_with("curl --globoff \\\n")
    );
    let mut original = request();
    original.url = "https://api.example/itens".into();
    assert!(!copy(&prepare(original)).command.contains("--globoff"));
}

#[test]
fn multipart_preserva_ordem_e_valores_no_shell_e_na_importacao() {
    let mut original = request();
    original.method = "POST".into();
    original.headers =
        "CONTENT-TYPE: manual\nContent-Length: 7\nTransfer-Encoding: chunked\nX-A: 1".into();
    let name = "ação'\"\\;,\n";
    let value = "@não-ler;type=x/y, ' \" \\ $(echo teste) $HOME\nfim";
    let fields = PreparedUpload::Multipart(vec![
        PreparedField::Text {
            name: name.into(),
            value: value.into(),
        },
        PreparedField::File {
            name: name.into(),
            path: "pasta/a'\"\\;,\nção.txt".into(),
            file_name: Some("anexo'\"\\;,\nç".into()),
            content_type: Some("text/plain; charset=utf-8".into()),
        },
        PreparedField::Text {
            name: name.into(),
            value: "<arquivo".into(),
        },
        PreparedField::Text {
            name: "vazio".into(),
            value: String::new(),
        },
    ]);
    let copied = copy_as_curl(&prepare(original), Some(&fields)).unwrap();
    assert_eq!(
        shell_words(&copied),
        [
            "--url",
            "https://api.example/itens",
            "-H",
            "x-a: 1",
            "--form-string",
            &format!("{name}={value}"),
            "-F",
            &format!(
                "{name}=@\"pasta/a'\\\"\\\\;,\nção.txt\";filename=\"anexo'\\\"\\\\;,\nç\";type=text/plain; charset=utf-8"
            ),
            "--form-string",
            &format!("{name}=<arquivo"),
            "--form-string",
            "vazio=",
        ]
    );
    let imported = import_curl(&copied.command).unwrap();
    // O caminho `pasta/...` é relativo: só ele gera aviso, sem citar o caminho.
    assert_eq!(imported.warnings.len(), 1, "{:?}", imported.warnings);
    assert!(imported.warnings[0].contains("relativo"));
    assert_eq!(imported.request.method, "POST");
    assert_eq!(
        workspace(imported.request).prepare_upload("r").unwrap().1,
        Some(fields)
    );
}

#[test]
fn corpo_arquivo_nao_e_copiado() {
    let prepared = prepare(request());
    let upload = PreparedUpload::File(format!("/tmp/{SECRET}.bin").into());
    assert_eq!(
        copy_as_curl(&prepared, Some(&upload)),
        Err(CurlCopyError::File)
    );
    let error = copy_as_curl(&prepared, Some(&upload)).unwrap_err();
    assert!(!error.to_string().contains(SECRET), "{error}");
}

#[test]
fn nome_de_arquivo_vazio_falha_sem_expor_valores() {
    let prepared = prepare(request());
    let upload = PreparedUpload::Multipart(vec![PreparedField::File {
        name: SECRET.into(),
        path: "foto.png".into(),
        file_name: Some(String::new()),
        content_type: None,
    }]);
    let error = copy_as_curl(&prepared, Some(&upload)).unwrap_err();
    assert_eq!(error, CurlCopyError::FileName);
    assert!(!error.to_string().contains(SECRET), "{error}");
}

#[test]
fn multipart_sem_tipo_usa_o_padrao_da_janela_e_preserva_o_metodo() {
    let upload = PreparedUpload::Multipart(vec![PreparedField::File {
        name: "foto".into(),
        path: "foto.png".into(),
        file_name: None,
        content_type: None,
    }]);
    for method in ["GET", "PUT"] {
        let mut original = request();
        original.method = method.into();
        let copied = copy_as_curl(&prepare(original), Some(&upload)).unwrap();
        assert_eq!(
            shell_words(&copied),
            [
                "--url",
                "https://api.example/itens",
                "-X",
                method,
                "-F",
                r#"foto=@"foto.png";type=application/octet-stream"#,
            ]
        );
        assert_eq!(import_curl(&copied.command).unwrap().request.method, method);
    }
    let mut head = request();
    head.method = "HEAD".into();
    assert_eq!(
        copy_as_curl(&prepare(head), Some(&upload)),
        Err(CurlCopyError::HeadBody)
    );
}

#[test]
fn campos_nao_representaveis_falham_sem_expor_valores() {
    let prepared = prepare(request());
    let check = |field, expected| {
        let upload = PreparedUpload::Multipart(vec![field]);
        let error = copy_as_curl(&prepared, Some(&upload)).unwrap_err();
        assert_eq!(error, expected);
        assert!(!error.to_string().contains(SECRET));
    };
    for (name, value, error) in [
        ("nome=outro", SECRET, CurlCopyError::FieldName),
        (SECRET, "a\0b", CurlCopyError::Nul),
        (SECRET, "\u{1b}'$(echo teste)", CurlCopyError::Control),
    ] {
        check(
            PreparedField::Text {
                name: name.into(),
                value: value.into(),
            },
            error,
        );
    }
    for (path, mime, error) in [
        ("-", "text/plain", CurlCopyError::Path),
        (SECRET, "text/plain\0", CurlCopyError::Nul),
        (SECRET, "text/plain; Headers=@arquivo", CurlCopyError::Mime),
        (SECRET, "text/plain;filename=outro", CurlCopyError::Mime),
        (SECRET, "text/plain; x=\"a,b\"", CurlCopyError::Mime),
    ] {
        check(
            PreparedField::File {
                name: SECRET.into(),
                path: path.into(),
                file_name: None,
                content_type: Some(mime.into()),
            },
            error,
        );
    }
}
