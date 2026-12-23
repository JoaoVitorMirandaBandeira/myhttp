//! Montagem de uma entrada: tudo o que vai para o arquivo passa por aqui.

use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use myhttp_core::{
    AuthType, BodyType, Environment, Request, Workspace, decode_form_component, without_variables,
};
use myhttp_secrets::{
    Redactor, SecretRef, is_sensitive_variable_name, sanitize_workspace_for_export,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::body::BodyState;
use crate::{Execution, HistoryError, Outcome};

#[derive(Clone, Serialize, Deserialize)]
pub struct Entry {
    pub id: u64,
    /// Momento do envio, em milissegundos desde 1970.
    pub at_ms: u64,
    /// Momento do registro, usado pela retenção. `None` em entradas gravadas antes deste campo.
    pub(crate) recorded_at_ms: Option<u64>,
    pub collection_id: String,
    pub collection_name: String,
    pub request_id: String,
    pub request_name: String,
    /// Ambiente usado no envio, para avisar ao repetir se o ativo for outro. `None` se o envio não
    /// usou ambiente, ou em entradas gravadas antes deste campo.
    pub environment_id: Option<String>,
    pub environment_name: Option<String>,
    pub method: String,
    pub url: String,
    pub status: Option<u16>,
    /// Categoria da falha, como em `ErrorKind::as_str`.
    pub error: Option<String>,
    pub duration_ms: u64,
    /// Tamanho da resposta, em bytes.
    pub size: Option<u64>,
    pub http_version: Option<String>,
    /// Estado do corpo da resposta. Ausente se não houve resposta, a opção estava desligada ou a
    /// entrada é de antes deste campo.
    #[serde(default)]
    pub body: Option<BodyState>,
    /// A requisição tinha um corpo, que não é guardado.
    pub body_omitted: bool,
    /// Algo além do corpo foi retirado ou mascarado na cópia.
    pub redacted: bool,
    request: Request,
}

// A URL e a cópia podem carregar algo que a limpeza não reconheceu.
impl fmt::Debug for Entry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("Entry")
            .field("id", &self.id)
            .field("status", &self.status)
            .field("error", &self.error)
            .finish_non_exhaustive()
    }
}

impl Entry {
    pub fn at(&self) -> SystemTime {
        UNIX_EPOCH
            .checked_add(Duration::from_millis(self.at_ms))
            .unwrap_or(UNIX_EPOCH)
    }

    /// Cópia limpa da requisição, para revisar antes de enviar. Vem sem ID, para que aplicá-la
    /// como rascunho crie outra requisição em vez de apagar o corpo e as credenciais da original.
    pub fn draft(&self) -> Request {
        self.request.clone()
    }

