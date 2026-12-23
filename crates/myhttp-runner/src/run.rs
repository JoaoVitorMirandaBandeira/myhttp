use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};

use base64::{Engine, engine::general_purpose::STANDARD};
use myhttp_core::{AuthType, PrepareError, PreparedRequest, Request, Workspace};
use myhttp_script::{Hooks, Limits, ScriptRequest, ScriptResponse};
use myhttp_secrets::{SECRET_REF_PREFIX, SecretRef, SecretResolver, SecretValue};
use myhttp_transport::{
    CancelHandle, HttpResponse, HttpRuntime, TransportClient, TransportError, TransportOptions,
};

use crate::check::{evaluate, extract, json_body};
use crate::data::Row;
use crate::mask::{Masker, REDACTED, is_sensitive_name};
use crate::plan::{Compiled, ErrorPolicy, Plan, PlanError};
use crate::report::{Finding, IterationReport, Report, ScriptRecord, StepRecord, StepStatus};
use crate::script::{
    CANCELLED, apply_request, no_environment, script_env, script_request, script_text,
    secret_names, variable_name_error,
};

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

/// Aviso de progresso. Não traz textos: nem todos os segredos são conhecidos antes do fim.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    /// A etapa `step` da iteração `iteration` começou. Ambas a partir de 1.
    Started { iteration: usize, step: usize },
    /// A etapa terminou. Etapas não executadas não geram aviso; ficam no relatório.
    Finished {
        iteration: usize,
        step: usize,
        status: StepStatus,
        http_status: Option<u16>,
        latency_ms: Option<u64>,
        tests_passed: usize,
        tests_total: usize,
    },
}

/// Variáveis extraídas na iteração; `None` quando a extração mais recente falhou.
type Extracted = BTreeMap<String, Option<String>>;

/// O que um script deixou e o que a etapa precisa aplicar.
struct ScriptRun {
    record: ScriptRecord,
    /// `req` como o script o viu, para descobrir o que ele mudou.
    input: ScriptRequest,
    /// Mudanças de `env`; `None` remove a variável.
    changes: Vec<(String, Option<String>)>,
    /// `req` mudado pelo script, quando mudou. Só existe antes do envio.
    request: Option<ScriptRequest>,
}

struct Run<'a> {
    resolver: &'a SecretResolver,
    sender: &'a dyn Sender,
    cancel: &'a CancelHandle,
    resolved: BTreeMap<SecretRef, SecretValue>,
    masker: Masker,
    /// Mudanças de `env` feitas por scripts nesta execução, valendo para as etapas seguintes.
    environment: BTreeMap<String, Option<String>>,
    /// Variáveis que o ambiente marca como secretas ou que começaram como referência do cofre. O
    /// valor que um script lê ou grava nelas é segredo mesmo sem o nome sensível.
    hidden_names: BTreeSet<String>,
    has_environment: bool,
}

/// Executa o plano, uma requisição por vez. Bloqueia até terminar ou ser cancelado.
pub fn run(
    plan: &Plan,
    workspace: &Workspace,
    resolver: &SecretResolver,
    sender: &dyn Sender,
    cancel: &CancelHandle,
) -> Result<Report, PlanError> {
    run_with_progress(plan, workspace, resolver, sender, cancel, &mut |_| {})
}

