use std::{borrow::Cow, collections::HashMap, fmt};

use gpui_kit::SharedString;
use myhttp_core::resolve_json_preview;

/// Único espaço em branco que o JSON aceita; U+00A0 e afins são conteúdo.
const JSON_WHITESPACE: [char; 4] = [' ', '\t', '\n', '\r'];
/// Acima disto a colagem não é formatada na thread da interface.
pub const MAX_PASTED_FORMAT_BYTES: usize = 256 * 1024;

/// Erro retornado quando um texto JSON com `{{variáveis}}` não pode ser formatado com segurança.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FormatJsonError {
    pub line: usize,
    pub column: usize,
    pub reason: String,
}

impl fmt::Display for FormatJsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} (linha {}, coluna {}).",
            self.reason, self.line, self.column
        )
    }
}

impl std::error::Error for FormatJsonError {}

/// Monta o erro com linha e coluna (em caracteres) de um offset em bytes.
fn err_at(input: &str, offset: usize, reason: &str) -> FormatJsonError {
    let before = &input[..offset];
    let line_start = before.rfind('\n').map_or(0, |newline| newline + 1);
    FormatJsonError {
        line: before.matches('\n').count() + 1,
        column: before[line_start..].chars().count() + 1,
        reason: reason.into(),
    }
}

/// Valida a variável que começa em `start` e devolve o offset logo após o `}}`.
fn variable_end(input: &str, start: usize) -> Result<usize, FormatJsonError> {
    let fail = |reason| Err(err_at(input, start, reason));
    let Some(length) = input[start + 2..].find("}}") else {
        return fail("variável `{{...}}` não foi fechada com `}}`");
    };
    let name = &input[start + 2..start + 2 + length];
    if name.trim().is_empty() {
        return fail("variável `{{}}` vazia");
    }
    if name.contains(['{', '}', '"', '\n', '\r']) {
        return fail("variável `{{...}}` malformada ou não fechada");
    }

    let end = start + length + 4;
    let (before, after) = (&input[..start], &input[end..]);
    let glued =
        |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'"' | b'-' | b'+' | b'.');
    // `}}` depois da variável é legítimo: fecha dois objetos, como em `{"a":{"b":{{x}}}}`.
    if before.bytes().next_back().is_some_and(glued)
        || after.bytes().next().is_some_and(glued)
        || before.ends_with("}}")
        || after.starts_with("{{")
    {
        return fail("variável `{{...}}` colada em outro valor; separe com vírgula");
    }
    Ok(end)
}

/// Troca cada `{{nome}}` fora de strings por dígitos `1` com o mesmo número de bytes.
fn mask_template(input: &str) -> Result<String, FormatJsonError> {
    let mut masked = String::with_capacity(input.len());
    let (mut in_string, mut escaped) = (false, false);
    let mut i = 0;
    while let Some(c) = input[i..].chars().next() {
        if !in_string && input[i..].starts_with("{{") {
            let end = variable_end(input, i)?;
            masked.extend(std::iter::repeat_n('1', end - i));
            i = end;
            continue;
        }
        if in_string {
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
        } else {
            in_string = c == '"';
        }
        masked.push(c);
        i += c.len_utf8();
    }
    Ok(masked)
}

/// Valida a sintaxe da máscara. `Value` recusa números fora do intervalo de `f64`,
/// que são JSON válido: cada um vira `0` seguido de espaços, sem deslocar o restante.
fn validate_mask(input: &str, mut masked: String) -> Result<(), FormatJsonError> {
    loop {
        let Err(error) = serde_json::from_str::<serde_json::Value>(&masked) else {
            return Ok(());
        };
        let line = error.line().saturating_sub(1);
        if error.to_string().starts_with("number out of range") {
            let line_start: usize = masked.split_inclusive('\n').take(line).map(str::len).sum();
            // O trecho consumido é um prefixo válido do número; só podem faltar dígitos.
            let consumed = line_start + error.column();
            let rest = masked[consumed..].bytes();
            let end = consumed + rest.take_while(u8::is_ascii_digit).count();
            let start = masked[..end]
                .trim_end_matches(|c: char| c.is_ascii_digit() || "+-.eE".contains(c))
                .len();
            let zero = format!("0{}", " ".repeat(end - start - 1));
            masked.replace_range(start..end, &zero);
            continue;
        }
        // A coluna do `serde_json` é em bytes; a do erro é em caracteres do original.
        let column = input
            .split('\n')
            .nth(line)
            .unwrap_or_default()
            .char_indices()
            .take_while(|(offset, _)| *offset < error.column())
            .count()
            .max(1);
        return Err(FormatJsonError {
            line: line + 1,
            column,
            reason: describe_serde_error(&error).into(),
        });
    }
}

