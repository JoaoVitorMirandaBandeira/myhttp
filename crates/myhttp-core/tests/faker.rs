use myhttp_core::{FAKE_KEYS, FakeKind, PrepareError, Workspace, fake_key, is_variable_name};
use serde_json::{Value, json};

/// Uma coleção com uma requisição `POST`, do tipo de corpo e texto dados.
fn workspace(body_type: &str, body: &str, variables: Value) -> Workspace {
    let doc = json!({
        "version": 2,
        "active_environment": "",
        "environments": [],
        "collections": [{
            "id": "c", "name": "API", "variables": variables,
            "auth_type": "Nenhuma", "auth_name": "", "auth_value": "",
            "folders": [],
            "requests": [{
                "id": "r", "name": "Teste", "method": "POST", "folder": "",
                "variables": {}, "url": "https://example.com/itens",
                "headers": "", "params": "", "body_type": body_type, "body": body,
                "auth_type": "Nenhuma", "auth_name": "", "auth_value": ""
            }]
        }]
    });
    Workspace::from_json(doc.to_string().as_bytes()).unwrap()
}

/// Corpo resolvido, como texto, para uma requisição do tipo de corpo dado.
fn resolved(body_type: &str, body: &str) -> String {
    let ws = workspace(body_type, body, json!({}));
    let prepared = ws.prepare("r").unwrap();
    String::from_utf8(prepared.body.unwrap()).unwrap()
}

fn digits_of(text: &str) -> Vec<u32> {
    text.chars().filter_map(|ch| ch.to_digit(10)).collect()
}

/// Dígito verificador pelos pesos do CPF ou do CNPJ.
fn check_digit(digits: &[u32], weights: &[u32]) -> u32 {
    let sum: u32 = digits.iter().zip(weights).map(|(d, w)| d * w).sum();
    let rest = sum % 11;
    if rest < 2 { 0 } else { 11 - rest }
}

fn cpf_is_valid(text: &str) -> bool {
    let shape = text.len() == 14
        && text.char_indices().all(|(index, ch)| match index {
            3 | 7 => ch == '.',
            11 => ch == '-',
            _ => ch.is_ascii_digit(),
        });
    let digits = digits_of(text);
    if !shape || digits.len() != 11 || digits.iter().all(|d| *d == digits[0]) {
        return false;
    }
    let first = check_digit(&digits[..9], &[10, 9, 8, 7, 6, 5, 4, 3, 2]);
    let second = check_digit(&digits[..10], &[11, 10, 9, 8, 7, 6, 5, 4, 3, 2]);
    digits[9] == first && digits[10] == second
}

fn cnpj_is_valid(text: &str) -> bool {
    let shape = text.len() == 18
        && text.char_indices().all(|(index, ch)| match index {
            2 | 6 => ch == '.',
            10 => ch == '/',
            15 => ch == '-',
            _ => ch.is_ascii_digit(),
        });
    let digits = digits_of(text);
    if !shape || digits.len() != 14 {
        return false;
    }
    let first = check_digit(&digits[..12], &[5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]);
    let second = check_digit(&digits[..13], &[6, 5, 4, 3, 2, 9, 8, 7, 6, 5, 4, 3, 2]);
    digits[12] == first && digits[13] == second
}

fn luhn_is_valid(digits: &[u32]) -> bool {
    let sum: u32 = digits
        .iter()
        .rev()
        .enumerate()
        .map(|(index, &value)| {
            if index % 2 == 1 {
                let doubled = value * 2;
                if doubled > 9 { doubled - 9 } else { doubled }
            } else {
                value
            }
        })
        .sum();
    sum.is_multiple_of(10)
}

#[test]
fn every_key_resolves_in_text_bodies() {
    for key in FAKE_KEYS {
        let text = resolved("Texto", &format!("{{{{faker.{}}}}}", key.name));
        assert!(!text.is_empty(), "{}", key.name);
        assert!(!text.contains("{{"), "{}: {text}", key.name);
        match key.kind {
            FakeKind::Text => assert!(!text.contains('\n'), "{}: {text:?}", key.name),
            FakeKind::Number => assert!(text.parse::<f64>().is_ok(), "{}: {text}", key.name),
            FakeKind::Boolean => assert!(text == "true" || text == "false", "{text}"),
        }
    }
}

