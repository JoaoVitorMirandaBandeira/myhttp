use myhttp_core::json_path::{find, find_raw, parse};
use serde_json::Value;

#[test]
fn find_raw_keeps_the_text_of_numbers() {
    let text = r#"{"itens":[{"id":123456789012345678901234567890,"taxa":1E5}]}"#;
    let segments = parse("$.itens[0].id").unwrap();
    assert_eq!(
        find_raw(text, &segments),
        Some("123456789012345678901234567890")
    );
    let segments = parse("$.itens[0].taxa").unwrap();
    assert_eq!(find_raw(text, &segments), Some("1E5"));
}

#[test]
fn find_raw_takes_the_last_repeated_key_and_decoded_names() {
    // `"a\u0062"` é a chave `ab`: não repete `a`.
    let text = r#"{"a":1,"a":2,"a\u0062":3}"#;
    assert_eq!(find_raw(text, &parse("$.a").unwrap()), Some("2"));
    assert_eq!(find_raw(text, &parse("$.ab").unwrap()), Some("3"));
    let value: Value = serde_json::from_str(text).unwrap();
    assert_eq!(find(&value, &parse("$.a").unwrap()), Some(&Value::from(2)));
    let text = r#"{"a":1,"a":{"x":[true]}}"#;
    assert_eq!(find_raw(text, &parse("$.a.x[0]").unwrap()), Some("true"));
}

#[test]
fn find_raw_agrees_with_find() {
    let text = r#" {"k":["x]", {"a.b": null, "": [0, "\"q"]}], "t": -0.0 } "#;
    let value: Value = serde_json::from_str(text).unwrap();
    for path in [
        "$",
        "$.k",
        "$.k[0]",
        "$.k[1].a.b",
        "$.k[1][0]",
        "$.t",
        "$.k[1].no",
    ] {
        let segments = parse(path).unwrap();
        let expected = find(&value, &segments).map(ToString::to_string);
        let found = find_raw(text, &segments)
            .map(|raw| serde_json::from_str::<Value>(raw).unwrap().to_string());
        assert_eq!(found, expected, "caminho {path}");
    }
}

#[test]
fn parse_rejects_malformed_paths() {
    for path in [
        "",
        "a",
        "itens",
        "$a",
        "$.",
        "$..a",
        "$[]",
        "$[-1]",
        "$[ 0]",
        "$[+1]",
        "$[0",
        "$.a[",
        "$.a]",
        "$.a[0]]",
        "$[99999999999999999999999999]",
    ] {
        assert!(
            parse(path).is_none(),
            "caminho {path:?} deveria ser inválido"
        );
    }
    assert!(parse("$").is_some_and(|segments| segments.is_empty()));
    assert!(parse("$[0].a").is_some());
}

#[test]
fn find_raw_rejects_missing_paths_and_wrong_kinds() {
    let text = r#"{"itens":[1,2]}"#;
    assert_eq!(find_raw(text, &parse("$.itens[2]").unwrap()), None);
    assert_eq!(find_raw(text, &parse("$.itens.x").unwrap()), None);
    assert_eq!(find_raw(text, &parse("$[0]").unwrap()), None);
    assert_eq!(find_raw("não é json", &parse("$").unwrap()), None);
    assert_eq!(find_raw(text, &parse("$").unwrap()), Some(text));
}