/// Reindenta `input` com 4 espaços e retorna `Ok(Some(novo))` apenas quando o texto muda,
/// `Ok(None)` quando já está formatado, ou `Err` quando não pode ser formatado com segurança.
pub fn apply_format(input: &str) -> Result<Option<String>, FormatJsonError> {
    let formatted = format_json(input)?;
    Ok((formatted != input).then_some(formatted))
}

/// Formata um JSON colado quando o destino está vazio ou totalmente selecionado.
///
/// Texto inválido, vazio ou com referência que o formatador não preserve fica
/// intacto (`None`). Devolve `Some` só quando há um texto formatado diferente.
pub fn format_pasted_json(
    existing: &str,
    selection: std::ops::Range<usize>,
    pasted: &str,
) -> Option<String> {
    if pasted.len() > MAX_PASTED_FORMAT_BYTES {
        return None;
    }
    let target_is_free =
        existing.is_empty() || (selection.start == 0 && selection.end == existing.len());
    if !target_is_free || pasted.trim_matches(JSON_WHITESPACE).is_empty() {
        return None;
    }
    let formatted = format_json(pasted).ok()?;
    (formatted != pasted).then_some(formatted)
}

/// Reindenta um texto JSON com 4 espaços sem resolver `{{variáveis}}`.
///
/// Preserva ordem das chaves, chaves repetidas, números exatamente como digitados,
/// escapes em strings e referências `{{variavel}}` dentro ou fora de aspas.
pub fn format_json(input: &str) -> Result<String, FormatJsonError> {
    if input.trim_matches(JSON_WHITESPACE).is_empty() {
        return Ok(String::new());
    }
    validate_mask(input, mask_template(input)?)?;
    Ok(reindent(input))
}

fn push_newline(out: &mut String, level: usize) {
    out.push('\n');
    out.extend(std::iter::repeat_n("    ", level));
}

/// Reindenta o JSON já validado, copiando strings e `{{variáveis}}` byte a byte.
fn reindent(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let (mut in_string, mut escaped) = (false, false);
    let mut level: usize = 0;
    let mut i = 0;
    while let Some(c) = input[i..].chars().next() {
        let rest = &input[i..];
        i += c.len_utf8();
        if in_string {
            out.push(c);
            in_string = escaped || c != '"';
            escaped = !escaped && c == '\\';
            continue;
        }
        match c {
            ' ' | '\t' | '\n' | '\r' => {}
            '{' if rest.starts_with("{{") => {
                let length = rest.find("}}").map_or(rest.len(), |end| end + 2);
                out.push_str(&rest[..length]);
                i += length - 1;
            }
            '{' | '[' => {
                out.push(c);
                let close = if c == '{' { '}' } else { ']' };
                let after = input[i..].trim_start_matches(JSON_WHITESPACE);
                if after.starts_with(close) {
                    out.push(close);
                    i = input.len() - after.len() + 1;
                } else {
                    level += 1;
                    push_newline(&mut out, level);
                }
            }
            '}' | ']' => {
                level = level.saturating_sub(1);
                push_newline(&mut out, level);
                out.push(c);
            }
            ',' => {
                out.push(c);
                push_newline(&mut out, level);
            }
            ':' => out.push_str(": "),
            _ => {
                in_string = c == '"';
                out.push(c);
            }
        }
    }
    out
}

/// O que `rewrite_json` faz com cada parte de um JSON já aceito por `serde_json`. Os padrões deixam
/// tudo como está. A máscara da Requisição enviada e o Formatado da resposta trocam só o que precisam.
pub trait JsonRules {
    /// Chave, já decodificada, como sai.
    fn key(&self, key: &str) -> String {
        key.to_owned()
    }

    /// Texto de um valor de string, já decodificado, como sai.
    fn string(&self, text: &str) -> String {
        text.to_owned()
    }

    /// Substituto de um número, `true` ou `false` escrito como `literal`. `None` deixa como está.
    /// `null` nunca chega aqui.
    fn literal(&self, _literal: &str) -> Option<&'static str> {
        None
    }

    /// Substituto do valor sob a chave `key`, cujo trecho cru é `raw`. `None` deixa como está.
    fn hidden_value(&self, _key: &str, _raw: &str) -> Option<&'static str> {
        None
    }
}

/// As regras do Formatado: os padrões, sem nenhuma troca.
struct Readable;

impl JsonRules for Readable {}

