use std::collections::BTreeMap;
use std::collections::btree_map::Entry;

use base64::{Engine, engine::general_purpose::STANDARD};
use myhttp_core::{AuthType, PrepareError, PreparedRequest, Workspace};
use myhttp_secrets::{SECRET_REF_PREFIX, SecretRef, SecretResolver, SecretValue};
use myhttp_transport::{
    CancelHandle, HttpResponse, HttpRuntime, TransportClient, TransportError, TransportOptions,
};

use crate::check::{evaluate, extract, json_body};
use crate::data::Row;
use crate::mask::{Masker, REDACTED, is_sensitive_name};
use crate::plan::{Compiled, ErrorPolicy, Plan, PlanError};
use crate::report::{Finding, IterationReport, Report, StepRecord, StepStatus};

/// Envio de uma requisição preparada. Existe para os testes substituírem a rede.
pub trait Sender {
    fn send(
        &self,
        request: &PreparedRequest,
        cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError>;
}

/// Envio real pelo `myhttp-transport`. Não use de dentro de um runtime assíncrono.
pub struct HttpSender {
    client: TransportClient,
    runtime: HttpRuntime,
}

impl HttpSender {
    pub fn new(options: TransportOptions) -> Result<Self, TransportError> {
        Ok(Self {
            client: TransportClient::new(options)?,
            runtime: HttpRuntime::new()?,
        })
    }
}

impl Sender for HttpSender {
    fn send(
        &self,
        request: &PreparedRequest,
        cancel: CancelHandle,
    ) -> Result<HttpResponse, TransportError> {
        self.runtime.send_blocking(&self.client, request, cancel)
    }
}

/// Variáveis extraídas na iteração; `None` quando a extração mais recente falhou.
type Extracted = BTreeMap<String, Option<String>>;

struct Run<'a> {
    resolver: &'a SecretResolver,
    resolved: BTreeMap<SecretRef, SecretValue>,
    masker: Masker,
}

/// Executa o plano, uma requisição por vez. Bloqueia até terminar ou ser cancelado.
pub fn run(
    plan: &Plan,
    workspace: &Workspace,
    resolver: &SecretResolver,
    sender: &dyn Sender,
    cancel: &CancelHandle,
) -> Result<Report, PlanError> {
    let steps = crate::plan::compile(plan, workspace)?;
    let no_data = Row::new();
    let rows: Vec<&Row> = match &plan.data {
        Some(data) => data.rows().iter().collect(),
        None => vec![&no_data],
    };
    let mut run = Run {
        resolver,
        resolved: BTreeMap::new(),
        masker: Masker::default(),
    };
    for compiled in &steps {
        run.learn_variables(&compiled.workspace);
    }
    for (name, value) in rows.iter().flat_map(|row| row.iter()) {
        if is_sensitive_name(name) {
            run.masker.add_guessed(value);
        }
    }

    let (mut stopped, mut cancelled) = (false, false);
    let mut iterations = Vec::with_capacity(rows.len());
    for row in rows {
        let mut extracted = Extracted::new();
        let mut records = Vec::with_capacity(steps.len());
        for compiled in &steps {
            if !stopped && cancel.is_cancelled() {
                (stopped, cancelled) = (true, true);
            }
            let mut record = not_executed(compiled);
            if !stopped {
                run.execute(compiled, row, &mut extracted, sender, cancel, &mut record);
                if record.status == StepStatus::Failed {
                    // O cancelamento vale mesmo com a política de continuar.
                    if cancel.is_cancelled() {
                        (stopped, cancelled) = (true, true);
                    } else if plan.on_error == ErrorPolicy::Stop {
                        stopped = true;
                    }
                }
            }
            records.push(record);
        }
        iterations.push(records);
    }

    // Só agora todos os segredos são conhecidos.
    let iterations = iterations
        .into_iter()
        .enumerate()
        .map(|(index, records)| IterationReport {
            number: index + 1,
            steps: records
                .into_iter()
                .map(|record| record.finish(&mut run.masker))
                .collect(),
        })
        .collect();
    Ok(Report {
        cancelled,
        iterations,
    })
}