#[test]
fn required_keys_exist_once_with_portuguese_names() {
    let required = [
        "nome",
        "primeiro_nome",
        "sobrenome",
        "email",
        "usuario",
        "senha",
        "telefone",
        "celular",
        "cpf",
        "cnpj",
        "rg",
        "cep",
        "rua",
        "numero",
        "bairro",
        "cidade",
        "estado",
        "uf",
        "pais",
        "endereco",
        "empresa",
        "cargo",
        "data",
        "data_passada",
        "data_futura",
        "data_nascimento",
        "hora",
        "data_hora",
        "timestamp",
        "inteiro",
        "decimal",
        "preco",
        "booleano",
        "uuid",
        "palavra",
        "frase",
        "paragrafo",
        "url",
        "dominio",
        "ipv4",
        "ipv6",
        "mac",
        "cor_hex",
        "user_agent",
        "cartao_credito",
        "placa",
        "latitude",
        "longitude",
    ];
    for name in required {
        assert_eq!(
            FAKE_KEYS.iter().filter(|key| key.name == name).count(),
            1,
            "{name}"
        );
    }
    for key in FAKE_KEYS {
        assert!(is_variable_name(key.name), "{}", key.name);
        assert!(
            key.name
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch == '_' || ch.is_ascii_digit()),
            "{}",
            key.name
        );
        assert!(fake_key(&format!("faker.{}", key.name)).is_some());
    }
}

#[test]
fn documents_are_valid_and_generated_per_send() {
    for _ in 0..200 {
        let cpf = resolved("Texto", "{{faker.cpf}}");
        assert!(cpf_is_valid(&cpf), "{cpf}");
        let cnpj = resolved("Texto", "{{faker.cnpj}}");
        assert!(cnpj_is_valid(&cnpj), "{cnpj}");
    }
    for _ in 0..50 {
        let card = resolved("Texto", "{{faker.cartao_credito}}");
        let digits = digits_of(&card);
        assert!(matches!(card.len(), 15 | 16), "{card}");
        assert!(
            ["411111", "555555", "378282"]
                .iter()
                .any(|prefix| card.starts_with(prefix)),
            "{card}"
        );
        assert!(luhn_is_valid(&digits), "{card}");
    }
}

#[test]
fn each_occurrence_and_each_send_gets_a_new_value() {
    let ws = workspace("Texto", "{{faker.uuid}} {{faker.uuid}}", json!({}));
    let first = String::from_utf8(ws.prepare("r").unwrap().body.unwrap()).unwrap();
    let (left, right) = first.split_once(' ').unwrap();
    assert_ne!(left, right);
    let second = String::from_utf8(ws.prepare("r").unwrap().body.unwrap()).unwrap();
    assert_ne!(first, second);
}

#[test]
fn json_bodies_keep_numbers_and_booleans_unquoted() {
    let body = r#"{"nome": {{faker.nome}}, "idade": {{faker.inteiro}}, "ativo": {{faker.booleano}}, "preco": {{faker.preco}}, "lat": {{faker.latitude}}, "texto": "{{faker.nome}}"}"#;
    let parsed: Value = serde_json::from_str(&resolved("JSON", body)).unwrap();
    assert!(parsed["nome"].is_string());
    assert!(parsed["idade"].is_u64());
    assert!(parsed["ativo"].is_boolean());
    assert!(parsed["preco"].is_number());
    assert!(parsed["lat"].is_number());
    assert!(parsed["texto"].is_string());
}

#[test]
fn json_text_inside_quotes_is_escaped_and_not_double_quoted() {
    let body = r#"{"a": "\"{{faker.nome}}\" {{faker.cpf}}", "b": {{faker.nome}}}"#;
    let parsed: Value = serde_json::from_str(&resolved("JSON", body)).unwrap();
    let a = parsed["a"].as_str().unwrap();
    assert!(a.starts_with('"') && a.contains(' ') && cpf_is_valid(a.rsplit(' ').next().unwrap()));
    assert!(parsed["b"].is_string());
}