/// Copia um JSON já aceito por `serde_json`, token a token, pelas regras. Só confere o que a cópia
/// precisa: o texto que chega é válido, e a validação do `serde_json` também limita a profundidade.
struct Rewrite<'a, 'r> {
    rules: &'r dyn JsonRules,
    src: &'a str,
    at: usize,
    out: String,
}

impl<'a> Rewrite<'a, '_> {
    fn peek(&self) -> Option<u8> {
        self.src.as_bytes().get(self.at).copied()
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    /// Consome `byte`, depois dos espaços, se for o próximo.
    fn eat(&mut self, byte: u8) -> bool {
        self.skip_ws();
        let found = self.peek() == Some(byte);
        if found {
            self.at += 1;
        }
        found
    }

    /// Lê a string na posição atual e devolve o texto decodificado. Sem barra invertida, o texto é a
    /// própria fatia do original.
    fn string(&mut self) -> Option<Cow<'a, str>> {
        self.skip_ws();
        let src = self.src;
        let start = self.at;
        if self.peek()? != b'"' {
            return None;
        }
        self.at += 1;
        loop {
            match self.peek()? {
                b'\\' => self.at += 2,
                b'"' => break,
                _ => self.at += 1,
            }
        }
        self.at += 1;
        let token = &src[start..self.at];
        if token.contains('\\') {
            serde_json::from_str::<String>(token).ok().map(Cow::Owned)
        } else {
            Some(Cow::Borrowed(&token[1..token.len() - 1]))
        }
    }

    /// Lê um número, `true`, `false` ou `null` na posição atual.
    fn word(&mut self) -> Option<&'a str> {
        self.skip_ws();
        let src = self.src;
        let start = self.at;
        while matches!(self.peek(), Some(byte) if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'+' | b'.'))
        {
            self.at += 1;
        }
        (self.at > start).then(|| &src[start..self.at])
    }

    fn push_json_string(&mut self, text: &str) -> Option<()> {
        self.out.push_str(&serde_json::to_string(text).ok()?);
        Some(())
    }

    fn value(&mut self) -> Option<()> {
        self.skip_ws();
        match self.peek()? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => {
                let text = self.string()?;
                let shown = self.rules.string(&text);
                self.push_json_string(&shown)
            }
            _ => self.scalar(),
        }
    }

    fn scalar(&mut self) -> Option<()> {
        let literal = self.word()?;
        match self.rules.literal(literal) {
            Some(shown) => self.push_json_string(shown),
            None => {
                self.out.push_str(literal);
                Some(())
            }
        }
    }

    fn object(&mut self) -> Option<()> {
        self.at += 1;
        self.out.push('{');
        if self.eat(b'}') {
            self.out.push('}');
            return Some(());
        }
        loop {
            let key = self.string()?;
            let shown_key = self.rules.key(&key);
            self.push_json_string(&shown_key)?;
            if !self.eat(b':') {
                return None;
            }
            self.out.push(':');
            self.skip_ws();
            let src = self.src;
            let start = self.at;
            let mark = self.out.len();
            self.value()?;
            if let Some(hidden) = self.rules.hidden_value(&key, &src[start..self.at]) {
                self.out.truncate(mark);
                self.push_json_string(hidden)?;
            }
            if self.eat(b',') {
                self.out.push(',');
                continue;
            }
            if !self.eat(b'}') {
                return None;
            }
            self.out.push('}');
            return Some(());
        }
    }

    fn array(&mut self) -> Option<()> {
        self.at += 1;
        self.out.push('[');
        if self.eat(b']') {
            self.out.push(']');
            return Some(());
        }
        loop {
            self.value()?;
            if self.eat(b',') {
                self.out.push(',');
                continue;
            }
            if !self.eat(b']') {
                return None;
            }
            self.out.push(']');
            return Some(());
        }
    }
}

/// Copia `input`, um JSON já aceito por `serde_json`, pelas `rules`. Devolve o texto sem espaços
/// extras, para `reindent` ou `format_json` darem a forma final.
pub fn rewrite_json(input: &str, rules: &dyn JsonRules) -> Option<String> {
    let mut walk = Rewrite {
        rules,
        src: input,
        at: 0,
        out: String::with_capacity(input.len()),
    };
    walk.value()?;
    walk.skip_ws();
    (walk.at == input.len()).then_some(walk.out)
}

/// O Formatado de um JSON já aceito por `serde_json`. Textos saem decodificados e escritos de novo pelo
/// serializador: `ç` vem como `ç`, e `\"`, `\n` e `\u0000` continuam escapados. Números, chaves
/// repetidas e ordem ficam como escritos.
pub fn readable_json(input: &str) -> Option<String> {
    rewrite_json(input, &Readable).map(|compact| reindent(&compact))
}

