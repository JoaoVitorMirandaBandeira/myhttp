//! Acumula os segredos conhecidos numa execução e os remove de qualquer texto do relatório.

use std::collections::BTreeSet;

use myhttp_core::{encode_form_component, without_variables};
use myhttp_secrets::{Redactor, SecretRef, is_sensitive_variable_name};
use serde_json::Value;

pub(crate) const REDACTED: &str = "[REDACTED]";
/// Valor mínimo para tratar como segredo algo reconhecido só pelo nome.
const MIN_GUESSED_BYTES: usize = 4;
/// Texto guardado até o fim da execução, quando todos os segredos já são conhecidos.
const HELD_BYTES: usize = 8 * 1024;

#[derive(Default)]
pub(crate) struct Masker {
    secrets: BTreeSet<String>,
    redactor: Option<Redactor>,
}

/// Texto já mascarado com o que se sabia na captura.
pub(crate) struct Held {
    text: String,
    cut: bool,
}

impl Masker {
    /// Registra um valor sabidamente secreto, também nas formas escapadas.
    pub(crate) fn add(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        let escaped = Value::from(value).to_string();
        for form in [
            value.to_owned(),
            escaped[1..escaped.len() - 1].to_owned(),
            encode_form_component(value),
        ] {
            if self.secrets.insert(form) {
                self.redactor = None;
            }
        }
    }

    /// Registra um valor suspeito pelo nome. Valores muito curtos e só com variáveis ficam fora.
    pub(crate) fn add_guessed(&mut self, value: &str) {
        if value.len() >= MIN_GUESSED_BYTES
            && !SecretRef::is_reference(value)
            && !without_variables(value).trim().is_empty()
        {
            self.add(value);
        }
    }

    pub(crate) fn redact(&mut self, text: &str) -> String {
        self.redactor
            .get_or_insert_with(|| Redactor::new(self.secrets.iter().cloned()))
            .redact_text(text)
    }

    pub(crate) fn hold(&mut self, text: &str) -> Held {
        let mut text = self.redact(text);
        let cut = text.len() > HELD_BYTES;
        if cut {
            text.truncate(text.floor_char_boundary(HELD_BYTES));
        }
        Held { text, cut }
    }

    /// Mascara de novo, com os segredos aprendidos depois, e só então limita o tamanho.
    pub(crate) fn release(&mut self, held: &Held, limit: usize) -> String {
        let mut text = self.redact(&held.text);
        if held.cut {
            // O corte pode ter partido um segredo, que já não casaria por inteiro.
            let start = text.char_indices().map(|(index, _)| index).find(|&index| {
                let tail = &text[index..];
                self.secrets
                    .iter()
                    .any(|secret| secret.len() > tail.len() && secret.starts_with(tail))
            });
            if let Some(start) = start {
                text.truncate(start);
                text.push_str(REDACTED);
            }
        }
        match text.char_indices().nth(limit) {
            Some((end, _)) => format!("{}…", &text[..end]),
            None if held.cut => format!("{text}…"),
            None => text,
        }
    }
}

/// Nome de variável, coluna, chave JSON, parâmetro ou cabeçalho que costuma guardar credencial.
pub(crate) fn is_sensitive_name(name: &str) -> bool {
    let probe = [(name.to_owned(), "x".to_owned())];
    is_sensitive_variable_name(name)
        // O redator altera o valor somente nos cabeçalhos que considera sensíveis.
        || Redactor::default().redact_headers(&probe)[0].1 != "x"
}

/// Cópia do JSON sem os valores guardados em chaves sensíveis.
pub(crate) fn hide_sensitive_keys(value: &Value) -> Value {
    match value {
        Value::Object(fields) => fields
            .iter()
            .map(|(name, value)| {
                let value = if is_sensitive_name(name) {
                    Value::from(REDACTED)
                } else {
                    hide_sensitive_keys(value)
                };
                (name.clone(), value)
            })
            .collect::<serde_json::Map<_, _>>()
            .into(),
        Value::Array(items) => items.iter().map(hide_sensitive_keys).collect(),
        other => other.clone(),
    }
}
