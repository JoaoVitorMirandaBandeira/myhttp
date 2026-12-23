use myhttp_core::{
    AuthType, BodyType, Collection, PairError, PrepareError, Request, Workspace, is_variable_name,
    read_pair_lines, write_pair_line,
};

fn workspace(edit: impl FnOnce(&mut Request)) -> Workspace {
    let mut request = Request {
        disabled_inherited_headers: Vec::new(),
        id: "r".into(),
        name: "teste".into(),
        method: "POST".into(),
        url: "https://example.com/".into(),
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
    };
    edit(&mut request);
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
        ..Workspace::default()
    }
}

#[test]
fn pairs_make_the_round_trip() {
    for separator in [':', '='] {
        let pairs = [
            ("a", "1", true),
            ("a", "1", true),
            ("vazio", "", true),
            ("sinais", "x=y:z# w ", true),
            ("desativado", "{{ausente}}", false),
            ("desativado", "", false),
            ("# cerquilha", "2", false),
            ("#sem-espaco", "3", true),
        ];
        let text = pairs
            .map(|(name, value, enabled)| write_pair_line(name, value, separator, enabled).unwrap())
            .join("\n");
        let read: Vec<_> = read_pair_lines(&text, separator)
            .map(|line| (line.name, line.value, line.enabled))
            .collect();
        assert_eq!(read, pairs, "{text}");
    }
}

#[test]
fn reading_keeps_line_numbers_and_lines_without_separator() {
    let lines: Vec<_> = read_pair_lines("\n a = b \r\nsolta\n# nota\n#c=d\n  # e=f", '=')
        .map(|line| (line.number, line.enabled, line.name, line.value))
        .collect();
    assert_eq!(
        lines,
        [
            (2, true, "a", " b "),
            (3, true, "", "solta"),
            (4, false, "", "nota"),
            (5, true, "#c", "d"),
            // Só o prefixo no começo da linha desativa.
            (6, true, "# e", "f"),
        ]
    );
}

#[test]
fn writing_refuses_what_would_not_be_read_back() {
    for (name, value, separator, error) in [
        ("", "1", '=', PairError::EmptyName),
        ("  ", "1", ':', PairError::EmptyName),
        ("a=b", "1", '=', PairError::Separator),
        ("a:b", "1", ':', PairError::Separator),
        ("a\nb", "1", '=', PairError::Control),
        ("a", "1\r2", ':', PairError::Control),
        ("a", "\0", '=', PairError::Control),
        ("# a", "1", '=', PairError::DisabledPrefix),
        ("  # a", "1", ':', PairError::DisabledPrefix),
    ] {
        assert_eq!(
            write_pair_line(name, value, separator, true),
            Err(error),
            "{name:?}"
        );
    }
    assert_eq!(write_pair_line(" A ", "", ':', true).as_deref(), Ok("A: "));
    assert_eq!(
        write_pair_line("# a", "1", '=', false).as_deref(),
        Ok("# # a=1")
    );
}

#[test]
fn disabled_lines_are_neither_sent_nor_resolved() {
    let workspace = workspace(|request| {
        request.headers = "# X-A: {{ausente}}\n# sem separador\nX-B: a:b".into();
        request.params = "# {{ausente}}={{ausente}}\np=1\np=1\nv=\ne=a=b\n# p=2".into();
        request.body_type = BodyType::Form;
        request.body = "# q={{ausente}}\nf=1\nf=1\n# # g=2\nh=".into();
    });
    assert!(workspace.inspect("r").unwrap().variables.is_empty());
    let prepared = workspace.prepare("r").unwrap();
    assert_eq!(
        prepared.url.as_str(),
        "https://example.com/?p=1&p=1&v=&e=a%3Db"
    );
    let headers: Vec<_> = prepared
        .headers
        .iter()
        .map(|(name, value)| (name.as_str(), value.to_str().unwrap()))
        .collect();
    assert_eq!(
        headers,
        [
            ("x-b", "a:b"),
            ("content-type", "application/x-www-form-urlencoded")
        ]
    );
    assert_eq!(prepared.body.as_deref(), Some(b"f=1&f=1&h=".as_slice()));
}

#[test]
fn active_errors_keep_the_line_number_and_bodies_keep_their_text() {
    let invalid = workspace(|request| request.params = "# a=1\nsolta".into());
    assert!(matches!(
        invalid.prepare("r"),
        Err(PrepareError::Pair { line: 2, .. })
    ));

    for body_type in [BodyType::Json, BodyType::Text] {
        let workspace = workspace(|request| {
            request.body_type = body_type;
            request.body = "# título".into();
        });
        let prepared = workspace.prepare("r").unwrap();
        assert_eq!(prepared.body.as_deref(), Some("# título".as_bytes()));
    }
}

#[test]
fn variable_names_recognized_by_braces() {
    for name in ["a", "base_url", "meu termo", "é.ç-1", "$x"] {
        assert!(is_variable_name(name), "{name}");
        let mut workspace = workspace(|request| {
            request.params = format!("p={{{{{name}}}}}");
        });
        workspace.collections[0]
            .variables
            .insert(name.into(), "ok".into());
        assert_eq!(
            workspace.prepare("r").unwrap().url.query(),
            Some("p=ok"),
            "{name}"
        );
    }
    for name in [
        "", " ", " a", "a ", "a\"b", "a{b", "a}b", "a\nb", "a\rb", "{{a}}",
    ] {
        assert!(!is_variable_name(name), "{name:?}");
    }
}