/// Valida um campo JSON após resolver as `{{variáveis}}` do ambiente ativo.
///
/// - Aponta variáveis ausentes pelo nome antes da análise sintática.
/// - Informa linha e coluna deixando explícito que se referem ao texto resolvido.
/// - Nunca inclui valores de variáveis na mensagem.
pub fn diagnose_json(
    label: &str,
    template: &str,
    variables: &HashMap<SharedString, SharedString>,
    environment_name: &str,
) -> Option<String> {
    if template.trim_matches(JSON_WHITESPACE).is_empty() {
        return None;
    }

    // Dado falso sem variável do usuário entra como o envio o geraria, com a regra de aspas do núcleo.
    let (resolved, missing) = match resolve_json_preview(template, |name| {
        variables
            .get_key_value(&SharedString::new(name))
            .map(|(key, value)| (key.as_str(), value.as_str()))
    }) {
        Ok(resolution) => resolution,
        Err(error) => return Some(format!("{label}: {error}")),
    };
    if !missing.is_empty() {
        let message = if missing.len() == 1 {
            format!(
                "{label}: variável não definida em \"{environment_name}\": {}",
                missing[0]
            )
        } else {
            format!(
                "{label}: variáveis não definidas em \"{environment_name}\": {}",
                missing.join(", ")
            )
        };
        return Some(message);
    }

    let err = serde_json::from_str::<serde_json::Value>(&resolved).err()?;
    let reason = describe_serde_error(&err);
    Some(format!(
        "{label} inválido: {reason} (linha {}, coluna {} no texto resolvido).",
        err.line(),
        err.column()
    ))
}

/// Variáveis sem valor no texto JSON, como `diagnose_json` as aponta, em `{{nome}}`. Quem chama
/// usa isso para tratar o caso de outro jeito, por exemplo quando um script pode defini-las.
pub fn missing_json_variables(
    template: &str,
    variables: &HashMap<SharedString, SharedString>,
) -> Vec<String> {
    if template.trim_matches(JSON_WHITESPACE).is_empty() {
        return Vec::new();
    }
    resolve_json_preview(template, |name| {
        variables
            .get_key_value(&SharedString::new(name))
            .map(|(key, value)| (key.as_str(), value.as_str()))
    })
    .map_or_else(
        |_| Vec::new(),
        |(_, missing)| missing.into_iter().map(|name| name.to_string()).collect(),
    )
}