#[test]
fn json_user_variables_mixed_with_faker_stay_valid() {
    // Variável do usuário que cita `faker` fora de aspas, junto de um texto entre aspas.
    let ws = workspace(
        "JSON",
        r#"{"n": {{x}}, "s": "{{faker.frase}}"}"#,
        json!({"x": "{{faker.nome}}"}),
    );
    let body = String::from_utf8(ws.prepare("r").unwrap().body.unwrap()).unwrap();
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert!(parsed["n"].is_string());
    assert!(parsed["s"].is_string());
}

#[test]
fn faker_inside_a_user_variable_follows_the_json_position() {
    let ws = workspace(
        "JSON",
        r#"{"n": {{x}}, "s": "{{x}}"}"#,
        json!({"x": "{{faker.inteiro}}"}),
    );
    let body = String::from_utf8(ws.prepare("r").unwrap().body.unwrap()).unwrap();
    let parsed: Value = serde_json::from_str(&body).unwrap();
    assert!(parsed["n"].is_u64());
    assert!(parsed["s"].is_string());
}

#[test]
fn user_variable_with_the_same_name_wins() {
    let ws = workspace("Texto", "{{faker.nome}}", json!({"faker.nome": "fixo"}));
    let body = String::from_utf8(ws.prepare("r").unwrap().body.unwrap()).unwrap();
    assert_eq!(body, "fixo");
    assert!(ws.inspect("r").is_ok());
}

#[test]
fn unknown_keys_stay_undefined_with_the_same_message() {
    for reference in ["{{faker.inexistente}}", "{{faker}}", "{{faker.}}"] {
        let ws = workspace("Texto", reference, json!({}));
        match ws.prepare("r") {
            Err(PrepareError::Undefined { name, .. }) => {
                assert!(name.starts_with("faker"), "{name}")
            }
            other => panic!("{reference}: {other:?}"),
        }
    }
    assert_eq!(
        PrepareError::Undefined {
            field: "corpo".into(),
            name: "faker.x".into()
        }
        .to_string(),
        "Variável indefinida em corpo: faker.x."
    );
}

#[test]
fn inspection_does_not_report_faker_as_missing() {
    let ws = workspace("JSON", r#"{"nome": {{faker.nome}}}"#, json!({}));
    assert!(ws.inspect("r").is_ok());
    assert!(ws.prepare("r").is_ok());
}

#[test]
fn json_preview_follows_the_quotes_of_the_text_around_fake_data() {
    // `{{"}}` não é variável: as aspas dele contam, e o `faker` depois dele está fora de aspas.
    let text = r#"{"b":"{{"}}, "n": {{faker.nome}}, "t": "{{faker.nome}}"}"#;
    let (filled, missing) = myhttp_core::resolve_json_preview(text, |_| None).unwrap();
    assert_eq!(
        filled,
        r#"{"b":"{{"}}, "n": "Maria Silva", "t": "Maria Silva"}"#
    );
    assert!(missing.is_empty());
    // Variável do usuário é resolvida como o envio, e o estado segue o valor dela.
    let lookup = |name: &str| (name == "x").then_some(("x", "\"ok\""));
    let (user, missing) =
        myhttp_core::resolve_json_preview(r#"{"n": {{x}}, "m": {{faker.inteiro}}}"#, lookup)
            .unwrap();
    assert_eq!(user, r#"{"n": "ok", "m": 42}"#);
    assert!(missing.is_empty());
}

#[test]
fn json_preview_resolves_user_variables_recursively_with_the_send_rule() {
    let lookup = |name: &str| match name {
        "x" => Some(("x", "{{faker.nome}}")),
        "y" => Some(("y", "{{faker.inteiro}}")),
        _ => None,
    };
    let (text, missing) =
        myhttp_core::resolve_json_preview(r#"{"n": {{x}}, "s": "{{y}}"}"#, lookup).unwrap();
    assert_eq!(text, r#"{"n": "Maria Silva", "s": "42"}"#);
    assert!(missing.is_empty());

    let lookup = |name: &str| (name == "faker.nome").then_some(("faker.nome", "{{nao_existe}}"));
    let (_, missing) =
        myhttp_core::resolve_json_preview(r#"{"n": {{faker.nome}}}"#, lookup).unwrap();
    assert_eq!(missing, vec!["{{nao_existe}}".to_owned()]);
}