    pub(crate) fn new(
        execution: Execution<'_>,
        redactor: &Redactor,
        at_ms: u64,
    ) -> Result<Self, HistoryError> {
        let Execution {
            collection,
            request,
            environment,
            url,
            outcome,
            duration,
            ..
        } = execution;

        let mut original = request.clone();
        original.id = String::new();
        original.body = String::new();
        // A consulta e as variáveis GraphQL seguem o corpo: ficam fora do histórico.
        original.graphql = None;
        // Scripts não vão ao histórico: o texto pode trazer credenciais e não é preciso para repetir o envio.
        original.script_before = String::new();
        original.script_after = String::new();
        // Campos desconhecidos não têm regra de limpeza.
        original.extra.clear();

        let mut masked = original.clone();
        for field in [
            &mut masked.name,
            &mut masked.method,
            &mut masked.url,
            &mut masked.headers,
            &mut masked.params,
            &mut masked.auth_name,
            &mut masked.auth_value,
            &mut masked.folder,
        ]
        .into_iter()
        .chain(masked.variables.values_mut())
        {
            *field = redactor.redact_text(field);
        }

        // A URL enviada é limpa como uma segunda requisição, com as mesmas regras herdadas.
        let mut sent = masked.clone();
        sent.url = redactor.redact_text(url);

        let marked = mark_implicit_query(&masked.url);
        let implicit_query = marked.is_some();
        if let Some(url) = marked {
            masked.url = url;
        }

        // Como regras de API key no topo do documento, os nomes que vêm de variável e resolvem
        // para um parâmetro sensível são esvaziados pela própria limpeza.
        let hidden: Vec<Value> = sensitive_variable_params(execution, &original, &masked)
            .into_iter()
            .map(|name| json!({"auth_type": AuthType::ApiQuery, "auth_name": name}))
            .collect();
        let document = json!({"folders": hidden, "collections": [{
            "id": collection.id,
            "auth_type": collection.auth_type,
            "auth_name": collection.auth_name,
            "folders": collection.folders,
            "requests": [masked, sent],
        }]});
        let mut export = sanitize_workspace_for_export(&document).document;
        let requests = &mut export["collections"][0]["requests"];
        let sent_url = requests[1]["url"]
            .as_str()
            .ok_or(HistoryError::Encode)?
            .to_owned();
        let mut copy: Request = serde_json::from_value(requests[0].take())
            .map_err(|_: serde_json::Error| HistoryError::Encode)?;
        restore_variables(&mut copy, &masked);
        if implicit_query {
            copy.url = copy.url.replacen('?', "&", 1);
        }
        // Se a URL enviada ainda revela um segredo, fica a do workspace, com `{{variaveis}}`.
        let known = known_secrets(execution);
        let reveals = |url: &str| hides_secret(url, redactor) || hides_secret(url, &known);
        // A do workspace também pode trazê-lo codificado. Os nomes das variáveis não contam.
        if reveals(&without_variables(&copy.url)) {
            copy.url = "[REDACTED]".to_owned();
        }
        let sent_url = if reveals(&sent_url) {
            copy.url.clone()
        } else {
            sent_url
        };

        let (status, error, size, version) = match outcome {
            Outcome::Response {
                status,
                version,
                size,
            } => (Some(status), None, Some(size), Some(version.as_str())),
            Outcome::Failure(kind) => (None, Some(kind.as_str()), None, None),
        };
        Ok(Self {
            id: 0,
            at_ms,
            recorded_at_ms: None,
            collection_id: collection.id.clone(),
            collection_name: redactor.redact_text(&collection.name),
            request_id: request.id.clone(),
            request_name: copy.name.clone(),
            environment_id: environment.map(|environment| environment.id.clone()),
            environment_name: environment
                .map(|environment| redactor.redact_text(&environment.name)),
            method: copy.method.trim().to_ascii_uppercase(),
            url: sent_url,
            status,
            error: error.map(str::to_owned),
            duration_ms: u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
            size,
            http_version: version.map(str::to_owned),
            body: None,
            body_omitted: !request.body.is_empty() || request.graphql.is_some(),
            redacted: copy != original || !request.extra.is_empty(),
            request: copy,
        })
    }
}

/// Em `{{base}}&a=1` o `?` vem da variável. Devolve a URL com o primeiro `&` marcado como início
/// da query, para a limpeza percorrê-la.
fn mark_implicit_query(url: &str) -> Option<String> {
    let address = url.split('#').next()?;
    if !address.trim_start().starts_with("{{") || address.contains('?') {
        return None;
    }
    let (head, rest) = address.split_at(address.find('&')?);
    // Em `{{esquema}}://usuario:se&nha@host` o `&` é da senha, que precisa sair inteira.
    let in_password = head.split_once("://").is_some_and(|(_, authority)| {
        !authority.contains('/') && rest.split('/').next().is_some_and(|end| end.contains('@'))
    });
    (!in_password).then(|| url.replacen('&', "?", 1))
}

/// Nomes de parâmetro escritos com `{{variaveis}}`, em `params` ou na URL, que no envio viram um
/// nome sensível. Devolve o nome como foi escrito.
fn sensitive_variable_params(
    execution: Execution<'_>,
    original: &Request,
    masked: &Request,
) -> Vec<String> {
    let params = masked.params.split('\n');
    let url = masked.url.split(['?', '&', '#']).skip(1);
    params
        .chain(url)
        .filter_map(|pair| pair.split_once('='))
        .map(|(name, _)| name.trim().trim_start_matches('#').trim())
        .filter(|name| without_variables(name) != *name)
        .filter(|name| resolves_to_sensitive(execution, original, name))
        .map(str::to_owned)
        .collect()
}

