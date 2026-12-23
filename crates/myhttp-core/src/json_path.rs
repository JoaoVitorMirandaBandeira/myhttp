//! Caminhos simples como `$.itens[0].id`.

use std::collections::HashMap;

use serde_json::{Value, value::RawValue};

pub enum Segment<'a> {
    Key(&'a str),
    Index(usize),
}

pub fn parse(path: &str) -> Option<Vec<Segment<'_>>> {
    let mut rest = path.strip_prefix('$')?;
    let mut segments = Vec::new();
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix('.') {
            let end = after.find(['.', '[']).unwrap_or(after.len());
            let (key, tail) = after.split_at(end);
            if key.is_empty() || key.contains(']') {
                return None;
            }
            segments.push(Segment::Key(key));
            rest = tail;
        } else {
            let (index, tail) = rest.strip_prefix('[')?.split_once(']')?;
            if !index.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            segments.push(Segment::Index(index.parse().ok()?));
            rest = tail;
        }
    }
    Some(segments)
}

pub fn find<'a>(value: &'a Value, segments: &[Segment<'_>]) -> Option<&'a Value> {
    segments
        .iter()
        .try_fold(value, |value, segment| match segment {
            Segment::Key(key) => value.as_object()?.get(*key),
            Segment::Index(index) => value.as_array()?.get(*index),
        })
}

/// O texto exato, como está em `text`, do valor que o caminho alcança.
///
/// Não passa pelos números: `1E5` e inteiros longos saem como foram escritos. Chave repetida
/// vale a última, como em [`find`]. Devolve `None` se o caminho não existe ou se `text` não é JSON.
pub fn find_raw<'a>(text: &'a str, segments: &[Segment<'_>]) -> Option<&'a str> {
    let mut current: &'a RawValue = serde_json::from_str(text).ok()?;
    for segment in segments {
        current = match segment {
            Segment::Key(key) => {
                let mut members: HashMap<String, &'a RawValue> =
                    serde_json::from_str(current.get()).ok()?;
                members.remove(*key)?
            }
            Segment::Index(index) => {
                let items: Vec<&'a RawValue> = serde_json::from_str(current.get()).ok()?;
                items.into_iter().nth(*index)?
            }
        };
    }
    Some(current.get())
}
