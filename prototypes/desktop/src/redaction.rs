//! Retrato já mascarado da requisição enviada. A janela guarda só este retrato, nunca a
//! requisição preparada nem as credenciais.

use std::fmt;

use http::header::{AUTHORIZATION, CONTENT_TYPE, PROXY_AUTHORIZATION};
use myhttp_core::PreparedRequest;
use serde_json::Value;
use url::Url;

use crate::{
    auth_response::{known_scheme, masker},
    json_format::format_json,
    store::{MASK, sensitive_name},
};

/// Quanto do corpo enviado é mostrado.
pub const MAX_SENT_BODY_BYTES: usize = 64 * 1024;

pub struct Redactor {
    matcher: Box<dyn Fn(&str) -> String + Send + Sync>,
    /// Variáveis secretas curtas demais para o filtro: o texto que as contém é todo omitido.
    short_secrets: Vec<String>,
    /// Credenciais curtas demais para o filtro, comparadas com o valor inteiro.
    short_credentials: Vec<String>,
    /// Em minúsculas, como o `url` deixa o domínio.
    host_secrets: Vec<String>,
}

impl Redactor {
    pub fn new(secrets: &[String], credentials: &[String]) -> Self {
        let short = |values: &[String]| {
            values
                .iter()
                .filter(|value| (1..4).contains(&value.trim().chars().count()))
                .cloned()
                .collect()
        };
        let mut all: Vec<String> = secrets.iter().chain(credentials).cloned().collect();
        // Um segredo que é uma URL chega dividido: o que vem depois do domínio também conta.
        let parts: Vec<String> = all
            .iter()
            .filter_map(|secret| Url::parse(secret).ok())
            .filter(Url::has_host)
            .flat_map(|url| {
                [
                    Some(url.path()).filter(|path| *path != "/"),
                    url.query(),
                    url.fragment(),
                ]
                .into_iter()
                .flatten()
                .map(str::to_owned)
                .collect::<Vec<_>>()
            })
            .collect();
        all.extend(parts);
        let long_credentials = credentials
            .iter()
            .filter(|value| value.trim().chars().count() >= 4);
        Self {
            matcher: Box::new(masker(&all)),
            short_secrets: short(secrets),
            short_credentials: short(credentials),
            host_secrets: secrets
                .iter()
                .chain(long_credentials)
                .map(|value| value.trim().to_lowercase())
                .filter(|value| !value.is_empty())
                .collect(),
        }
    }

    pub fn text(&self, value: &str) -> String {
        if self.short_credentials.iter().any(|short| short == value)
            || self
                .short_secrets
                .iter()
                .any(|short| value.contains(short.as_str()))
        {
            return MASK.to_owned();
        }
        (self.matcher)(value)
    }

    /// Valor de um campo com nome: o nome de credencial basta para ocultá-lo.
    fn named(&self, name: &str, value: &str) -> String {
        if sensitive_name(name) && !value.is_empty() {
            MASK.to_owned()
        } else {
            self.text(value)
        }
    }

    /// Pares `nome=valor` de uma query, fragmento ou corpo de formulário.
    fn pairs(&self, encoded: &str) -> String {
        // Antes de dividir e decodificar: um segredo pode conter `&`, `+` ou `%`.
        (self.matcher)(encoded)
            .split('&')
            .map(|pair| {
                let Some((name, value)) = url::form_urlencoded::parse(pair.as_bytes()).next()
                else {
                    return String::new();
                };
                let Some((raw_name, raw_value)) = pair.split_once('=') else {
                    return if self.text(&name) == name {
                        pair.to_owned()
                    } else {
                        MASK.to_owned()
                    };
                };
                let shown_name = if self.text(&name) == name {
                    raw_name
                } else {
                    MASK
                };
                let shown_value =
                    if self.named(&name, &value) == value && self.text(raw_value) == raw_value {
                        raw_value
                    } else {
                        MASK
                    };
                format!("{shown_name}={shown_value}")
            })
            .collect::<Vec<_>>()
            .join("&")
    }