/// Resolve o nome com a mesma precedência do envio e o submete à limpeza de exportação. Sem
/// conseguir resolver, considera sensível.
fn resolves_to_sensitive(execution: Execution<'_>, original: &Request, name: &str) -> bool {
    let mut probe = original.clone();
    probe.method = "GET".to_owned();
    probe.url = "https://example.invalid/".to_owned();
    probe.headers.clear();
    probe.params = format!("{name}=x");
    probe.body_type = BodyType::None;
    probe.auth_type = AuthType::None;

    let mut collection = execution.collection.clone();
    collection.requests = vec![probe];
    // Os cabeçalhos herdados também saem: um deles com variável ausente não pode fazer o nome
    // parecer sensível sem motivo.
    collection.headers.clear();
    for folder in &mut collection.folders {
        folder.headers.clear();
    }
    let environments: Vec<Environment> = execution
        .environment
        .cloned()
        .into_iter()
        .map(|mut environment| {
            // Um ID vazio faria o ambiente ser ignorado.
            environment.id = "ambiente".to_owned();
            environment
        })
        .collect();
    let workspace = Workspace {
        active_environment: environments
            .first()
            .map(|environment| environment.id.clone())
            .unwrap_or_default(),
        environments,
        collections: vec![collection],
        ..Workspace::default()
    };
    let Ok(prepared) = workspace.prepare(&original.id) else {
        return true;
    };
    let Some((resolved, _)) = prepared.url.query_pairs().next() else {
        return true;
    };

    let params = format!("{resolved}=x");
    let collection = execution.collection;
    let document = json!({"collections": [{
        "auth_type": collection.auth_type,
        "auth_name": collection.auth_name,
        "folders": collection.folders,
        "requests": [{
            "folder": original.folder,
            "auth_type": original.auth_type,
            "auth_name": original.auth_name,
            "params": params,
        }],
    }]});
    sanitize_workspace_for_export(&document).document["collections"][0]["requests"][0]["params"]
        != params.as_str()
}

/// Credenciais em texto claro do workspace, que o redator recebido pode não conhecer: variáveis
/// de nome sensível e valores de autenticação.
fn known_secrets(execution: Execution<'_>) -> Redactor {
    let Execution {
        collection,
        request,
        environment,
        ..
    } = execution;
    let variables = [&request.variables, &collection.variables]
        .into_iter()
        .chain(environment.map(|environment| &environment.variables))
        .chain(collection.folders.iter().map(|folder| &folder.variables))
        .flatten()
        .filter(|(name, _)| is_sensitive_variable_name(name))
        .map(|(_, value)| value);
    let auth_values = [&request.auth_value, &collection.auth_value]
        .into_iter()
        .chain(collection.folders.iter().map(|folder| &folder.auth_value));
    Redactor::new(
        variables
            .chain(auth_values)
            .filter(|value| !is_safe(value))
            .cloned(),
    )
}

/// Procura o segredo no texto e nas formas decodificadas, porque o redator não entende `%XX`
/// nem `+`.
fn hides_secret(url: &str, redactor: &Redactor) -> bool {
    let reveals = |text: &str| redactor.redact_text(text) != text;
    reveals(url)
        || [url.to_owned(), url.replace('+', "%2B")]
            .iter()
            .any(|variant| decode_form_component(variant).is_none_or(|decoded| reveals(&decoded)))
}

/// Vazio, só `{{variaveis}}` ou uma referência ao cofre: não há credencial em texto claro.
fn is_safe(value: &str) -> bool {
    SecretRef::parse(value).is_ok() || without_variables(value).trim().is_empty()
}

fn is_safe_header(line: &str) -> bool {
    line.split_once(':').is_some_and(|(_, value)| {
        let value = value.trim();
        let credential = match value.split_once(' ') {
            Some((scheme, rest))
                if scheme.eq_ignore_ascii_case("bearer")
                    || scheme.eq_ignore_ascii_case("basic") =>
            {
                rest
            }
            _ => value,
        };
        is_safe(credential)
    })
}

/// A limpeza de exportação também esvazia credenciais escritas como `{{variaveis}}`, que não
/// revelam nada e são necessárias para repetir.
fn restore_variables(copy: &mut Request, masked: &Request) {
    let mut kept = copy.headers.lines().peekable();
    let headers: Vec<&str> = masked
        .headers
        .lines()
        .filter(|line| {
            kept.next_if_eq(line).is_some() || line.trim().is_empty() || is_safe_header(line)
        })
        .collect();
    copy.headers = headers.join("\n");

    if is_safe(&masked.auth_value) {
        copy.auth_value.clone_from(&masked.auth_value);
    }
    // Fora da API key, `auth_name` é o usuário do Basic ou sobra dele, e pode ser o próprio token.
    let names_key = matches!(copy.auth_type, AuthType::ApiHeader | AuthType::ApiQuery);
    if !names_key && !is_safe(&copy.auth_name) {
        copy.auth_name.clear();
    }
    for (name, value) in &masked.variables {
        if is_safe(value) {
            copy.variables.insert(name.clone(), value.clone());
        }
    }
    // Sem remoções, mantém as quebras de linha originais.
    if copy.headers.lines().eq(masked.headers.lines()) {
        copy.headers.clone_from(&masked.headers);
    }
}