fn describe_serde_error(err: &serde_json::Error) -> &'static str {
    if err.is_eof() {
        return "fim inesperado do JSON";
    }
    let raw = err.to_string();
    if raw.starts_with("key must be a string") {
        "a chave do objeto deve ser uma string entre aspas"
    } else if raw.starts_with("expected `:`") {
        "esperado `:` após a chave do objeto"
    } else if raw.starts_with("expected `,` or `}`") {
        "esperado `,` ou `}` no objeto"
    } else if raw.starts_with("expected `,` or `]`") {
        "esperado `,` ou `]` no array"
    } else if raw.starts_with("trailing comma") {
        "vírgula sobrando"
    } else if raw.starts_with("trailing characters") {
        "conteúdo extra após o fim do JSON"
    } else if raw.starts_with("expected value") {
        "esperado um valor JSON válido"
    } else if raw.starts_with("expected ident") {
        "literal inválido (use true, false ou null)"
    } else if raw.contains("escape") {
        "sequência de escape inválida na string"
    } else if raw.contains("control character") {
        "caractere de controle não escapado na string"
    } else if raw.contains("number") {
        "número JSON inválido"
    } else if raw.contains("lone leading surrogate") || raw.contains("unicode") {
        "código Unicode inválido na string"
    } else if raw.contains("recursion limit") {
        "limite de aninhamento excedido"
    } else {
        "erro de sintaxe JSON"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_variables_inside_and_outside_quotes_without_resolving() {
        let input = r#"{"id":{{id}},"nome":"{{nome}}","url":"{{baseUrl}}/contas/{{ id }}","tags":[{{tag_principal}},"{{tag_extra}}"]}"#;
        let formatted = format_json(input).unwrap();
        assert_eq!(
            formatted,
            concat!(
                "{\n",
                "    \"id\": {{id}},\n",
                "    \"nome\": \"{{nome}}\",\n",
                "    \"url\": \"{{baseUrl}}/contas/{{ id }}\",\n",
                "    \"tags\": [\n",
                "        {{tag_principal}},\n",
                "        \"{{tag_extra}}\"\n",
                "    ]\n",
                "}"
            )
        );
        assert_eq!(format_json("  {{payload}}  ").unwrap(), "{{payload}}");
    }

    #[test]
    fn accepts_variable_before_closing_braces_of_nested_objects() {
        assert_eq!(
            format_json(r#"{"a":{"b":{{x}}}}"#).unwrap(),
            "{\n    \"a\": {\n        \"b\": {{x}}\n    }\n}"
        );
    }

    #[test]
    fn preserves_key_order_and_repeated_keys() {
        let input = r#"{"z": 1, "a": 2, "z": 3, "a": {"segundo": true, "primeiro": false, "segundo": null}}"#;
        let formatted = format_json(input).unwrap();
        assert_eq!(
            formatted,
            concat!(
                "{\n",
                "    \"z\": 1,\n",
                "    \"a\": 2,\n",
                "    \"z\": 3,\n",
                "    \"a\": {\n",
                "        \"segundo\": true,\n",
                "        \"primeiro\": false,\n",
                "        \"segundo\": null\n",
                "    }\n",
                "}"
            )
        );
    }

    #[test]
    fn preserves_large_numbers_and_exact_numeric_lexemes() {
        let input = r#"{"inteiro_enorme":999999999999999999999999999999999999999999,"zero_negativo":-0,"decimal_exato":12.3400,"cientifico":1.50E+30,"pequeno":2e-12}"#;
        let formatted = format_json(input).unwrap();
        assert_eq!(
            formatted,
            concat!(
                "{\n",
                "    \"inteiro_enorme\": 999999999999999999999999999999999999999999,\n",
                "    \"zero_negativo\": -0,\n",
                "    \"decimal_exato\": 12.3400,\n",
                "    \"cientifico\": 1.50E+30,\n",
                "    \"pequeno\": 2e-12\n",
                "}"
            )
        );
    }

    #[test]
    fn preserves_numbers_outside_the_f64_range() {
        let huge = "9".repeat(400);
        let exponent = "9".repeat(30);
        for number in [
            "1e999",
            "-1e999",
            "1.5E+999",
            huge.as_str(),
            &format!("-{huge}.5e+7"),
            &format!("1e{exponent}"),
        ] {
            assert_eq!(format_json(number).unwrap(), number);
            assert_eq!(
                format_json(&format!("{{\"a\":{number},\n\"b\":[{number}]}}")).unwrap(),
                format!("{{\n    \"a\": {number},\n    \"b\": [\n        {number}\n    ]\n}}")
            );
        }
        // Uma variável de nome longo também gera uma máscara fora do intervalo
        let variable = format!("{{{{{}}}}}", "v".repeat(400));
        assert_eq!(format_json(&variable).unwrap(), variable);
    }

    #[test]
    fn still_rejects_errors_around_numbers_outside_the_f64_range() {
        for sample in [
            r#"{"a":1e999,}"#,
            r#"[1e999.5]"#,
            r#"[1e999e5]"#,
            r#"[1e999-1]"#,
            r#"[01e999]"#,
            r#"[1e999 2]"#,
        ] {
            format_json(sample).expect_err(sample);
        }
    }

    #[test]
    fn reports_error_column_in_characters() {
        for (sample, line, column) in [
            (r#"{"á": "ção" x}"#, 1, 13),
            (r#"{"a": {{número}} x}"#, 1, 18),
            ("{\n  \"é\": 1e999 x}", 2, 14),
            (r#"{"é": {{}}}"#, 1, 7),
        ] {
            let err = format_json(sample).expect_err(sample);
            assert_eq!((err.line, err.column), (line, column), "{sample}: {err}");
        }
    }

    #[test]
    fn preserves_escapes_verbatim() {
        let input = r#"{"texto":"linha 1\n\"{{nome}}\" \/ \\\t\u00e9\u00E9 \uD83D\uDE00"}"#;
        let formatted = format_json(input).unwrap();
        assert_eq!(
            formatted,
            "{\n    \"texto\": \"linha 1\\n\\\"{{nome}}\\\" \\/ \\\\\\t\\u00e9\\u00E9 \\uD83D\\uDE00\"\n}"
        );
    }

    #[test]
    fn readable_decodes_text_and_keeps_numbers_keys_and_order() {
        let input = r#"{"acento\u00e7":"\u00e7 \ud83d\ude00 \/","aspas":"\"","linha":"a\nb","nul":"\u0000","z":123456789012345678901234567890,"a":1E5,"z":[true]}"#;
        assert_eq!(
            readable_json(input).unwrap(),
            "{\n    \"acentoç\": \"ç 😀 /\",\n    \"aspas\": \"\\\"\",\n    \"linha\": \"a\\nb\",\n    \"nul\": \"\\u0000\",\n    \"z\": 123456789012345678901234567890,\n    \"a\": 1E5,\n    \"z\": [\n        true\n    ]\n}"
        );
        // Texto que é só uma string, e um JSON que não é objeto.
        assert_eq!(readable_json(r#""\u00e7""#).unwrap(), "\"ç\"");
        assert_eq!(readable_json("[\"\\u00e7\"]").unwrap(), "[\n    \"ç\"\n]");
        assert_eq!(readable_json("{}").unwrap(), "{}");
    }

    #[test]
    fn handles_empty_inputs_and_empty_containers() {
        assert_eq!(format_json("").unwrap(), "");
        assert_eq!(format_json("   \n\t  ").unwrap(), "");
        assert_eq!(format_json("{   \n  }").unwrap(), "{}");
        assert_eq!(format_json("[ \n\t ]").unwrap(), "[]");
        assert_eq!(
            format_json(r#"{"vazio_obj":{  },"vazio_arr":[  ]}"#).unwrap(),
            "{\n    \"vazio_obj\": {},\n    \"vazio_arr\": []\n}"
        );
    }

    #[test]
    fn formatting_is_idempotent() {
        let samples = [
            "",
            "{}",
            "[]",
            r#"{"id":{{id}},"nome":"{{nome}}","valores":[1,9007199254740993,{"x":"a\nb"}]}"#,
            r#"{"rep":1,"rep":2,"aninhado":[{"k":"\/"}]}"#,
        ];
        for sample in samples {
            let once = format_json(sample).unwrap();
            let twice = format_json(&once).unwrap();
            assert_eq!(once, twice, "idempotência falhou para: {sample}");
            assert_eq!(
                apply_format(&once).unwrap(),
                None,
                "texto já formatado não deve marcar alteração: {sample}"
            );
        }
        assert_eq!(
            apply_format(r#"{"a":1}"#).unwrap(),
            Some("{\n    \"a\": 1\n}".to_owned())
        );
    }

    #[test]
    fn formats_valid_pasted_json_only_into_an_empty_or_fully_selected_body() {
        let compact = r#"{"nome":{{faker.nome}},"idade":42,"ok":true}"#;
        let formatted = format_pasted_json("", 0..0, compact).unwrap();
        assert_eq!(
            formatted,
            "{\n    \"nome\": {{faker.nome}},\n    \"idade\": 42,\n    \"ok\": true\n}"
        );
        assert_eq!(
            format_pasted_json("{\"antigo\":1}", 0.."{\"antigo\":1}".len(), compact),
            Some(formatted.clone())
        );

        // Só mexe com o campo vazio ou com tudo selecionado.
        assert_eq!(format_pasted_json("{}", 0..0, r#"{"a":1}"#), None);
        assert_eq!(format_pasted_json("{}", 0..1, r#"{"a":1}"#), None);
        // Texto inválido, vazio ou com variável malformada fica como foi colado.
        assert_eq!(format_pasted_json("", 0..0, r#"{"a":}"#), None);
        assert_eq!(format_pasted_json("", 0..0, "   \n"), None);
        assert_eq!(format_pasted_json("", 0..0, r#"{"a":{{}}"#), None);
        assert_eq!(format_pasted_json("", 0..0, r#"{"a":{{x}}{{y}}}"#), None);
        // Já formatado não precisa trocar.
        assert_eq!(format_pasted_json("", 0..0, &formatted), None);
    }

    #[test]
    fn leaves_pasted_json_unformatted_above_256_kib() {
        let json_of_len = |len: usize| {
            let prefix = "{\"a\":\"";
            let suffix = "\"}";
            format!(
                "{prefix}{}{suffix}",
                "x".repeat(len - prefix.len() - suffix.len())
            )
        };
        let at_limit = json_of_len(MAX_PASTED_FORMAT_BYTES);
        let formatted = format_pasted_json("", 0..0, &at_limit).unwrap();
        assert!(formatted.starts_with("{\n    \"a\": \""));
        assert!(formatted.len() > at_limit.len());

        let above_limit = json_of_len(MAX_PASTED_FORMAT_BYTES + 1);
        assert_eq!(format_pasted_json("", 0..0, &above_limit), None);
        assert_eq!(format_pasted_json("", 0..0, &format!("{at_limit} ")), None);
    }

    #[test]
    fn rejects_invalid_json_without_altering_and_explains_reason() {
        let invalid_cases = [
            r#"{"a": 1,}"#,
            r#"[1, 2,]"#,
            r#"{"a": [1, 2}"#,
            r#"{"a" 1}"#,
            r#"{chave: 1}"#,
            r#"{"a": "sem fechar}"#,
            r#"{"a": "\x"}"#,
            r#"{"a": "\u12G4"}"#,
            "{\"a\": \"quebra\ncrua\"}",
            r#"{"a": 01}"#,
            r#"{"a": 1.}"#,
            r#"{"a": 1e}"#,
            r#"{"a": tru}"#,
            r#"{"a": {{id}"#,
            r#"{"a": {{   }}}"#,
            r#"{"a": 1} {"b": 2}"#,
        ];
        for sample in invalid_cases {
            let err = format_json(sample).expect_err(sample);
            assert!(!err.reason.is_empty(), "sem motivo para {sample}");
            assert!(err.line >= 1 && err.column >= 1);
            assert!(err.to_string().contains("linha"));
        }
    }

    #[test]
    fn rejects_glued_variables_and_glued_value_variable() {
        // variáveis coladas entre si ou coladas em outro valor não formam JSON válido
        for sample in [
            r#"{"a": {{a}}{{b}}}"#,
            r#"{"a": 1{{a}}}"#,
            r#"{"a": {{a}}1}"#,
            r#"{"a": true{{a}}}"#,
            r#"{"a": {{a}}false}"#,
            r#"{"a": "x"{{a}}}"#,
            r#"{"a": {{a}}"x"}"#,
            r#"[{{a}}{{b}}]"#,
        ] {
            let err = format_json(sample).expect_err(sample);
            assert!(
                err.line >= 1 && err.column >= 1,
                "sem posição para {sample}: {err}"
            );
        }
    }

    #[test]
    fn lista_as_variaveis_sem_valor_dentro_e_fora_de_aspas() {
        let vars = HashMap::from([("id".into(), "42".into())]);
        assert_eq!(
            missing_json_variables(r#"{"a": "{{nome}}", "b": {{limite}}, "c": {{id}}}"#, &vars),
            ["{{nome}}", "{{limite}}"]
        );
        // Com a variável definida, ou texto vazio, não há nada faltando.
        assert!(missing_json_variables(r#"{"c": {{id}}}"#, &vars).is_empty());
        assert!(missing_json_variables("   ", &vars).is_empty());
    }

    #[test]
    fn diagnoses_missing_variables_by_name_inside_and_outside_quotes() {
        let mut vars = HashMap::new();
        vars.insert("id".into(), "42".into());

        // Variável ausente dentro de aspas não passa despercebida
        let missing_quoted = diagnose_json(
            "JSON",
            r#"{"id": {{id}}, "nome": "{{nome_cliente}}"}"#,
            &vars,
            "Local",
        )
        .unwrap();
        assert!(
            missing_quoted.contains("{{nome_cliente}}"),
            "{missing_quoted}"
        );
        assert!(missing_quoted.contains("\"Local\""), "{missing_quoted}");
        assert!(
            !missing_quoted.contains("JSON inválido"),
            "{missing_quoted}"
        );

        // Variável ausente fora de aspas aponta o nome da variável em vez de erro genérico de JSON
        let missing_unquoted = diagnose_json(
            "JSON das variáveis",
            r#"{"limite": {{limite_maximo}}, "extra": "{{token_extra}}"}"#,
            &vars,
            "Produção",
        )
        .unwrap();
        assert!(
            missing_unquoted.contains("{{limite_maximo}}"),
            "{missing_unquoted}"
        );
        assert!(
            missing_unquoted.contains("{{token_extra}}"),
            "{missing_unquoted}"
        );
        assert!(
            !missing_unquoted.contains("JSON das variáveis inválido"),
            "{missing_unquoted}"
        );
    }

    #[test]
    fn diagnoses_resolved_json_line_and_column_without_leaking_secrets() {
        let mut vars = HashMap::new();
        let secret = SharedString::from("segredo-super-confidencial-987");
        vars.insert("cabecalho".into(), "\"ok\": true,\n  \"quebra\": 1".into());
        // Sem aspas em volta da variável secreta, o texto resolvido fica inválido na linha 3
        vars.insert("token".into(), secret.clone());

        let template = "{\n  {{cabecalho}},\n  \"credencial\": {{token}}\n}";
        let diagnostic = diagnose_json("JSON", template, &vars, "Local").unwrap();

        assert!(diagnostic.contains("linha 4"), "{diagnostic}");
        assert!(diagnostic.contains("coluna 17"), "{diagnostic}");
        assert!(diagnostic.contains("texto resolvido"), "{diagnostic}");
        assert!(
            !diagnostic.contains("segredo-super-confidencial-987"),
            "vazou valor secreto: {diagnostic}"
        );

        // Um segredo igual a um trecho da posição não pode mutilar a mensagem
        vars.insert("token".into(), "2".into());
        assert_eq!(
            diagnose_json("JSON", "{\n  \"a\": {{token}} x\n}", &vars, "Local").unwrap(),
            "JSON inválido: esperado `,` ou `}` no objeto (linha 2, coluna 10 no texto resolvido)."
        );
    }

    #[test]
    fn treats_non_json_whitespace_as_content() {
        for sample in ["\u{a0}", " \u{a0}\n", "[\u{a0}]", "{\u{a0}}"] {
            format_json(sample).expect_err(sample);
            apply_format(sample).expect_err(sample);
            assert!(
                diagnose_json("JSON", sample, &HashMap::new(), "Local").is_some(),
                "{sample:?}"
            );
        }
    }

    #[test]
    fn quoted_braces_are_not_variables() {
        let vars = HashMap::new();
        assert!(diagnose_json("JSON", r#"["{{", "}}"]"#, &vars, "Local").is_none());
        format_json(r#"{"a": {{x"y}}}"#).expect_err("aspas no nome da variável");
    }

    #[test]
    fn valid_and_empty_templates_produce_no_diagnostic() {
        let mut vars = HashMap::new();
        vars.insert("id".into(), "42".into());
        vars.insert("nome".into(), "Ana".into());

        assert!(diagnose_json("JSON", "", &vars, "Local").is_none());
        assert!(diagnose_json("JSON", "   \n ", &vars, "Local").is_none());
        assert!(
            diagnose_json(
                "JSON",
                r#"{"id": {{id}}, "nome": "{{nome}}"}"#,
                &vars,
                "Local"
            )
            .is_none()
        );
    }

    #[test]
    fn fake_data_is_valid_json_with_and_without_quotes() {
        let vars = HashMap::new();
        for key in myhttp_core::FAKE_KEYS {
            let reference = format!("{{{{faker.{}}}}}", key.name);
            for template in [
                format!(r#"{{"valor": {reference}}}"#),
                format!(r#"{{"valor": "{reference}"}}"#),
            ] {
                assert!(
                    diagnose_json("JSON", &template, &vars, "Local").is_none(),
                    "{template}"
                );
            }
        }
    }

    #[test]
    fn variable_pointing_to_fake_data_is_resolved_with_the_send_rule() {
        let vars = HashMap::from([("x".into(), "{{faker.nome}}".into())]);
        assert!(diagnose_json("JSON", r#"{"n": {{x}}}"#, &vars, "Local").is_none());
        let vars = HashMap::from([("y".into(), "{{faker.inteiro}}".into())]);
        assert!(diagnose_json("JSON", r#"{"n": {{y}}, "s": "{{y}}"}"#, &vars, "Local").is_none());
    }

    #[test]
    fn user_variable_shadowing_fake_data_with_missing_reference_is_not_approved() {
        let vars = HashMap::from([("faker.nome".into(), "{{nao_existe}}".into())]);
        let diagnostic =
            diagnose_json("JSON", r#"{"nome": {{faker.nome}}}"#, &vars, "Local").unwrap();
        assert!(diagnostic.contains("variável não definida"), "{diagnostic}");
        assert!(diagnostic.contains("{{nao_existe}}"), "{diagnostic}");
        assert!(!diagnostic.contains("JSON inválido"), "{diagnostic}");
    }

    #[test]
    fn user_variable_named_like_fake_data_keeps_its_value() {
        let mut vars = HashMap::new();
        vars.insert("faker.nome".into(), "Maria Silva".into());
        // Valor cru sem aspas continua sendo erro, como qualquer variável do usuário.
        let raw = diagnose_json("JSON", r#"{"nome": {{faker.nome}}}"#, &vars, "Local").unwrap();
        assert!(raw.contains("JSON inválido"), "{raw}");
        assert!(diagnose_json("JSON", r#"{"nome": "{{faker.nome}}"}"#, &vars, "Local").is_none());

        // Com aspas no próprio valor, o texto cru sem aspas no template fica válido.
        vars.insert("faker.nome".into(), "\"Ana\"".into());
        assert!(diagnose_json("JSON", r#"{"nome": {{faker.nome}}}"#, &vars, "Local").is_none());
    }

    #[test]
    fn unknown_fake_key_is_still_reported_missing() {
        let diagnostic = diagnose_json(
            "JSON",
            r#"{"a": {{faker.inexistente}}}"#,
            &HashMap::new(),
            "Local",
        )
        .unwrap();
        assert!(diagnostic.contains("{{faker.inexistente}}"), "{diagnostic}");
        assert!(!diagnostic.contains("JSON inválido"), "{diagnostic}");
    }
}