    fn path(&self, path: &str) -> String {
        // O filtro vê o caminho inteiro, como foi escrito e decodificado; os segredos curtos,
        // cada segmento.
        let filtered = (self.matcher)(path);
        let decoded = percent_decode(&filtered);
        let whole = (self.matcher)(&decoded);
        let segments: Vec<String> = whole.split('/').map(|part| self.text(part)).collect();
        let shown = segments.join("/");
        if filtered == path && shown == decoded {
            path.to_owned()
        } else if shown.starts_with('/') {
            shown
        } else {
            // A máscara cobriu a barra inicial, que separa o domínio.
            format!("/{shown}")
        }
    }

    pub fn url(&self, url: &Url) -> String {
        let mut shown = format!("{}://", url.scheme());
        if !url.username().is_empty() || url.password().is_some() {
            shown.push_str(MASK);
            shown.push('@');
        }
        if let Some(host) = url.host_str() {
            let hidden = self.text(host) != host
                || self
                    .host_secrets
                    .iter()
                    .any(|secret| host.contains(secret.as_str()));
            shown.push_str(if hidden { MASK } else { host });
        }
        if let Some(port) = url.port() {
            shown.push_str(&format!(":{port}"));
        }
        shown.push_str(&self.path(url.path()));
        if let Some(query) = url.query() {
            shown.push('?');
            shown.push_str(&self.pairs(query));
        }
        if let Some(fragment) = url.fragment() {
            shown.push('#');
            shown.push_str(&self.pairs(fragment));
        }
        shown
    }

    fn body(&self, text: &str, form: bool) -> String {
        const OMITTED: &str = "Corpo JSON omitido: não foi possível mascará-lo com segurança.";
        if serde_json::from_str::<Value>(text).is_ok() {
            // O filtro vem antes da leitura, que mudaria a forma de um segredo com escapes ou
            // com um trecho de JSON.
            let masked = (self.matcher)(text);
            // `Value` ainda decide o que é JSON: recusa números fora de `f64`, que a cópia aceitaria.
            return serde_json::from_str::<Value>(&masked)
                .ok()
                .and_then(|_| self.json_text(&masked))
                .unwrap_or_else(|| OMITTED.to_owned());
        }
        if form {
            self.pairs(text)
        } else {
            self.text(text)
        }
    }

    /// O JSON já filtrado, reindentado. Números, chaves repetidas e a ordem saem como foram
    /// escritos, o que a leitura como `Value` não preserva.
    fn json_text(&self, masked: &str) -> Option<String> {
        let mut walk = Rewrite {
            redactor: self,
            src: masked,
            at: 0,
            out: String::with_capacity(masked.len()),
        };
        walk.value()?;
        walk.skip_ws();
        if walk.at != masked.len() {
            return None;
        }
        format_json(&walk.out).ok()
    }
}

/// Copia um JSON já filtrado, token a token, mascarando o que a máscara manda. Só roda depois de
/// `serde_json` aceitar o texto, então não confere a sintaxe de novo.
struct Rewrite<'a, 'r> {
    redactor: &'r Redactor,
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