fn not_executed(compiled: &Compiled<'_>) -> StepRecord {
    StepRecord {
        request_id: compiled.step.request_id.clone(),
        name: compiled.request().name.clone(),
        status: StepStatus::NotExecuted,
        http_status: None,
        latency_ms: None,
        error: None,
        assertions: Vec::new(),
        extractions: Vec::new(),
    }
}

impl Run<'_> {
    fn learn_variables(&mut self, workspace: &Workspace) {
        let collection = &workspace.collections[0];
        let scopes = std::iter::once(&collection.variables)
            .chain(collection.folders.iter().map(|folder| &folder.variables))
            .chain(workspace.environments.iter().map(|item| &item.variables))
            .chain(collection.requests.iter().map(|request| &request.variables));
        for (name, value) in scopes.flatten() {
            if is_sensitive_name(name) {
                self.masker.add_guessed(value);
            }
        }
    }

    fn execute(
        &mut self,
        compiled: &Compiled<'_>,
        row: &Row,
        extracted: &mut Extracted,
        sender: &dyn Sender,
        cancel: &CancelHandle,
        record: &mut StepRecord,
    ) {
        record.status = StepStatus::Failed;
        let result = self.prepare(compiled, row, extracted).and_then(|request| {
            sender
                .send(&request, cancel.clone())
                .map_err(|error| format!("Falha no envio [{}]: {}", error.kind(), error.message()))
        });
        // Uma extração que não acontecer deixa a variável indisponível, sem valor antigo.
        for extraction in &compiled.step.extractions {
            extracted.insert(extraction.variable.clone(), None);
        }
        let response = match result {
            Ok(response) => response,
            Err(message) => {
                record.error = Some(self.masker.hold(&message));
                return;
            }
        };
        record.http_status = Some(response.status);
        record.latency_ms =
            Some(u64::try_from(response.timing.total.as_millis()).unwrap_or(u64::MAX));
        let json = json_body(&response);

        // Antes das asserções, para que as mensagens delas já saiam mascaradas.
        for extraction in &compiled.step.extractions {
            let (passed, text) = match extract(extraction, &response, &json) {
                Ok(found) => {
                    let text = if found.sensitive {
                        self.masker.add(&found.value);
                        self.masker.add(without_scheme(&found.value));
                        for part in &found.parts {
                            self.masker.add_guessed(part);
                        }
                        REDACTED.to_owned()
                    } else {
                        found.shown
                    };
                    extracted.insert(extraction.variable.clone(), Some(found.value));
                    (true, text)
                }
                Err(reason) => {
                    // Outra extração da mesma etapa pode ter definido esta variável.
                    extracted.insert(extraction.variable.clone(), None);
                    (false, reason.to_owned())
                }
            };
            record.extractions.push(Finding {
                passed,
                label: format!("variável {}", extraction.variable),
                expected: None,
                received: self.masker.hold(&text),
            });
        }
        for assertion in &compiled.step.assertions {
            let outcome = evaluate(assertion, &response, &json);
            record.assertions.push(Finding {
                passed: outcome.passed,
                label: outcome.label,
                expected: Some(self.masker.hold(&outcome.expected)),
                received: self.masker.hold(&outcome.received),
            });
        }
        if record
            .assertions
            .iter()
            .chain(&record.extractions)
            .all(|finding| finding.passed)
        {
            record.status = StepStatus::Sent;
        }
    }

    /// Prepara com o núcleo. Valores de dados e extrações entram como marcadores, trocados pelo
    /// resolvedor de segredos: assim vão literais, sem expandir `{{ }}` nem referências.
    fn prepare(
        &mut self,
        compiled: &Compiled<'_>,
        row: &Row,
        extracted: &Extracted,
    ) -> Result<PreparedRequest, String> {
        // Os dados vêm por último: têm precedência sobre extrações e variáveis.
        let mut values: BTreeMap<&str, Option<&str>> = extracted
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_deref()))
            .collect();
        values.extend(
            row.iter()
                .map(|(name, value)| (name.as_str(), Some(value.as_str()))),
        );

        let mut workspace = compiled.workspace.clone();
        let mut markers = BTreeMap::new();
        let variables = &mut workspace.collections[0].requests[0].variables;
        for (index, (name, value)) in values.into_iter().enumerate() {
            let marker = format!("\0myhttp-runner:{index}\0");
            variables.insert(name.to_owned(), marker.clone());
            markers.insert(marker, (name, value));
        }

        let id = &compiled.step.request_id;
        let mut unavailable = None;
        let prepared = workspace.prepare_with_secrets(id, |text| match markers.get(text) {
            Some((_, Some(value))) => Ok(Some((*value).to_owned())),
            Some((name, None)) => {
                unavailable = Some((*name).to_owned());
                Err(PrepareError::Secret(String::new()))
            }
            None => self.secret(text),
        });
        let mut prepared = prepared.map_err(|error| match unavailable {
            Some(name) => {
                format!("A variável {name} depende de uma extração que falhou nesta iteração.")
            }
            None => error.to_string(),
        })?;

        let auth = workspace.inspect(id).map(|inspection| inspection.auth_type);
        self.learn_request(&prepared, matches!(auth, Ok(AuthType::ApiQuery)));
        // O transporte não repassa cabeçalhos sensíveis a outra origem.
        for (_, value) in &mut prepared.headers {
            if let Ok(text) = std::str::from_utf8(value.as_bytes())
                && self.masker.redact(text) != text
            {
                value.set_sensitive(true);
            }
        }
        Ok(prepared)
    }

    /// Resolve referências do workspace, com as mesmas regras do `myhttp-engine send`.
    fn secret(&mut self, value: &str) -> Result<Option<String>, PrepareError> {
        let (scheme, reference) = match value.split_once(' ') {
            Some((scheme, rest))
                if (scheme.eq_ignore_ascii_case("bearer")
                    || scheme.eq_ignore_ascii_case("basic"))
                    && SecretRef::is_reference(rest) =>
            {
                (Some(scheme), rest)
            }
            _ if SecretRef::is_reference(value) => (None, value),
            _ if value.contains(SECRET_REF_PREFIX) => {
                return Err(PrepareError::Secret(
                    "use a referência como valor completo ou em uma variável".into(),
                ));
            }
            _ => return Ok(None),
        };
        let reference = SecretRef::parse(reference)
            .map_err(|_| PrepareError::Secret("referência inválida".into()))?;
        let secret = match self.resolved.entry(reference) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let resolved = self
                    .resolver
                    .resolve(entry.key())
                    .map_err(|error| PrepareError::Secret(error.to_string()))?;
                entry.insert(resolved)
            }
        };
        let secret = secret.expose();
        self.masker.add(secret);
        self.masker.add(without_scheme(secret));
        Ok(Some(match scheme {
            Some(scheme) => format!("{scheme} {secret}"),
            None => secret.to_owned(),
        }))
    }

    /// Registra as credenciais que a requisição preparada carrega.
    fn learn_request(&mut self, request: &PreparedRequest, api_query: bool) {
        for (name, value) in &request.headers {
            // `to_str` recusaria uma credencial acentuada.
            let Ok(text) = std::str::from_utf8(value.as_bytes()) else {
                continue;
            };
            let token = without_scheme(text);
            if value.is_sensitive() {
                self.masker.add(text);
                self.masker.add(token);
                // O servidor pode devolver a senha já decodificada.
                if text.starts_with("Basic ")
                    && let Ok(decoded) = STANDARD.decode(token)
                    && let Ok(decoded) = String::from_utf8(decoded)
                    && let Some((user, password)) = decoded.split_once(':')
                {
                    self.masker
                        .add(if password.is_empty() { user } else { password });
                }
            } else if is_sensitive_name(name.as_str()) {
                self.masker.add_guessed(text);
                self.masker.add_guessed(token);
            }
        }
        for (name, value) in request.url.query_pairs() {
            if is_sensitive_name(&name) {
                self.masker.add_guessed(&value);
            }
        }
        // O núcleo acrescenta a API key como o último parâmetro.
        if api_query && let Some((_, value)) = request.url.query_pairs().last() {
            self.masker.add(&value);
        }
    }
}

fn without_scheme(value: &str) -> &str {
    value
        .split_once(' ')
        .filter(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic")
        })
        .map_or(value, |(_, token)| token.trim())
}
