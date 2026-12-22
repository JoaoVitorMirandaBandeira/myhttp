//! Nomes de autorização e máscara de credenciais, usados pelo envio, pelo histórico e pela tela Detalhes.

use std::collections::BTreeSet;

use regex::Regex;
use serde_json::Value;

/// O nome canônico do esquema de autorização, se for um dos conhecidos.
pub fn known_scheme(text: &str) -> Option<&'static str> {
    ["Basic", "Bearer", "Digest", "Negotiate", "NTLM"]
        .into_iter()
        .find(|known| known.eq_ignore_ascii_case(text))
}

/// Troca por `••••` cada credencial de 4 caracteres ou mais, também nas formas codificadas.
pub fn masker(credentials: &[String]) -> impl Fn(&str) -> String + Send + Sync + use<> {
    let patterns: BTreeSet<String> = credentials
        .iter()
        .filter(|value| value.trim().chars().count() >= 4)
        .flat_map(|value| {
            let encoded: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
            let escaped = Value::String(value.to_owned()).to_string();
            [
                value.trim().to_owned(),
                value.clone(),
                encoded.replace('+', "%20"),
                encoded,
                escaped[1..escaped.len() - 1].to_owned(),
            ]
        })
        .collect();
    let mut patterns: Vec<_> = patterns.iter().map(String::as_str).collect();
    patterns.sort_unstable_by_key(|value| std::cmp::Reverse(value.len()));
    let matcher = (!patterns.is_empty()).then(|| {
        Regex::new(
            &patterns
                .into_iter()
                .map(regex::escape)
                .collect::<Vec<_>>()
                .join("|"),
        )
    });
    move |value: &str| match &matcher {
        Some(Ok(matcher)) => matcher.replace_all(value, "••••").into_owned(),
        // Uma credencial grande demais para o filtro não pode liberar o texto recebido.
        Some(Err(_)) if !value.is_empty() => "••••".to_owned(),
        _ => value.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credential_length_is_counted_in_characters() {
        let mask = masker(&["úéô".into(), "éçõá".into()]);
        assert_eq!(mask("Recusado úéô e éçõá"), "Recusado úéô e ••••");
    }

    #[test]
    fn credentials_are_masked_in_every_encoded_form() {
        let mask = masker(&["1".into(), "teste-42".into(), "a b&c".into()]);
        assert_eq!(
            mask("Recebido 1: teste-42, a b&c, a+b%26c e a%20b%26c"),
            "Recebido 1: ••••, ••••, •••• e ••••"
        );
    }
}