/// Como [`run`], avisando o progresso de cada etapa executada.
pub fn run_with_progress(
    plan: &Plan,
    workspace: &Workspace,
    resolver: &SecretResolver,
    sender: &dyn Sender,
    cancel: &CancelHandle,
    progress: &mut dyn FnMut(Progress),
) -> Result<Report, PlanError> {
    let steps = crate::plan::compile(plan, workspace)?;
    let no_data = Row::new();
    let rows: Vec<&Row> = match &plan.data {
        Some(data) => data.rows().iter().collect(),
        None => vec![&no_data],
    };
    let mut run = Run {
        resolver,
        sender,
        cancel,
        resolved: BTreeMap::new(),
        masker: Masker::default(),
        environment: BTreeMap::new(),
        hidden_names: BTreeSet::new(),
        has_environment: !plan.environment.is_empty(),
    };
    for compiled in &steps {
        run.learn_variables(&compiled.workspace);
    }
    if let Some(environment) = steps[0].workspace.environments.first() {
        // Como na janela: os valores literais de variáveis secretas são segredos em todo o relatório.
        let secrets = secret_names(environment);
        for (name, value) in &environment.variables {
            if value.contains(SECRET_REF_PREFIX) {
                run.hidden_names.insert(name.clone());
            } else if secrets.contains(name) && !value.is_empty() {
                run.masker.add(value);
            }
        }
        run.hidden_names.extend(secrets);
    }
    for (name, value) in rows.iter().flat_map(|row| row.iter()) {
        if is_sensitive_name(name) {
            run.masker.add_guessed(value);
        }
    }

    let (mut stopped, mut cancelled) = (false, false);
    let mut iterations = Vec::with_capacity(rows.len());
    for (row_index, row) in rows.into_iter().enumerate() {
        let iteration = row_index + 1;
        let mut extracted = Extracted::new();
        let mut records = Vec::with_capacity(steps.len());
        for (step_index, compiled) in steps.iter().enumerate() {
            if !stopped && cancel.is_cancelled() {
                (stopped, cancelled) = (true, true);
            }
            let mut record = not_executed(compiled);
            if !stopped {
                let step = step_index + 1;
                progress(Progress::Started { iteration, step });
                run.execute(compiled, row, &mut extracted, &mut record);
                let (tests_passed, tests_total) = record.tests();
                progress(Progress::Finished {
                    iteration,
                    step,
                    status: record.status,
                    http_status: record.http_status,
                    latency_ms: record.latency_ms,
                    tests_passed,
                    tests_total,
                });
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
        script_before: None,
        script_after: None,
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
            // Variável que começou como referência do cofre é segredo em qualquer escopo.
            if value.contains(SECRET_REF_PREFIX) {
                self.hidden_names.insert(name.clone());
            }
            if is_sensitive_name(name) {
                self.masker.add_guessed(value);
            }
        }
    }

    /// Uma etapa: script de antes, envio, verificações e script de depois.
    fn execute(
        &mut self,
        compiled: &Compiled<'_>,
        row: &Row,
        extracted: &mut Extracted,
        record: &mut StepRecord,
    ) {
        record.status = StepStatus::Failed;
        let sent = self.exchange(compiled, row, extracted, record);
        // Uma extração que não acontecer deixa a variável indisponível, sem valor antigo.
        for extraction in &compiled.step.extractions {
            extracted.insert(extraction.variable.clone(), None);
        }
        let Some((request, response)) = sent else {
            return;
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

        if let Some(script) = script_text(&request.script_after) {
            let workspace = self.step_workspace(compiled, &request);
            let env = script_env(&workspace, extracted, row);
            let scripted = ScriptResponse {
                status: response.status,
                headers: response.headers.clone(),
                text: String::from_utf8_lossy(&response.body).into_owned(),
                tempo: record.latency_ms.unwrap_or(0),
            };
            let ran = self.run_script(script, env, &request, Some(scripted));
            // Depois da resposta, o `req` não muda o envio; o `env` vale para as etapas seguintes.
            self.apply_changes(ran.changes);
            record.script_after = Some(ran.record);
        }

        let checks_passed = record
            .assertions
            .iter()
            .chain(&record.extractions)
            .all(|finding| finding.passed);
        let scripts_passed = [&record.script_before, &record.script_after]
            .into_iter()
            .flatten()
            .all(ScriptRecord::passed);
        if checks_passed && scripts_passed {
            record.status = StepStatus::Sent;
        }
    }

    /// Roda o script de antes e envia. Devolve a requisição enviada e a resposta. Sem resposta, a
    /// etapa já tem o motivo em `record`.
    fn exchange(
        &mut self,
        compiled: &Compiled<'_>,
        row: &Row,
        extracted: &Extracted,
        record: &mut StepRecord,
    ) -> Option<(Request, HttpResponse)> {
        let mut request = compiled.request().clone();
        if let Some(script) = script_text(&request.script_before) {
            let workspace = self.step_workspace(compiled, &request);
            let env = script_env(&workspace, extracted, row);
            let ran = self.run_script(script, env, &request, None);
            let failed = ran.record.error.is_some();
            record.script_before = Some(ran.record);
            // Antes do envio, um erro de script impede o envio e as gravações de `env`.
            if failed {
                return None;
            }
            if let Some(changed) = &ran.request
                && let Err(message) = apply_request(&mut request, &ran.input, changed)
            {
                record.error = Some(self.masker.hold(&message));
                return None;
            }
            self.apply_changes(ran.changes);
        }

        // Com o `env` do script já gravado, a própria requisição vê os valores novos.
        let workspace = self.step_workspace(compiled, &request);
        let result = self
            .prepare(&workspace, &compiled.step.request_id, row, extracted)
            .and_then(|prepared| {
                self.sender
                    .send(&prepared, self.cancel.clone())
                    .map_err(|error| {
                        format!("Falha no envio [{}]: {}", error.kind(), error.message())
                    })
            });
        match result {
            Ok(response) => Some((request, response)),
            Err(message) => {
                record.error = Some(self.masker.hold(&message));
                None
            }
        }
    }

    /// Roda um script com o `env` e o `req` dados. Quem chama aplica o que ele deixou. Valores de
    /// variáveis ocultas entram no mascarador antes de qualquer texto.
    fn run_script(
        &mut self,
        script: &str,
        env: Vec<(String, String)>,
        request: &Request,
        response: Option<ScriptResponse>,
    ) -> ScriptRun {
        let input = script_request(request);
        for (name, value) in &env {
            self.mask_value(name, value);
        }
        let cancel = self.cancel.clone();
        let variable_error: fn(&str) -> Option<String> = if self.has_environment {
            variable_name_error
        } else {
            no_environment
        };
        let outcome = myhttp_script::run(
            script,
            &env,
            &input,
            response.as_ref(),
            Limits::default(),
            Hooks {
                cancelled: Box::new(move || cancel.is_cancelled()),
                variable_error,
            },
        );

        // Gravação igual ao valor que a etapa já via (por exemplo, uma extração) não é mudança para
        // o motor, mas vale para as etapas e iterações seguintes: o valor é o que `env` recebeu.
        let mut changes = outcome.env;
        changes.extend(outcome.restored.into_iter().filter_map(|name| {
            let value = env.iter().find(|(key, _)| key == &name)?.1.clone();
            Some((name, Some(value)))
        }));
        for (name, change) in &changes {
            if let Some(value) = change {
                self.mask_value(name, value);
            }
        }
        // Valores que o script sobrescreveu ou descartou também podem ter ido aos registros.
        for (name, value) in &outcome.discarded {
            self.mask_value(name, value);
        }

        let cancelled = self.cancel.is_cancelled();
        let error = outcome.error.map(|error| {
            let message = match error.line {
                _ if cancelled => CANCELLED.to_owned(),
                Some(line) => format!("Linha {line}: {}", error.message),
                None => error.message,
            };
            self.masker.hold(&message)
        });
        let tests = outcome
            .tests
            .into_iter()
            .map(|test| (self.masker.hold(&test.name), test.passed))
            .collect();
        let logs = outcome
            .logs
            .iter()
            .map(|line| self.masker.hold(line))
            .collect();
        ScriptRun {
            record: ScriptRecord {
                error,
                tests,
                tests_truncated: outcome.tests_truncated,
                logs,
                logs_truncated: outcome.logs_truncated,
            },
            input,
            changes,
            request: outcome.request,
        }
    }

    /// Mudanças de `env` que os scripts fizeram, por cima do ambiente do plano.
    fn apply_changes(&mut self, changes: Vec<(String, Option<String>)>) {
        for (name, change) in changes {
            self.environment.insert(name, change);
        }
    }

    /// Mascara um valor que o script leu, gravou ou descartou. Nome de segredo conhecido (ambiente
    /// marcado como secreto ou referência do cofre) vale como certo. Um nome só sensível é palpite,
    /// com a mesma regra dos dados: um valor curto como `author = "Ana"` não troca o relatório.
    fn mask_value(&mut self, name: &str, value: &str) {
        if self.hidden_names.contains(name) {
            if !value.is_empty() && !SecretRef::is_reference(value) {
                self.masker.add(value);
            }
        } else if is_sensitive_name(name) {
            self.masker.add_guessed(value);
        }
    }

    /// O workspace da etapa, com a requisição dada e o ambiente como os scripts o deixaram.
    fn step_workspace(&self, compiled: &Compiled<'_>, request: &Request) -> Workspace {
        let mut workspace = compiled.workspace.clone();
        workspace.collections[0].requests[0] = request.clone();
        if let Some(environment) = workspace.environments.first_mut() {
            for (name, change) in &self.environment {
                match change {
                    Some(value) => {
                        environment.variables.insert(name.clone(), value.clone());
                    }
                    None => {
                        environment.variables.remove(name);
                    }
                }
            }
        }
        workspace
    }

    /// Prepara com o núcleo. Valores de dados e extrações entram como marcadores, trocados pelo
    /// resolvedor de segredos: assim vão literais, sem expandir `{{ }}` nem referências.
    fn prepare(
        &mut self,
        workspace: &Workspace,
        id: &str,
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

        let mut workspace = workspace.clone();
        let mut markers = BTreeMap::new();
        let variables = &mut workspace.collections[0].requests[0].variables;
        for (index, (name, value)) in values.into_iter().enumerate() {
            let marker = format!("\0myhttp-runner:{index}\0");
            variables.insert(name.to_owned(), marker.clone());
            markers.insert(marker, (name, value));
        }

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
