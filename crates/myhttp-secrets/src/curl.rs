//! Cópia de uma requisição como comando cURL para shell POSIX, sempre com credenciais mascaradas.

use std::fmt::{self, Write as _};

use myhttp_core::{
    AuthType, BodyType, Request, decode_form_component, encode_form_component, is_header_name,
    without_variables,
};
use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use thiserror::Error;

use crate::redaction::{Redactor, is_sensitive_variable_name};
use crate::reference::SECRET_REF_PREFIX;

const REDACTED: &str = "[REDACTED]";
const FORM_TYPE: &str = "application/x-www-form-urlencoded";
const MAX_JSON_DEPTH: usize = 128;

#[derive(Clone, PartialEq, Eq)]
pub struct CurlCopy {
    pub command: String,
    /// Algum valor foi substituído por `[REDACTED]`.
    pub masked: bool,
    /// A requisição herda a autenticação, que não faz parte do comando.
    pub inherited_auth: bool,
    /// O corpo foi mantido sem que fosse possível procurar campos sensíveis nele.
    pub unverified_body: bool,
    /// Trechos da requisição que não puderam entrar no comando, sem os valores.
    pub notes: Vec<String>,
}

impl fmt::Debug for CurlCopy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Um corpo não verificado pode conter credenciais.
        formatter
            .debug_struct("CurlCopy")
            .field("masked", &self.masked)
            .field("inherited_auth", &self.inherited_auth)
            .field("unverified_body", &self.unverified_body)
            .field("notes", &self.notes)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CurlCopyError {
    #[error("Use uma URL HTTP ou HTTPS válida para copiar como cURL.")]
    Url,
    #[error("Método HTTP inválido.")]
    Method,
    #[error("Selecione Nenhum no corpo para copiar uma requisição HEAD.")]
    HeadBody,
    #[error("A autenticação tem um valor que não pode ser enviado em um cabeçalho.")]
    Header,
    #[error("Informe um nome válido para a API key.")]
    ApiKey,
    #[error("A requisição contém um caractere nulo, que não cabe em um comando.")]
    Nul,
}

