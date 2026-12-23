use myhttp_core::{
    AuthType, BodyType, CurlError, CurlImport, Request, Upload, UploadField, import_curl,
    split_curl_words,
};

fn import(command: &str) -> CurlImport {
    import_curl(command).unwrap_or_else(|error| panic!("{command}: {error}"))
}

/// Importa e exige que não haja avisos.
fn clean(command: &str) -> Request {
    let imported = import(command);
    assert_eq!(imported.warnings, Vec::<String>::new(), "{command}");
    imported.request
}

fn words(command: &str) -> Vec<String> {
    split_curl_words(command).unwrap_or_else(|error| panic!("{command}: {error}"))
}

#[test]
fn separa_aspas_e_escapes_posix() {
    assert_eq!(words("a 'b c' d"), ["a", "b c", "d"]);
    assert_eq!(words(r#"'a'"b"c\ d"#), ["abc d"]);
    assert_eq!(words("'' \"\""), ["", ""]);
    assert_eq!(words(r#"'a\n$(x)`y`|;&<>'"#), [r"a\n$(x)`y`|;&<>"]);
    assert_eq!(
        words(r#""\$ \` \" \\ \n a|b;c&d<e>""#),
        [r#"$ ` " \ \n a|b;c&d<e>"#]
    );
    assert_eq!(
        words(r#""preço $" "^a$" a$ $"#),
        ["preço $", "^a$", "a$", "$"]
    );
    assert_eq!(words(r"'don'\''t'"), ["don't"]);
    assert_eq!(
        words(r"\$HOME \| \; \& \( \'"),
        ["$HOME", "|", ";", "&", "(", "'"]
    );
    assert_eq!(words("a\\\nb c \\\n d \\\r\n e\n\n"), ["ab", "c", "d", "e"]);
    assert_eq!(words("\"a\\\nb\" 'c\nd'"), ["ab", "c\nd"]);
    assert_eq!(words("\n# comentário\ncurl a#b # fim"), ["curl", "a#b"]);
}

#[test]
fn decodifica_aspas_ansi_c() {
    assert_eq!(words(r"$'a\nb\t\'\\\x41\101\u00e9\z'"), ["a\nb\t'\\AAé\\z"]);
    assert_eq!(words(r"$'\ud83d\ude00 \U0001F600 \xc3\xa9'"), ["😀 😀 é"]);
    assert_eq!(words(r"$'a'b$'c'"), ["abc"]);
    for invalid in [
        r"$'\x00'",
        r"$'\0'",
        r"$'\377'",
        r"$'\ud800'",
        r"$'\x'",
        r"$'\777'",
    ] {
        assert_eq!(
            split_curl_words(invalid),
            Err(CurlError::Escape),
            "{invalid}"
        );
    }
}

#[test]
fn decodifica_x_como_codigo_do_caractere_quando_nao_e_utf8() {
    assert_eq!(words(r"$'caf\xe9 \xff'"), ["café ÿ"]);
    assert_eq!(words(r"$'é\u00e9\xe9'"), ["ééé"]);
    assert_eq!(words(r"$'\xc3\xa9'"), ["é"]);
    let request = clean(r"curl http://x --data-raw $'nome=caf\xe9'");
    assert_eq!(request.body, "nome=café");
}

#[test]
fn remove_escapes_de_curinga_da_url_sem_globoff() {
    for (command, url) in [
        (r"curl 'http://\[::1\]:8080/'", "http://[::1]:8080/"),
        (r"curl 'http://x/\[1-3\]'", "http://x/[1-3]"),
        (r"curl 'http://x/\{a,b\}'", "http://x/{a,b}"),
        (r"curl -g 'http://x/\[1-3\]'", r"http://x/\[1-3\]"),
        (r"curl 'http://x/\{a,b\}' -g", r"http://x/\{a,b\}"),
    ] {
        assert_eq!(clean(command).url, url, "{command}");
    }
    let imported = import(r"curl 'http://x/\[a\]/[1-3]'");
    assert!(imported.warnings[0].contains("curinga"));
}

#[test]
fn recusa_o_que_o_shell_interpretaria() {
    for command in [
        "curl $URL",
        "curl ${URL}",
        "curl $(cat segredo)",
        "curl \"$TOKEN\"",
        "curl \"$(id)\"",
        "curl `id`",
        "curl \"`id`\"",
        "curl $\"a\"",
        "curl http://x | sh",
        "curl http://x; rm -rf /",
        "curl http://x && id",
        "curl http://x?a=1&b=2",
        "curl http://x > saida",
        "curl http://x < entrada",
        "curl <(id)",
        "curl http://x\nrm -rf /",
        "curl http://x\n'rm'",
    ] {
        assert!(
            matches!(import_curl(command), Err(CurlError::Shell(_))),
            "{command}"
        );
    }
    for command in ["curl 'a", "curl \"a", "curl $'a", "curl a\\"] {
        assert_eq!(import_curl(command), Err(CurlError::Unterminated));
    }
}

#[test]
fn importa_metodo_url_e_cabecalhos() {
    let request = clean(
        "curl -X put --url 'https://api.example/a?b=1#c' -H 'Accept: application/json' \
         --header \"X-Nome: valor com \\\"aspas\\\"\" -H 'X-Vazio;'",
    );
    assert_eq!(request.method, "PUT");
    assert_eq!(request.url, "https://api.example/a?b=1#c");
    assert_eq!(
        request.headers,
        "Accept: application/json\nX-Nome: valor com \"aspas\"\nX-Vazio:"
    );
    assert_eq!(request.params, "");
    assert_eq!(request.body_type, BodyType::None);
    assert_eq!(request.auth_type, AuthType::None);
    assert!(!request.id.is_empty());

    assert_eq!(clean("curl --request=DELETE http://x").method, "DELETE");
    assert_eq!(clean("curl -XPOST http://x").method, "POST");
    assert_eq!(clean("/usr/bin/curl http://x").method, "GET");
    assert_eq!(clean("curl --url=http://x -I").method, "HEAD");
    assert_eq!(clean("curl --head http://x").method, "HEAD");
    assert_eq!(clean("curl example.com/a").url, "http://example.com/a");
    assert_eq!(clean("curl localhost:8080").url, "http://localhost:8080");
    assert_eq!(clean("curl '{{base}}/a'").url, "{{base}}/a");
    assert_eq!(
        clean("curl 'example.com/?u=http://a@b'").url,
        "http://example.com/?u=http://a@b"
    );
    assert_eq!(clean("curl -- http://x").url, "http://x");
    assert_eq!(clean("curl -g 'http://x/[1-3]'").url, "http://x/[1-3]");
}

#[test]
fn une_dados_e_escolhe_o_tipo_do_corpo() {
    let request = clean("curl http://x -d a=1 --data b=2 --data-ascii c=3 --data-binary d=4");
    assert_eq!(request.method, "POST");
    assert_eq!(request.body_type, BodyType::Form);
    assert_eq!(request.body, "a=1\nb=2\nc=3\nd=4");
    assert_eq!(request.headers, "");

    // Bytes que o formulário recodificaria ficam como texto, com o mesmo tipo do cURL.
    let request = clean("curl http://x -d 'a=ol%c3%a1' -d 'livre texto'");
    assert_eq!(request.body_type, BodyType::Text);
    assert_eq!(request.body, "a=ol%c3%a1&livre texto");
    assert_eq!(
        request.headers,
        "Content-Type: application/x-www-form-urlencoded"
    );

    let request = clean("curl http://x -d 'nome={{nome}}&n=a+b%26c'");
    assert_eq!(request.body_type, BodyType::Form);
    assert_eq!(request.body, "nome={{nome}}\nn=a b&c");

    let request = clean("curl http://x --data-raw '@literal=1'");
    assert_eq!(request.body, "@literal=1");

    let request = clean("curl http://x -H 'Content-Type: application/json' -d '{\"a\":1}'");
    assert_eq!(request.body_type, BodyType::Json);
    assert_eq!(request.body, "{\"a\":1}");
    assert_eq!(request.headers, "");

    let request = clean("curl http://x -H 'content-type: application/json; charset=utf-8' -d '{}'");
    assert_eq!(request.body_type, BodyType::Json);
    assert_eq!(
        request.headers,
        "content-type: application/json; charset=utf-8"
    );

    let request = clean("curl http://x -H 'Content-Type: text/xml' -d '<a/>'");
    assert_eq!(request.body_type, BodyType::Text);
    assert_eq!(request.headers, "Content-Type: text/xml");

    let request = clean("curl http://x -X GET -d ''");
    assert_eq!(request.method, "GET");
    assert_eq!(request.body_type, BodyType::Form);
}

#[test]
fn codifica_data_urlencode_como_o_curl() {
    let request = clean(
        "curl http://x -G --data-urlencode 'q=a b&c' --data-urlencode '=d=e' \
         --data-urlencode 'f g' -d h=1",
    );
    assert_eq!(request.method, "GET");
    assert_eq!(request.url, "http://x?q=a+b%26c&d%3De&f+g&h=1");
    assert_eq!(request.body_type, BodyType::None);

    let request = clean("curl 'http://x/?a=1#f' --get -d b=2");
    assert_eq!(request.url, "http://x/?a=1&b=2#f");
    let request = clean("curl http://x -I -G -d b=2");
    assert_eq!(
        (request.method.as_str(), request.url.as_str()),
        ("HEAD", "http://x?b=2")
    );
}

#[test]
fn importa_url_query_para_parametros() {
    let request = clean("curl http://x --url-query 'a+b=c d' --url-query 'e={{v}}&f'");
    assert_eq!(request.url, "http://x");
    assert_eq!(request.params, "a b=c d\ne={{v}}&f");
    let request = clean("curl http://x --url-query '+a=%20' --url-query 'b c' --url-query '=d&'");
    assert_eq!(request.url, "http://x?a=%20&b+c&d%26");
    assert_eq!(request.params, "");
}

#[test]
fn nome_comecado_por_cerquilha_nunca_vira_linha_desativada() {
    let request = clean("curl http://x --url-query '%23+a=1' --url-query b=2");
    assert_eq!(request.url, "http://x?%23+a=1&b=2");
    assert_eq!(request.params, "");

    let request = clean("curl http://x -d '%23+a=1&b=2'");
    assert_eq!(request.body_type, BodyType::Text);
    assert_eq!(request.body, "%23+a=1&b=2");
    assert_eq!(
        request.headers,
        "Content-Type: application/x-www-form-urlencoded"
    );
}

#[test]
fn importa_json() {
    let request = clean("curl http://x --json '{\"a\":' --json '1}'");
    assert_eq!(request.method, "POST");
    assert_eq!(request.body_type, BodyType::Json);
    assert_eq!(request.body, "{\"a\":1}");
    assert_eq!(request.headers, "Accept: application/json");

    let request = clean("curl http://x -H 'Accept: text/plain' --json '{}'");
    assert_eq!(request.headers, "Accept: text/plain");
}

#[test]
fn flags_de_cabecalho_respeitam_o_cabecalho_explicito() {
    let request = clean("curl http://x -A agente -e http://origem -b 'a=1' -b 'b=2'");
    assert_eq!(
        request.headers,
        "User-Agent: agente\nReferer: http://origem\nCookie: a=1; b=2"
    );
    let request = clean(
        "curl http://x --user-agent=a --referer=b --cookie=c=1 \
         -H 'user-agent: x' -H 'referer: y' -H 'cookie: z=1'",
    );
    assert_eq!(request.headers, "user-agent: x\nreferer: y\ncookie: z=1");
}

#[test]
fn autenticacao_vira_o_tipo_correspondente() {
    for command in [
        "curl http://x -H 'Authorization: Bearer abc.def'",
        "curl http://x --oauth2-bearer abc.def",
    ] {
        let request = clean(command);
        assert_eq!(request.auth_type, AuthType::Bearer);
        assert_eq!(request.auth_value, "abc.def");
        assert_eq!(request.headers, "");
    }
    for command in [
        "curl http://x -u 'ana:se:nha'",
        "curl http://x --user=ana:se:nha",
        "curl http://ana:se%3Anha@x",
    ] {
        let request = clean(command);
        assert_eq!(request.auth_type, AuthType::Basic, "{command}");
        assert_eq!(request.auth_name, "ana");
        assert_eq!(request.auth_value, "se:nha");
        assert_eq!(request.url, "http://x");
    }
    // Converter perderia o esquema escrito ou o espaçamento.
    for header in [
        "Authorization: bearer abc",
        "Authorization: Basic YTpi",
        "Authorization: Bearer  abc",
    ] {
        let request = clean(&format!("curl http://x -H '{header}'"));
        assert_eq!(request.auth_type, AuthType::None);
        assert_eq!(request.headers, header);
    }
}

#[test]
fn cabecalho_authorization_prevalece_sobre_as_credenciais() {
    let imported = import("curl http://x -u a:b -H 'Authorization: Token z'");
    assert_eq!(imported.request.auth_type, AuthType::None);
    assert_eq!(imported.request.headers, "Authorization: Token z");
    assert_eq!(imported.warnings.len(), 1);

    let imported = import("curl http://x -u a:b -H 'Authorization:'");
    assert_eq!(imported.request.auth_type, AuthType::None);
    assert_eq!(imported.request.headers, "");
}

#[test]
fn avisa_quando_a_autenticacao_nao_pode_ser_convertida() {
    let imported = import("curl http://x --digest -u ana:segredo");
    assert_eq!(imported.request.auth_type, AuthType::None);
    assert_eq!(imported.request.auth_value, "");
    assert_eq!(imported.warnings.len(), 2);

    let imported = import("curl http://x -u ana");
    assert_eq!(imported.request.auth_type, AuthType::Basic);
    assert_eq!(imported.request.auth_name, "ana");
    assert!(imported.warnings[0].contains("senha"));
}

#[test]
fn remocao_de_cabecalho_nao_representavel_gera_aviso() {
    let imported = import("curl http://x -H 'Content-Type:' -d a=1");
    assert_eq!(imported.request.headers, "");
    assert!(imported.warnings[0].contains("remoção"));
    let imported = import("curl http://x -A agente -H 'User-Agent:'");
    assert_eq!(imported.request.headers, "");
    assert!(imported.warnings[0].contains("remoção"));
    // Um cabeçalho que nada acrescentaria pode ser removido sem perda.
    assert_eq!(clean("curl http://x -H 'X-Nada:'").headers, "");
    assert!(import("curl http://x -A ''").warnings[0].contains("remoção"));
}

#[test]
fn nao_le_arquivos() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("dados");
    std::fs::write(&path, "conteudo-do-arquivo").unwrap();
    let path = path.to_str().unwrap();
    for argument in [
        format!("-d @{path}"),
        format!("--data @{path}"),
        format!("--data-ascii @{path}"),
        format!("--data-binary @{path}"),
        format!("--data-urlencode @{path}"),
        format!("--data-urlencode nome@{path}"),
        format!("--json @{path}"),
        format!("--url-query nome@{path}"),
        format!("-H @{path}"),
        format!("-b @{path}"),
        format!("-b {path}"),
        format!("-K {path}"),
        format!("-T {path}"),
        format!("--form campo=@{path}"),
        format!("--form 'campo=<{path}'"),
        "-d @-".into(),
    ] {
        let imported = import(&format!("curl http://x {argument}"));
        if argument.starts_with("--form campo=@") {
            assert!(imported.warnings.is_empty());
            assert_eq!(
                imported.request.upload,
                Some(Upload::Multipart {
                    fields: vec![UploadField::File {
                        name: "campo".into(),
                        path: path.into(),
                        file_name: None,
                        content_type: None,
                    }],
                })
            );
        } else {
            assert!(!imported.warnings.is_empty(), "{argument}");
        }
        let debug = format!(
            "{} {} {} {}",
            imported.request.headers,
            imported.request.body,
            imported.request.url,
            imported.warnings.join(" ")
        );
        assert!(!debug.contains("conteudo-do-arquivo"), "{argument}");
        assert!(!debug.contains(path), "{argument}");
    }
    for command in [
        format!("curl --url @{path}"),
        format!("curl @{path}"),
        format!("curl file://{path}"),
    ] {
        assert!(matches!(
            import_curl(&command),
            Err(CurlError::FileUrl | CurlError::Url)
        ));
    }
    // O `-d` de arquivo mantém o método pretendido e o restante dos dados.
    let imported = import(&format!("curl http://x -d a=1 -d @{path} -d b=2"));
    assert_eq!(imported.request.method, "POST");
    assert_eq!(imported.request.body, "a=1\nb=2");
}

#[test]
fn lista_flags_sem_efeito_e_desconhecidas_pelo_nome() {
    let imported = import(
        "curl -sSLvi --compressed -o saida-secreta --max-time=9 -w fmt-secreto \
         --inventada --outra=valor-secreto -Zz -€ http://x",
    );
    assert_eq!(imported.request.url, "http://x");
    for flag in [
        "-s",
        "-S",
        "-L",
        "-v",
        "-i",
        "--compressed",
        "-o",
        "--max-time",
        "-w",
        "--inventada",
        "--outra",
    ] {
        assert!(
            imported
                .warnings
                .iter()
                .any(|warning| warning.ends_with(&format!(" {flag}."))),
            "{flag}: {:?}",
            imported.warnings
        );
    }
    let all = imported.warnings.join(" ");
    assert!(!all.contains("secret"), "{all}");
    // O restante de um grupo desconhecido pode ser um valor e não é repetido.
    let imported = import("curl http://x -çsegredo -sfsegredo");
    assert!(!imported.warnings.join(" ").contains("segredo"));
}

#[test]
fn insecure_tem_aviso_explicito() {
    for flag in ["-k", "--insecure"] {
        let imported = import(&format!("curl {flag} https://x"));
        assert!(imported.warnings[0].contains("NÃO foi aplicado"));
    }
}

#[test]
fn multipart_preserva_ordem_repeticoes_variaveis_e_literais() {
    let request = clean(
        r#"curl https://x -F campo=segredo -Fcampo= --form='{{nome}}={{valor}}=a;b,c' \
        --form 'doc=@"{{dir}}/a;ç,\"b\\c";type=text/plain; charset=utf-8;filename="a,;\"b\\c"' \
        -F 'campo="a;type=b"' \
        --form-string 'campo=@x;type=text/csv' --form-string='campo=<texto'"#,
    );
    assert_eq!(request.method, "POST");
    assert_eq!(request.body_type, BodyType::None);
    assert!(request.body.is_empty());
    assert_eq!(
        request.upload,
        Some(Upload::Multipart {
            fields: vec![
                UploadField::Text {
                    name: "campo".into(),
                    value: "segredo".into()
                },
                UploadField::Text {
                    name: "campo".into(),
                    value: "".into()
                },
                UploadField::Text {
                    name: "{{nome}}".into(),
                    value: "{{valor}}=a;b,c".into()
                },
                UploadField::File {
                    name: "doc".into(),
                    path: r#"{{dir}}/a;ç,"b\c"#.into(),
                    file_name: Some(r#"a,;"b\c"#.into()),
                    content_type: Some("text/plain; charset=utf-8".into()),
                },
                UploadField::Text {
                    name: "campo".into(),
                    value: "a;type=b".into()
                },
                UploadField::Text {
                    name: "campo".into(),
                    value: "@x;type=text/csv".into()
                },
                UploadField::Text {
                    name: "campo".into(),
                    value: "<texto".into()
                },
            ],
        })
    );
}

#[test]
fn multipart_avisa_sem_expor_valores_e_mantem_os_campos_validos() {
    for (extra, aviso) in [
        ("-d segredo", "multipart"),
        ("--json segredo", "multipart"),
        ("-F 'a=<segredo'", "arquivo"),
        ("-F 'a=@segredo,b'", "vários arquivos"),
        ("-F 'a=@\"segredo'", "malformado"),
        ("-F segredo", "sem nome"),
        ("-H 'Content-Type: segredo'", "Content-Type"),
    ] {
        let imported = import(&format!("curl https://x -F x=1 {extra} -F y=2"));
        let warnings = imported.warnings.join(" ");
        assert!(warnings.contains(aviso), "{extra}: {warnings}");
        assert!(!warnings.contains("segredo"), "{extra}: {warnings}");
        assert!(imported.request.headers.is_empty());
        assert!(imported.request.body.is_empty());
        assert_eq!(imported.request.body_type, BodyType::None);
        assert_eq!(
            imported.request.upload,
            Some(Upload::Multipart {
                fields: vec![
                    UploadField::Text {
                        name: "x".into(),
                        value: "1".into()
                    },
                    UploadField::Text {
                        name: "y".into(),
                        value: "2".into()
                    },
                ]
            })
        );
    }
    let imported = import("curl https://x -F 'campo=segredo;parte;type=text/plain'");
    assert!(imported.warnings[0].contains(";type="));
    assert!(!imported.warnings[0].contains("segredo"));
    assert_eq!(
        imported.request.upload,
        Some(Upload::Multipart {
            fields: vec![UploadField::Text {
                name: "campo".into(),
                value: "segredo;parte".into()
            }]
        })
    );
}

#[test]
fn multipart_respeita_o_metodo_e_deixa_o_transporte_gerar_o_delimitador() {
    for (flags, method) in [("-G", "POST"), ("--get -X PUT", "PUT"), ("-X GET", "GET")] {
        let request = clean(&format!(
            "curl https://x {flags} -H 'Content-Type: multipart/form-data' -F x=1 \
             -H 'content-type: Multipart/Form-Data; boundary=antigo' -H 'X-A: b'"
        ));
        assert_eq!(request.method, method);
        assert_eq!(request.headers, "X-A: b");
        assert!(matches!(request.upload, Some(Upload::Multipart { .. })));
    }
    for flags in ["-I", "-I -G", "-X HEAD"] {
        assert_eq!(
            import_curl(&format!("curl https://x {flags} -F x=1")),
            Err(CurlError::HeadBody)
        );
    }
    let imported = import("curl https://x -G -d q=1 -F x=2");
    assert_eq!(imported.request.url, "https://x?q=1");
    assert!(imported.request.upload.is_some());
    assert!(imported.warnings[0].contains("-G"));
}

#[test]
fn form_sem_campo_aceito_nao_deixa_o_content_type_nem_o_dado_sem_aviso() {
    let imported = import(
        "curl https://x -H 'Content-Type: multipart/form-data; boundary=antigo' -F 'f=<texto' -d a=1",
    );
    assert_eq!(imported.request.method, "POST");
    assert_eq!(imported.request.headers, "");
    assert_eq!(imported.request.body_type, BodyType::None);
    assert!(imported.request.body.is_empty());
    assert_eq!(
        imported.request.upload,
        Some(Upload::Multipart { fields: vec![] })
    );
    assert!(imported.warnings.iter().any(|w| w.contains("-F")));
    assert!(
        imported
            .warnings
            .iter()
            .any(|w| w.contains("todos ignorados"))
    );
    assert!(imported.warnings.iter().any(|w| w.contains("prevalece")));

    let imported = import("curl https://x --form-string nome=");
    assert_eq!(
        imported.request.upload,
        Some(Upload::Multipart {
            fields: vec![UploadField::Text {
                name: "nome".into(),
                value: String::new()
            }]
        })
    );
    assert!(imported.warnings.is_empty(), "{:?}", imported.warnings);
}

#[test]
fn modificador_sem_valor_nao_descarta_o_arquivo() {
    let cases: [(&str, Option<&str>, Option<&str>); 3] = [
        (";", None, None),
        (";type", None, None),
        (";filename;type=text/plain", None, Some("text/plain")),
    ];
    for (modifiers, file_name, content_type) in cases {
        let imported = import(&format!("curl https://x -F 'f=@/tmp/a.txt{modifiers}'"));
        assert_eq!(
            imported.request.upload,
            Some(Upload::Multipart {
                fields: vec![UploadField::File {
                    name: "f".into(),
                    path: "/tmp/a.txt".into(),
                    file_name: file_name.map(Into::into),
                    content_type: content_type.map(Into::into),
                }],
            }),
            "{modifiers}"
        );
        assert!(!imported.warnings.is_empty(), "{modifiers}");
    }

    // Vários arquivos continuam recusados, e o campo inteiro fica de fora.
    let imported = import("curl https://x -F 'f=@/tmp/a.txt;,/b'");
    assert!(
        imported
            .warnings
            .iter()
            .any(|w| w.contains("vários arquivos"))
    );
    assert_eq!(
        imported.request.upload,
        Some(Upload::Multipart { fields: vec![] })
    );
}

#[test]
fn caminho_relativo_avisa_sem_citar_o_caminho() {
    let imported = import("curl https://x -F 'f=@foto-segredo.jpg'");
    assert!(imported.warnings.iter().any(|w| w.contains("relativo")));
    assert!(!imported.warnings.join(" ").contains("foto-segredo"));
    // Uma variável no meio do caminho não o torna absoluto.
    let imported = import("curl https://x -F 'f=@fotos/{{nome}}.jpg'");
    assert!(imported.warnings.iter().any(|w| w.contains("relativo")));
    for command in [
        "curl https://x -F 'f=@/tmp/foto.jpg'",
        "curl https://x -F 'f=@{{pasta}}/foto.jpg'",
    ] {
        clean(command);
    }
}

#[test]
fn avisa_sobre_curingas_e_referencias_de_segredo() {
    assert!(import("curl 'http://x/[1-3]'").warnings[0].contains("curinga"));
    assert!(import("curl 'http://x/{a,b}'").warnings[0].contains("curinga"));
    clean("curl 'http://[::1]/{{a}}?x={{b}}'");
    let imported = import("curl http://x -H 'X-K: myhttp-secret://env/HOME'");
    assert!(imported.warnings[0].contains("referências de segredos"));
}

#[test]
fn erros_nao_repetem_valores() {
    let cases = [
        ("", CurlError::NotCurl),
        ("wget http://x", CurlError::NotCurl),
        ("A=segredo curl http://x", CurlError::NotCurl),
        ("curl", CurlError::MissingUrl),
        ("curl http://a http://segredo", CurlError::MultipleUrls),
        ("curl --url http://a segredo", CurlError::MultipleUrls),
        ("curl http://a --next http://segredo", CurlError::Next),
        ("curl http://a -: http://segredo", CurlError::Next),
        ("curl ftp://segredo", CurlError::Url),
        ("curl 'http://x/segredo aqui'", CurlError::Url),
        ("curl http://x -X 'seg redo'", CurlError::Method),
        ("curl http://x -I -d segredo", CurlError::HeadBody),
        ("curl http://x -X HEAD -d segredo", CurlError::HeadBody),
        ("curl http://x -H", CurlError::MissingValue("-H".into())),
        (
            "curl http://x --data-raw",
            CurlError::MissingValue("--data-raw".into()),
        ),
    ];
    for (command, expected) in cases {
        let error = import_curl(command).expect_err(command);
        assert_eq!(error, expected, "{command}");
        assert!(!error.to_string().contains("segredo"), "{command}");
    }
    let imported = import(
        "curl http://x -H 'segredo sem dois-pontos' -H 'nome segredo: a' \
         -H $'X: a\\nsegredo' -b segredo -u segredo -e 'segredo;auto'",
    );
    assert!(!imported.warnings.join(" ").contains("segredo"));
}
