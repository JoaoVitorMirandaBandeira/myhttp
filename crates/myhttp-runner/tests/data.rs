use myhttp_runner::{DataError, DataSet};

#[test]
fn csv_fixture_keeps_quotes_commas_and_line_breaks() {
    let data = DataSet::from_csv(include_bytes!("fixtures/usuarios.csv")).unwrap();
    assert_eq!(data.columns(), ["id", "nome", "senha"]);
    assert_eq!(data.rows().len(), 2);
    assert_eq!(data.rows()[0]["nome"], "Silva, Ana");
    assert_eq!(data.rows()[1]["nome"], "Bruno \"B\" Souza\nsegunda linha");
    assert!(!format!("{data:?}").contains("senha-da-ana"));
}

#[test]
fn json_fixture_keeps_non_text_values_as_written() {
    let data = DataSet::from_json(include_bytes!("fixtures/usuarios.json")).unwrap();
    assert_eq!(data.columns(), ["ativo", "extra", "id", "nome"]);
    assert_eq!(data.rows()[0]["id"], "9007199254740993");
    assert_eq!(data.rows()[0]["ativo"], "true");
    assert_eq!(data.rows()[0]["extra"], "null");
    assert_eq!(data.rows()[1]["id"], "2");
    assert_eq!(data.rows()[1]["extra"], "[1, 2]");
}

#[test]
fn csv_accepts_bom_crlf_empty_values_and_trailing_lines() {
    let data = DataSet::from_csv("\u{feff} a , b\r\n1,\r\n\"\",2\r\n\r\n\n".as_bytes()).unwrap();
    assert_eq!(data.columns(), ["a", "b"]);
    assert_eq!(data.rows().len(), 2);
    assert_eq!(data.rows()[0]["b"], "");
    assert_eq!(data.rows()[1]["a"], "");
    // Com uma só coluna, um valor vazio entre aspas continua sendo uma linha.
    let data = DataSet::from_csv(b"a\n\"\"").unwrap();
    assert_eq!(data.rows().len(), 1);
}

#[test]
fn csv_errors_cite_the_physical_line_without_values() {
    assert_eq!(
        DataSet::from_csv(b"a,b\n\"x\ny\",1\nsegredo\n"),
        Err(DataError::ColumnCount {
            line: 4,
            expected: 2,
            found: 1
        })
    );
    assert_eq!(
        DataSet::from_csv(b"a,b\n1,2,3\n"),
        Err(DataError::ColumnCount {
            line: 2,
            expected: 2,
            found: 3
        })
    );
    assert_eq!(
        DataSet::from_csv(b"a\n1\n\"aberto\n"),
        Err(DataError::OpenQuote { line: 3 })
    );
    assert_eq!(
        DataSet::from_csv(b"a\n\"x\"y\n"),
        Err(DataError::AfterQuote { line: 2 })
    );
}

#[test]
fn invalid_or_empty_data_is_rejected() {
    for csv in [&b""[..], b"a,b\n"] {
        assert_eq!(DataSet::from_csv(csv), Err(DataError::Empty));
    }
    for csv in [&b"a,a\n1,2"[..], b"a, \n1,2", b"{{a}}\n1"] {
        assert_eq!(DataSet::from_csv(csv), Err(DataError::Column));
    }
    assert_eq!(DataSet::from_csv(b"a\n\xff"), Err(DataError::Encoding));
    assert_eq!(DataSet::from_json(b"[]"), Err(DataError::Empty));
    for json in [&b"{}"[..], b"[1]", b"nada"] {
        assert_eq!(DataSet::from_json(json), Err(DataError::Json));
    }
    assert_eq!(
        DataSet::from_json(br#"[{"a":1," a":2}]"#),
        Err(DataError::Column)
    );
}

#[test]
fn json_rejects_a_repeated_key_instead_of_dropping_a_value() {
    for json in [&br#"[{"id":1,"id":2}]"#[..], br#"[{"id":1},{"a":1,"a":1}]"#] {
        assert_eq!(DataSet::from_json(json), Err(DataError::Column));
    }
}
