use serde_json::{Value, json};

pub const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

pub struct Example {
    pub group: &'static str,
    pub name: &'static str,
    pub method: &'static str,
    pub url: &'static str,
    pub params: &'static str,
    pub headers: &'static str,
    pub body: &'static str,
}

pub const EXAMPLES: [Example; 5] = [
    Example {
        group: "Contas",
        name: "Consultar conta",
        method: "GET",
        url: "https://api.exemplo.com/contas/42?expand=limites",
        params: "expand=limites",
        headers: "Accept: application/json",
        body: "",
    },
    Example {
        group: "Contas",
        name: "Criar conta",
        method: "POST",
        url: "https://api.exemplo.com/contas",
        params: "",
        headers: "Accept: application/json\nContent-Type: application/json",
        body: "{\n  \"titular\": \"Ana Souza\",\n  \"plano\": \"basico\"\n}",
    },
    Example {
        group: "Usuários",
        name: "Listar usuários",
        method: "GET",
        url: "https://api.exemplo.com/usuarios?pagina=1&limite=20",
        params: "pagina=1\nlimite=20",
        headers: "Accept: application/json",
        body: "",
    },
    Example {
        group: "Usuários",
        name: "Atualizar usuário",
        method: "PUT",
        url: "https://api.exemplo.com/usuarios/7",
        params: "",
        headers: "Accept: application/json",
        body: "{\n  \"nome\": \"Bruno Lima\"\n}",
    },
    Example {
        group: "Usuários",
        name: "Remover usuário",
        method: "DELETE",
        url: "https://api.exemplo.com/usuarios/7",
        params: "",
        headers: "Accept: application/json",
        body: "",
    },
];

pub struct Exchange {
    pub status: u16,
    pub status_text: &'static str,
    pub duration_ms: u16,
    pub body: String,
    headers: &'static [(&'static str, &'static str)],
}

const JSON_HEADERS: &[(&str, &str)] = &[("Content-Type", "application/json; charset=utf-8")];
const AUTH_HEADERS: &[(&str, &str)] = &[
    ("Content-Type", "application/json; charset=utf-8"),
    ("WWW-Authenticate", "Bearer realm=\"demo\""),
];

impl Exchange {
    pub fn prepare(
        method: &str,
        url: &str,
        params: &str,
        headers: &str,
        body: &str,
    ) -> Result<Self, &'static str> {
        let example = EXAMPLES
            .iter()
            .find(|example| example.url == url.trim() && example.method == method)
            .ok_or("Selecione uma requisição de demonstração para usar um método e uma URL disponíveis.")?;

        if !params.lines().all(|line| valid_pair(line, '=')) {
            return Err("Use nome=valor em cada linha da aba Parâmetros.");
        }
        if !headers.lines().all(|line| valid_pair(line, ':')) {
            return Err("Use Nome: valor em cada linha da aba Cabeçalhos.");
        }
        if !body.trim().is_empty() && serde_json::from_str::<Value>(body).is_err() {
            return Err("O corpo contém JSON inválido.");
        }
        if example.url.ends_with("/conta")
            && headers.lines().any(|line| {
                line.split_once(':').is_some_and(|(name, value)| {
                    name.trim().eq_ignore_ascii_case("Authorization")
                        && value.trim() == "Bearer demo-token"
                })
            })
        {
            return Ok(Self::make(
                (200, "200 OK", 31),
                JSON_HEADERS,
                json!({ "id": "conta_demo", "nome": "Conta de demonstração" }),
            ));
        }
        if method == "POST" || method == "PATCH" {
            let body = serde_json::from_str::<Value>(body).map_err(|_| "Informe um corpo JSON.")?;
            return Ok(Self::make(
                if method == "POST" {
                    (201, "201 Criado", 74)
                } else {
                    (200, "200 OK", 38)
                },
                JSON_HEADERS,
                if method == "POST" {
                    json!({ "id": "prd_103", "produto": body })
                } else {
                    body
                },
            ));
        }
        Ok(Self::for_example(example, params))
    }

    pub fn for_example(example: &Example, params: &str) -> Self {
        if example.url.ends_with("/conta") {
            return Self::make(
                (401, "401 Não autorizado", 31),
                AUTH_HEADERS,
                json!({ "erro": "autenticacao_necessaria", "mensagem": "Esta rota exige um token Bearer." }),
            );
        }
        let limit = params
            .lines()
            .filter_map(|line| line.split_once('='))
            .find(|(name, _)| name.trim() == "limite")
            .and_then(|(_, value)| value.trim().parse::<usize>().ok())
            .unwrap_or(20);
        let products = [
            json!({ "id": "prd_101", "nome": "Teclado mecânico", "status": "ativo" }),
            json!({ "id": "prd_102", "nome": "Mouse ergonômico", "status": "ativo" }),
        ]
        .into_iter()
        .take(limit)
        .collect::<Vec<_>>();
        Self::make(
            (200, "200 OK", 42),
            JSON_HEADERS,
            json!({ "produtos": products, "total": products.len(), "limite": limit }),
        )
    }

    pub fn headers_text(&self) -> String {
        self.headers
            .iter()
            .map(|(name, value)| format!("{name}: {value}"))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn make(
        (status, status_text, duration_ms): (u16, &'static str, u16),
        headers: &'static [(&'static str, &'static str)],
        value: Value,
    ) -> Self {
        Self {
            status,
            status_text,
            duration_ms,
            body: serde_json::to_string_pretty(&value)
                .expect("a resposta usa um valor JSON válido"),
            headers,
        }
    }
}

fn valid_pair(line: &str, separator: char) -> bool {
    line.trim().is_empty()
        || line
            .split_once(separator)
            .is_some_and(|(name, _)| !name.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edited_parameters_and_body_reach_the_demo_response() {
        let products = &EXAMPLES[0];
        let listed = Exchange::prepare(products.method, products.url, "limite=1", "", "").unwrap();
        assert_eq!(listed.status, 200);
        let body: Value = serde_json::from_str(&listed.body).unwrap();
        assert_eq!(body["produtos"].as_array().unwrap().len(), 1);

        let create = &EXAMPLES[1];
        let created =
            Exchange::prepare(create.method, create.url, "", "", r#"{"nome":"Teste"}"#).unwrap();
        assert_eq!(created.status, 201);
        let body: Value = serde_json::from_str(&created.body).unwrap();
        assert_eq!(body["produto"]["nome"], "Teste");
    }

    #[test]
    fn unauthorized_response_exposes_the_challenge_and_invalid_input_fails() {
        let account = &EXAMPLES[2];
        let denied = Exchange::prepare(account.method, account.url, "", "", "").unwrap();
        assert_eq!(denied.status, 401);
        assert!(denied.headers_text().contains("WWW-Authenticate: Bearer"));
        let authorized = Exchange::prepare(
            account.method,
            account.url,
            "",
            "Authorization: Bearer demo-token",
            "",
        )
        .unwrap();
        assert_eq!(authorized.status, 200);
        assert!(!authorized.body.contains("demo-token"));
        assert!(Exchange::prepare(account.method, account.url, "", "Accept", "").is_err());
        assert!(Exchange::prepare("GET", "https://example.org", "", "", "").is_err());
    }
}