    /// Lê a string na posição atual e devolve o texto decodificado.
    fn string(&mut self) -> Option<String> {
        self.skip_ws();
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
        serde_json::from_str(&self.src[start..self.at]).ok()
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
                let shown = self.redactor.text(&text);
                self.push_json_string(&shown)
            }
            _ => self.scalar(),
        }
    }

    /// Um número sai como foi escrito só se a máscara não o altera, nem na escrita nem na forma que
    /// `serde_json` lhe dá: um segredo `100000.0` também acha `1E5`.
    fn number_is_shown(&self, literal: &str) -> bool {
        let normal = serde_json::from_str::<Value>(literal).map(|value| value.to_string());
        self.redactor.text(literal) == literal
            && normal.is_ok_and(|normal| self.redactor.text(&normal) == normal)
    }

    fn scalar(&mut self) -> Option<()> {
        let literal = self.word()?;
        let shown = match literal {
            "null" => true,
            "true" | "false" => self.redactor.text(literal) == literal,
            _ => self.number_is_shown(literal),
        };
        if shown {
            self.out.push_str(literal);
            Some(())
        } else {
            self.push_json_string(MASK)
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
            let shown_key = self.redactor.text(&key);
            self.push_json_string(&shown_key)?;
            if !self.eat(b':') {
                return None;
            }
            self.out.push(':');
            self.skip_ws();
            let start = self.at;
            let mark = self.out.len();
            self.value()?;
            // Chave sensível esconde o valor inteiro, até um objeto aninhado. `null` e `""` não têm
            // o que esconder e continuam como estão.
            let raw = &self.src[start..self.at];
            if sensitive_name(&key) && raw != "null" && raw != "\"\"" {
                self.out.truncate(mark);
                self.push_json_string(MASK)?;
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

pub struct SentRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    /// Valor real dos cabeçalhos mascarados, alinhado com `headers`. Só fica em memória.
    unmasked_headers: Vec<Option<String>>,
    /// Ausente quando nada foi enviado no corpo.
    pub body: Option<String>,
    pub body_clipped: bool,
}

impl fmt::Debug for SentRequest {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let masked = self
            .unmasked_headers
            .iter()
            .filter(|value| value.is_some())
            .count();
        formatter
            .debug_struct("SentRequest")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("headers", &self.headers)
            .field("masked_headers", &masked)
            .field("body", &self.body)
            .field("body_clipped", &self.body_clipped)
            .finish()
    }
}

impl SentRequest {
    pub fn new(request: &PreparedRequest, redactor: &Redactor) -> Self {
        let mut unmasked_headers = Vec::with_capacity(request.headers.len());
        let headers = request
            .headers
            .iter()
            .map(|(name, value)| {
                let text = String::from_utf8_lossy(value.as_bytes()).into_owned();
                let authorization = *name == AUTHORIZATION || *name == PROXY_AUTHORIZATION;
                let mut hidden = false;
                let shown = if text.is_empty() {
                    String::new()
                } else if value.is_sensitive() || sensitive_name(name.as_str()) {
                    hidden = true;
                    match text
                        .split_once(' ')
                        .and_then(|(scheme, _)| known_scheme(scheme).filter(|_| authorization))
                    {
                        Some(scheme) => format!("{scheme} {MASK}"),
                        None => MASK.to_owned(),
                    }
                } else {
                    let shown = redactor.text(&text);
                    hidden = shown != text;
                    shown
                };
                unmasked_headers.push(hidden.then_some(text));
                (name.as_str().to_owned(), shown)
            })
            .collect();
        let form = request.headers.iter().any(|(name, value)| {
            *name == CONTENT_TYPE
                && value
                    .as_bytes()
                    .to_ascii_lowercase()
                    .starts_with(b"application/x-www-form-urlencoded")
        });
        let mut body = request.body.as_deref().map(|bytes| {
            let Ok(text) = std::str::from_utf8(bytes) else {
                return format!("Corpo binário de {} bytes.", bytes.len());
            };
            // A máscara vem antes do corte: um segredo na borda não sobra pela metade.
            redactor.body(text, form)
        });
        let mut body_clipped = false;
        if let Some(body) = &mut body
            && body.len() > MAX_SENT_BODY_BYTES
        {
            body.truncate(body.floor_char_boundary(MAX_SENT_BODY_BYTES));
            body_clipped = true;
        }
        Self {
            method: request.method.as_str().to_owned(),
            url: redactor.url(&request.url),
            headers,
            unmasked_headers,
            body,
            body_clipped,
        }
    }

    /// Valor enviado de um cabeçalho que a resposta mostra mascarado.
    pub fn revealable_header(&self, index: usize) -> Option<&str> {
        self.unmasked_headers
            .get(index)
            .and_then(|value| value.as_deref())
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let escaped = (bytes[index] == b'%')
            .then(|| text.get(index + 1..index + 3))
            .flatten()
            .and_then(|hex| u8::from_str_radix(hex, 16).ok());
        match escaped {
            Some(byte) => {
                decoded.push(byte);
                index += 3;
            }
            None => {
                decoded.push(bytes[index]);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::{HeaderName, HeaderValue};

    fn request(url: &str, headers: &[(&str, &str)], body: Option<&str>) -> PreparedRequest {
        PreparedRequest {
            method: http::Method::POST,
            url: url.parse().unwrap(),
            headers: headers
                .iter()
                .map(|(name, value)| {
                    (
                        HeaderName::from_bytes(name.as_bytes()).unwrap(),
                        HeaderValue::from_str(value).unwrap(),
                    )
                })
                .collect(),
            body: body.map(|body| body.as_bytes().to_vec()),
        }
    }

    fn owned(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn secrets_leave_the_url_headers_and_json_body() {
        let redactor = Redactor::new(&owned(&["valor/muito secreto"]), &[]);
        let sent = SentRequest::new(
            &request(
                "http://ana:senha123@localhost:8080/a/valor%2Fmuito%20secreto?token=abc&x=1#access_token=zz",
                &[
                    ("authorization", "Bearer abcdef"),
                    ("cookie", "s=1"),
                    ("x-echo", "valor/muito secreto"),
                    ("accept", "application/json"),
                ],
                Some(r#"{"password":"literal","nota":"valor/muito secreto","n":2}"#),
            ),
            &redactor,
        );
        assert_eq!(
            sent.url,
            "http://••••@localhost:8080/a/••••?token=••••&x=1#access_token=••••"
        );
        assert_eq!(
            sent.headers,
            [
                ("authorization".to_owned(), "Bearer ••••".to_owned()),
                ("cookie".to_owned(), MASK.to_owned()),
                ("x-echo".to_owned(), MASK.to_owned()),
                ("accept".to_owned(), "application/json".to_owned()),
            ]
        );
        // O valor real fica só para revelar na tela; o Debug continua mascarado.
        assert_eq!(sent.revealable_header(0), Some("Bearer abcdef"));
        assert_eq!(sent.revealable_header(1), Some("s=1"));
        assert_eq!(sent.revealable_header(2), Some("valor/muito secreto"));
        assert_eq!(sent.revealable_header(3), None);
        let debug = format!("{sent:?}");
        for secret in ["abcdef", "s=1", "valor/muito secreto"] {
            assert!(!debug.contains(secret), "{secret}: {debug}");
        }
        let raw = sent.body.as_deref().unwrap();
        assert!(raw.contains("\n    \""), "{raw}");
        assert!(!raw.contains("\n  \""), "{raw}");
        let body: Value = serde_json::from_str(raw).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"password": MASK, "nota": MASK, "n": 2})
        );
    }

    #[test]
    fn short_credentials_hide_whole_values_without_hiding_unrelated_text() {
        let redactor = Redactor::new(&[], &owned(&["k9"]));
        let sent = SentRequest::new(
            &request(
                "http://localhost/k9/ok9?chave=k9&outra=ok9",
                &[("content-type", "application/x-www-form-urlencoded")],
                Some("chave=k9&nome=Ana"),
            ),
            &redactor,
        );
        assert_eq!(sent.url, "http://localhost/••••/ok9?chave=••••&outra=ok9");
        assert_eq!(sent.body.as_deref(), Some("chave=••••&nome=Ana"));

        // O domínio chega em minúsculas.
        let redactor = Redactor::new(&owned(&["InquilinoX"]), &[]);
        let url = "http://InquilinoX.exemplo.test/".parse().unwrap();
        assert_eq!(redactor.url(&url), "http://••••/");

        // Uma variável secreta curta esconde o texto que a contém.
        let redactor = Redactor::new(&owned(&["k9"]), &[]);
        assert_eq!(redactor.text("pin=k9;"), MASK);
        assert_eq!(redactor.text("outro"), "outro");
    }

    #[test]
    fn secrets_are_found_before_the_url_is_split_or_decoded() {
        for (secret, url, shown) in [
            (
                "ab+cd/ef==",
                "http://localhost/?k=ab+cd/ef==",
                "http://localhost/?k=••••",
            ),
            (
                "abc%2Fdef",
                "http://localhost/p/abc%2Fdef?k=abc%2Fdef",
                "http://localhost/p/••••?k=••••",
            ),
            (
                "sv=1&sig=abc",
                "http://localhost/?sv=1&sig=abc",
                "http://localhost/?••••",
            ),
            (
                "https://hooks.exemplo.test/services/T0/XYZ",
                "https://hooks.exemplo.test/services/T0/XYZ",
                "https://hooks.exemplo.test/••••",
            ),
        ] {
            let redactor = Redactor::new(&owned(&[secret]), &[]);
            assert_eq!(redactor.url(&url.parse().unwrap()), shown, "{secret}");
        }
    }

    #[test]
    fn secrets_are_found_in_json_as_it_was_sent() {
        let sent = |secret: &str, body: &str| {
            SentRequest::new(
                &request("http://localhost/", &[], Some(body)),
                &Redactor::new(&owned(&[secret]), &[]),
            )
            .body
            .unwrap()
        };
        let escaped = sent(r"linha\nsigilosa", r#"{"a":"linha\nsigilosa"}"#);
        assert!(!escaped.contains("sigilosa"), "{escaped}");

        let fragment = r#""usuario":"ana","chave":"xyz""#;
        let body = sent(fragment, &format!("{{{fragment}}}"));
        assert!(!body.contains("ana") && !body.contains("xyz"), "{body}");

        // Um número secreto deixa o texto ilegível como JSON: nada do corpo é mostrado.
        let body = sent("98765", r#"{"pin":98765,"password":"literal"}"#);
        assert!(
            !body.contains("98765") && !body.contains("literal"),
            "{body}"
        );

        let form = SentRequest::new(
            &request(
                "http://localhost/",
                &[("content-type", "Application/X-WWW-Form-Urlencoded")],
                Some("senha=literal"),
            ),
            &Redactor::new(&[], &[]),
        );
        assert_eq!(form.body.as_deref(), Some("senha=••••"));
    }

    #[test]
    fn graphql_query_secrets_are_masked_even_when_escaped() {
        // Aspas e quebra de linha são escapadas dentro do envelope JSON da consulta.
        let secret = "senha\"com aspas\ne quebra";
        let body = serde_json::json!({
            "query": format!("{{ login(senha: \"{secret}\") {{ id }} }}"),
            "variables": {},
        })
        .to_string();
        let sent = SentRequest::new(
            &request("http://localhost/graphql", &[], Some(&body)),
            &Redactor::new(&owned(&[secret]), &[]),
        );
        let shown = sent.body.unwrap();
        assert!(
            !shown.contains("aspas") && !shown.contains("quebra"),
            "{shown}"
        );
        assert!(shown.contains(MASK), "{shown}");
    }

    #[test]
    fn the_body_is_masked_before_it_is_cut() {
        let secret = "segredo-na-borda";
        let text = format!("{}{secret}fim", "a".repeat(MAX_SENT_BODY_BYTES - 6));
        let sent = SentRequest::new(
            &request("http://localhost/", &[], Some(&text)),
            &Redactor::new(&owned(&[secret]), &[]),
        );
        let body = sent.body.unwrap();
        assert!(sent.body_clipped);
        assert!(body.len() <= MAX_SENT_BODY_BYTES);
        assert!(!body.contains("seg"));

        let sent = SentRequest::new(
            &request("http://localhost/", &[], None),
            &Redactor::new(&[], &[]),
        );
        assert_eq!(sent.body, None);
        assert_eq!(sent.url, "http://localhost/");
    }

    fn sent_body(text: &str, redactor: &Redactor) -> String {
        SentRequest::new(&request("http://localhost/", &[], Some(text)), redactor)
            .body
            .unwrap()
    }

    #[test]
    fn sent_json_keeps_numbers_keys_and_order_as_written() {
        let body = sent_body(
            r#"{"z":123456789012345678901234567890,"a":1E5,"z":[-0.50]}"#,
            &Redactor::new(&[], &[]),
        );
        assert_eq!(
            body,
            "{\n    \"z\": 123456789012345678901234567890,\n    \"a\": 1E5,\n    \"z\": [\n        -0.50\n    ]\n}"
        );
    }

    #[test]
    fn sensitive_keys_hide_every_repeat_and_nested_values() {
        let body = sent_body(
            r#"{"password":"a","password":"b","token":{"x":[1,2]},"vazio":"","nulo":null}"#,
            &Redactor::new(&[], &[]),
        );
        assert_eq!(
            body,
            "{\n    \"password\": \"••••\",\n    \"password\": \"••••\",\n    \"token\": \"••••\",\n    \"vazio\": \"\",\n    \"nulo\": null\n}"
        );
    }

    #[test]
    fn secret_found_only_in_the_normalized_form_of_a_number_hides_it() {
        // `1E5` não contém o segredo, mas `serde_json` o lê como `100000.0`.
        let body = sent_body(
            r#"{"taxa":1E5,"outra":2}"#,
            &Redactor::new(&owned(&["100000.0"]), &[]),
        );
        assert_eq!(body, "{\n    \"taxa\": \"••••\",\n    \"outra\": 2\n}");
    }
}