/// Gera o comando sem resolver `{{variaveis}}` e sem expor credenciais em texto claro.
pub fn copy_as_curl(request: &Request) -> Result<CurlCopy, CurlCopyError> {
    let method = request.method.trim().to_ascii_uppercase();
    if method.contains('{') || !is_header_name(&method) {
        return Err(CurlCopyError::Method);
    }
    if method == "HEAD" && (request.body_type != BodyType::None || request.upload.is_some()) {
        return Err(CurlCopyError::HeadBody);
    }
    let url = request.url.trim();
    check_url(url)?;

    let mut masker = Masker {
        api_key: matches!(request.auth_type, AuthType::ApiHeader | AuthType::ApiQuery)
            .then(|| request.auth_name.trim().to_owned()),
        redactions: 0,
    };
    let mut notes = Vec::new();

    let replaced_header = match request.auth_type {
        AuthType::Bearer | AuthType::Basic => Some("authorization"),
        AuthType::ApiHeader => {
            if !is_header_name(&request.auth_name) {
                return Err(CurlCopyError::ApiKey);
            }
            Some(request.auth_name.as_str())
        }
        AuthType::None | AuthType::Inherit | AuthType::ApiQuery => None,
    };
    let api_query = if request.auth_type == AuthType::ApiQuery {
        if request.auth_name.is_empty() {
            return Err(CurlCopyError::ApiKey);
        }
        Some(request.auth_name.as_str())
    } else {
        None
    };

    let mut headers = Vec::new();
    for (index, line) in request.headers.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let Some((name, value)) = line
            .split_once(':')
            .map(|(name, value)| (name.trim(), value.trim_start()))
            .filter(|(name, value)| is_header_name(name) && !value.contains('\r'))
        else {
            notes.push(format!(
                "A linha {} dos cabeçalhos é inválida e foi omitida.",
                index + 1
            ));
            continue;
        };
        if replaced_header.is_some_and(|replaced| name.eq_ignore_ascii_case(replaced)) {
            continue;
        }
        headers.push((name.to_owned(), masker.header(name, value)));
    }

    let mut user = None;
    match request.auth_type {
        AuthType::Bearer => {
            check_header_value(&request.auth_value)?;
            let token = masker.secret(&request.auth_value);
            headers.push(("Authorization".into(), format!("Bearer {token}")));
        }
        AuthType::Basic => {
            let name = masker.secret(&request.auth_name);
            let password = masker.secret(&request.auth_value);
            user = Some(format!("{name}:{password}"));
        }
        AuthType::ApiHeader => {
            check_header_value(&request.auth_value)?;
            let value = masker.secret(&request.auth_value);
            headers.push((request.auth_name.clone(), value));
        }
        AuthType::None | AuthType::Inherit | AuthType::ApiQuery => {}
    }

    let content_type = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.clone());
    let mut unverified_body = false;
    let body = match request.body_type {
        BodyType::None => None,
        BodyType::Form => Some(masker.form_lines(&request.body, &mut notes)),
        BodyType::Json | BodyType::Text => {
            let default = if request.body_type == BodyType::Json {
                "application/json"
            } else {
                "text/plain; charset=utf-8"
            };
            let declared = content_type.as_deref().unwrap_or(default);
            let (body, verified) = masker.body(&request.body, declared);
            unverified_body = !verified;
            if content_type.is_none() {
                headers.push(("Content-Type".into(), default.into()));
            }
            Some(body)
        }
    };
    if request.upload.is_some() {
        notes.push(
            "O campo upload (arquivo ou multipart) não é suportado no comando cURL e foi omitido."
                .into(),
        );
    }

    let mut address = masker.url(url, api_query);
    address = masker.scrub(&address);

    let mut arguments: Vec<(&str, String)> = vec![("--url", address)];
    if method == "HEAD" {
        arguments.push(("-I", String::new()));
    } else if method != if body.is_some() { "POST" } else { "GET" } {
        arguments.push(("-X", method));
    }
    for (name, value) in headers {
        let header = if value.is_empty() {
            // `Nome:` removeria o cabeçalho; `Nome;` o envia vazio.
            format!("{name};")
        } else {
            format!("{name}: {value}")
        };
        arguments.push(("-H", header));
    }
    if let Some(user) = user {
        arguments.push(("-u", user));
    }
    for (index, line) in request.params.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let Some((name, value)) = line
            .split_once('=')
            .map(|(name, value)| (name.trim(), value))
            .filter(|(name, _)| !name.is_empty())
        else {
            notes.push(format!(
                "A linha {} dos parâmetros é inválida e foi omitida.",
                index + 1
            ));
            continue;
        };
        if api_query == Some(name) {
            continue;
        }
        let value = masker.field(name, value);
        arguments.push((
            "--url-query",
            format!("{}={value}", encode_form_component(name)),
        ));
    }
    if let Some(name) = api_query {
        let value = masker.secret(&request.auth_value);
        arguments.push((
            "--url-query",
            format!("{}={value}", encode_form_component(name)),
        ));
    }
    if let Some(body) = body {
        arguments.push(("--data-raw", body));
    }

    let mut command = String::from("curl");
    if arguments[0].1.contains(['[', ']', '{', '}']) {
        // Sem isto, o cURL expandiria chaves e colchetes da URL.
        command.push_str(" --globoff");
    }
    for (flag, value) in arguments {
        if flag == "-I" {
            command.push_str(" \\\n  -I");
            continue;
        }
        let value = masker.scrub(&value);
        if value.contains('\0') {
            return Err(CurlCopyError::Nul);
        }
        let _ = write!(command, " \\\n  {flag} {}", quote(&value));
    }

    Ok(CurlCopy {
        command,
        masked: masker.redactions > 0,
        inherited_auth: request.auth_type == AuthType::Inherit,
        unverified_body,
        notes,
    })
}

/// Recusa o que faria o cURL ler um arquivo ou usar outro protocolo.
fn check_url(url: &str) -> Result<(), CurlCopyError> {
    let literal = without_variables(url);
    if literal.contains('\0') {
        return Err(CurlCopyError::Nul);
    }
    let valid_scheme = url.starts_with("{{")
        || url.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https")
        });
    if !valid_scheme || literal.chars().any(|ch| ch.is_control() || ch == ' ') {
        return Err(CurlCopyError::Url);
    }
    Ok(())
}

fn check_header_value(value: &str) -> Result<(), CurlCopyError> {
    if value.contains(['\r', '\n']) {
        return Err(CurlCopyError::Header);
    }
    Ok(())
}

/// Aspas simples não permitem nenhuma expansão. Caracteres de controle usam `$'...'`,
/// porque o terminal poderia interpretá-los durante a colagem.
fn quote(value: &str) -> String {
    if !value
        .chars()
        .any(|ch| ch.is_control() && !matches!(ch, '\n' | '\t'))
    {
        return format!("'{}'", value.replace('\'', r"'\''"));
    }
    let mut output = String::from("$'");
    for ch in value.chars() {
        match ch {
            '\\' => output.push_str(r"\\"),
            '\'' => output.push_str(r"\'"),
            '\n' => output.push_str(r"\n"),
            '\t' => output.push_str(r"\t"),
            ch if ch.is_control() => {
                for byte in ch.encode_utf8(&mut [0; 4]).bytes() {
                    let _ = write!(output, "\\{byte:03o}");
                }
            }
            ch => output.push(ch),
        }
    }
    output.push('\'');
    output
}

/// Há algo além de variáveis, ou uma referência a um segredo.
fn is_literal(value: &str) -> bool {
    value.contains(SECRET_REF_PREFIX) || !without_variables(value).trim().is_empty()
}

struct Masker {
    api_key: Option<String>,
    redactions: usize,
}

impl Masker {
    fn redacted(&mut self) -> String {
        self.redactions += 1;
        REDACTED.into()
    }

    /// Mascara um valor sabidamente sensível, mantendo o que só cita variáveis.
    fn secret(&mut self, value: &str) -> String {
        if is_literal(value) {
            self.redacted()
        } else {
            value.into()
        }
    }

    fn is_sensitive(&self, name: &str) -> bool {
        let name = name.trim();
        let probe = [(name.to_owned(), "x".to_owned())];
        is_sensitive_variable_name(name)
            || is_sensitive_variable_name(&snake_case(name))
            // O redator altera o valor somente nos cabeçalhos que considera sensíveis.
            || Redactor::default().redact_headers(&probe)[0].1 != "x"
            // Nomes curtos demais para procurar como parte de outro (`design`, `monkey`).
            || ["sig", "signature", "key", "pwd", "x-amz-signature"]
                .iter()
                .any(|exact| name.eq_ignore_ascii_case(exact))
            || self
                .api_key
                .as_deref()
                .is_some_and(|key| name.eq_ignore_ascii_case(key))
    }

    fn field(&mut self, name: &str, value: &str) -> String {
        if value.contains(SECRET_REF_PREFIX) || self.is_sensitive(name) {
            self.secret(value)
        } else {
            value.into()
        }
    }

    fn header(&mut self, name: &str, value: &str) -> String {
        if name.eq_ignore_ascii_case("referer") {
            return self.url(value, None);
        }
        let authorization = name.eq_ignore_ascii_case("authorization")
            || name.eq_ignore_ascii_case("proxy-authorization");
        // Só mantém esquemas conhecidos: a primeira palavra pode ser o próprio segredo.
        if authorization
            && let Some((scheme, rest)) = value.split_once(' ')
            && ["bearer", "basic", "token", "digest", "apikey"]
                .contains(&scheme.to_ascii_lowercase().as_str())
        {
            return format!("{scheme} {}", self.secret(rest));
        }
        self.field(name, value)
    }

    /// Mascara `nome=valor&...` sem alterar os trechos que não são sensíveis.
    fn pairs(&mut self, text: &str) -> String {
        text.split('&')
            .map(|pair| {
                let Some((name, value)) = pair.split_once('=') else {
                    return pair.to_owned();
                };
                let decoded_name = decode_form_component(name);
                let decoded = decode_form_component(value);
                let decoded = decoded.as_deref().unwrap_or(value);
                let sensitive = decoded.contains(SECRET_REF_PREFIX)
                    || self.is_sensitive(decoded_name.as_deref().unwrap_or(name));
                if sensitive && is_literal(decoded) {
                    format!("{name}={}", self.redacted())
                } else {
                    pair.to_owned()
                }
            })
            .collect::<Vec<_>>()
            .join("&")
    }

    fn url(&mut self, url: &str, api_query: Option<&str>) -> String {
        let (address, fragment) = match url.split_once('#') {
            Some((address, fragment)) => (address, Some(fragment)),
            None => (url, None),
        };
        let (base, query) = match address.split_once('?') {
            Some((base, query)) => (base, Some(query)),
            None => (address, None),
        };
        let mut output = base.to_owned();
        let start = base.find("://").map_or(0, |index| index + 3);
        let end = base[start..]
            .find('/')
            .map_or(base.len(), |index| start + index);
        if let Some(at) = base[start..end].rfind('@')
            && is_literal(&base[start..start + at])
        {
            let redacted = self.redacted();
            output.replace_range(start..start + at, &redacted);
        }
        if let Some(query) = query {
            let kept = query
                .split('&')
                .filter(|pair| {
                    let name = pair.split_once('=').map_or(*pair, |(name, _)| name);
                    api_query.is_none_or(|key| decode_form_component(name).as_deref() != Some(key))
                })
                .collect::<Vec<_>>();
            if !kept.is_empty() {
                output.push('?');
                output.push_str(&self.pairs(&kept.join("&")));
            }
        }
        if let Some(fragment) = fragment {
            output.push('#');
            output.push_str(&self.pairs(fragment));
        }
        output
    }

    fn form_lines(&mut self, body: &str, notes: &mut Vec<String>) -> String {
        let mut pairs = Vec::new();
        for (index, line) in body.lines().enumerate() {
            if line.trim().is_empty() {
                continue;
            }
            let Some((name, value)) = line
                .split_once('=')
                .map(|(name, value)| (name.trim(), value))
                .filter(|(name, _)| !name.is_empty())
            else {
                notes.push(format!(
                    "A linha {} do formulário é inválida e foi omitida.",
                    index + 1
                ));
                continue;
            };
            let value = self.field(name, value);
            // A máscara também é codificada, para o corpo voltar como formulário.
            pairs.push(format!(
                "{}={}",
                encode_form_component(name),
                encode_form_component(&value)
            ));
        }
        pairs.join("&")
    }

    /// Retorna o corpo mascarado e se foi possível analisá-lo.
    fn body(&mut self, body: &str, content_type: &str) -> (String, bool) {
        let trimmed = body.trim();
        if trimmed.is_empty() {
            return (body.into(), true);
        }
        let structured = trimmed.starts_with(['{', '[']);
        let media = content_type
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        let json = media == "application/json" || media.ends_with("+json");
        if (structured || json)
            && let Ok(document) = serde_json::from_str::<&RawValue>(body)
        {
            let mut found = Vec::new();
            let verified = self.find_sensitive(document, false, 0, &mut found);
            // Só os valores sensíveis mudam: números e formatação continuam como estavam.
            // De trás para frente, as posições anteriores continuam válidas.
            let mut output = body.to_owned();
            for value in found.into_iter().rev() {
                let start = value.as_ptr() as usize - body.as_ptr() as usize;
                let replacement = format!("\"{}\"", self.redacted());
                output.replace_range(start..start + value.len(), &replacement);
            }
            return (output, verified);
        }
        if media == FORM_TYPE && !structured {
            let verified =
                !body.contains(['\r', '\n']) && body.split('&').all(|pair| pair.contains('='));
            return (self.pairs(body), verified);
        }
        (body.into(), false)
    }

    /// Reúne, na ordem do texto, os trechos a mascarar. Retorna `false` se algo não foi analisado.
    fn find_sensitive<'a>(
        &self,
        node: &'a RawValue,
        sensitive: bool,
        depth: usize,
        found: &mut Vec<&'a str>,
    ) -> bool {
        if depth > MAX_JSON_DEPTH {
            return false;
        }
        let text = node.get();
        let mut verified = true;
        match text.as_bytes().first() {
            Some(b'{') => {
                let Ok(Fields(fields)) = serde_json::from_str(text) else {
                    return false;
                };
                for (name, value) in fields {
                    let sensitive = sensitive || self.is_sensitive(&name);
                    verified &= self.find_sensitive(value, sensitive, depth + 1, found);
                }
            }
            Some(b'[') => {
                let Ok(items) = serde_json::from_str::<Vec<&RawValue>>(text) else {
                    return false;
                };
                for item in items {
                    verified &= self.find_sensitive(item, sensitive, depth + 1, found);
                }
            }
            Some(b'"') => {
                let value = serde_json::from_str::<String>(text).unwrap_or_else(|_| text.into());
                if (sensitive || value.contains(SECRET_REF_PREFIX)) && is_literal(&value) {
                    found.push(text);
                }
            }
            Some(b'n') => {}
            _ if sensitive => found.push(text),
            _ => {}
        }
        verified
    }

    /// Última barreira: nenhuma referência de segredo sai no comando, em qualquer posição.
    fn scrub(&mut self, value: &str) -> String {
        let mut parts = value.split(SECRET_REF_PREFIX);
        let mut output = parts.next().unwrap_or_default().to_owned();
        for part in parts {
            output.push_str(&self.redacted());
            output.push_str(
                part.trim_start_matches(|ch: char| {
                    ch.is_ascii_alphanumeric() || "._:-/".contains(ch)
                }),
            );
        }
        output
    }
}

/// Campos de um objeto JSON com as chaves repetidas, para que nenhuma escape da máscara.
struct Fields<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Fields<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct FieldsVisitor;

        impl<'de> Visitor<'de> for FieldsVisitor {
            type Value = Fields<'de>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("um objeto JSON")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut access: A) -> Result<Self::Value, A::Error> {
                let mut fields = Vec::new();
                while let Some(field) = access.next_entry()? {
                    fields.push(field);
                }
                Ok(Fields(fields))
            }
        }

        deserializer.deserialize_map(FieldsVisitor)
    }
}

/// Converte `nomeComposto` em `nome_composto`, o formato das regras de nomes sensíveis.
fn snake_case(name: &str) -> String {
    let mut output = String::new();
    let mut after_lowercase = false;
    for ch in name.chars() {
        if after_lowercase && ch.is_uppercase() {
            output.push('_');
        }
        after_lowercase = ch.is_lowercase() || ch.is_ascii_digit();
        output.push(if ch == '-' { '_' } else { ch });
    }
    output
}
