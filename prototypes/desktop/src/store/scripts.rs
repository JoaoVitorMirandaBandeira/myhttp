//! Scripts no envio, sem a janela. Daqui saem a entrada do motor, o que volta dele para o
//! formulário e para o arquivo, e o resultado que a aba guarda.
//!
//! A janela chama estas funções na thread dela. O motor e o cofre rodam em segundo plano,
//! por `run_script`, que não toca em nada da janela.

use std::collections::HashMap;

use myhttp_script::{Body, Hooks, Limits, ScriptRequest, ScriptResponse};
use myhttp_secrets::Redactor;
use myhttp_transport::CancelHandle;
use serde_json::Value;

use super::{
    Active, Edit, EnvForm, Form, Row, Screen, Store, Variable, can_save, env_form, from_session,
    from_vault, lines_to_rows, query_parts, save_literal, save_session, sensitive_name,
    shared_keyring, variable_name_error, write_rows,
};
use crate::{HttpMethod, body::BodyKind};

/// Mudança pedida em `env`: o novo valor, ou `None` para remover a variável.
pub type EnvChange = (String, Option<String>);

const NO_ENVIRONMENT: &str = "Escolha um ambiente para o script gravar variáveis.";
const CANCELLED: &str = "O script foi cancelado.";

/// Quando o script roda: antes do envio, ou depois da resposta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Before,
    After,
}

/// Como uma variável do ambiente guarda o valor: no cofre do sistema, ou só nesta sessão.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VaultKind {
    Keyring,
    Session,
}

/// O que um script lê, montado na thread da janela a partir do que está na tela.
pub struct ScriptPlan {
    /// `req` como o script o vê antes de mudar.
    pub request: ScriptRequest,
    /// `env` cru, com a referência do cofre no lugar do valor, em ordem de nome.
    pub env: Vec<(String, String)>,
    /// Variáveis do ambiente que guardam uma referência: a gravação nova vai para o mesmo lugar.
    pub vault: HashMap<String, VaultKind>,
    /// Valores literais de variáveis sensíveis que o script lê. Não podem aparecer em registros
    /// nem no histórico, mesmo que o script os copie para o envio.
    pub secrets: Vec<String>,
    /// Nomes marcados como secretos na tela ou no arquivo. O valor que o script grava nelas não
    /// aparece em registros, mesmo fora do cofre.
    pub secret_names: Vec<String>,
}

/// Trabalho de segundo plano: o motor e as gravações no cofre.
pub struct ScriptJob {
    pub phase: Phase,
    pub script: String,
    pub request: ScriptRequest,
    pub response: Option<ScriptResponse>,
    pub env: Vec<(String, String)>,
    pub vault: HashMap<String, VaultKind>,
    /// Sem ambiente, o motor recusa qualquer gravação em `env`.
    pub has_environment: bool,
    pub cancel: CancelHandle,
    /// Valores sensíveis que o script lê, do plano.
    pub secrets: Vec<String>,
    /// Nomes secretos do plano: o valor gravado neles é mascarado nos registros.
    pub secret_names: Vec<String>,
    /// Conhece os valores do envio, para mascarar o que o script registra. Só o de depois tem.
    pub redactor: Redactor,
}

impl ScriptJob {
    pub fn new(
        phase: Phase,
        script: String,
        plan: ScriptPlan,
        has_environment: bool,
        cancel: CancelHandle,
    ) -> Self {
        Self {
            phase,
            script,
            request: plan.request,
            response: None,
            env: plan.env,
            vault: plan.vault,
            has_environment,
            cancel,
            secrets: plan.secrets,
            secret_names: plan.secret_names,
            redactor: Redactor::new(Vec::<String>::new()),
        }
    }

    /// Depois da resposta: o script vê a resposta, e o redator do envio mascara o que registra.
    pub fn after_response(mut self, response: ScriptResponse, redactor: Redactor) -> Self {
        self.response = Some(response);
        self.redactor = redactor;
        self
    }
}

/// Falha de um script: a mensagem e a linha, quando o motor sabe onde ela está.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptFailure {
    pub message: String,
    /// Primeira linha = 1.
    pub line: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScriptTest {
    pub name: String,
    pub passed: bool,
}

/// O que um script deixou. A aba Scripts da resposta mostra tudo o que está aqui.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptReport {
    pub failure: Option<ScriptFailure>,
    pub tests: Vec<ScriptTest>,
    pub tests_truncated: bool,
    pub logs: Vec<String>,
    pub logs_truncated: bool,
    /// Avisos e falhas de gravação. Nunca traz um valor de variável.
    pub notes: Vec<String>,
}

impl ScriptReport {
    pub fn passed(&self) -> usize {
        self.tests.iter().filter(|test| test.passed).count()
    }
}

/// Resultado de `run_script`: o que o script deixou e o que o envio precisa aplicar.
pub struct ScriptResult {
    pub report: ScriptReport,
    /// Mudanças de `env`, com a referência do cofre no lugar do valor novo quando havia uma.
    pub changes: Vec<EnvChange>,
    /// `req` mudado pelo script, quando mudou. Só existe antes do envio.
    pub request: Option<ScriptRequest>,
    /// Valores que este envio não pode mostrar sem máscara: os sensíveis lidos pelo script e os
    /// que ele gravou em variável oculta (secreta, de nome sensível ou do cofre), com ou sem
    /// sucesso na gravação. Inclui os que o script sobrescreveu, restaurou ou apagou antes do
    /// fim, porque o `req` pode já ter copiado algum deles. O envio os passa ao histórico e à
    /// tela Detalhes.
    pub secrets: Vec<String>,
}

/// Os scripts do último envio de uma aba.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScriptRun {
    pub before: Option<ScriptReport>,
    pub after: Option<ScriptReport>,
}

/// Script só com espaços ou quebras de linha é vazio: não conta, não roda e não avisa. O texto não
/// é apagado; esta é a única regra, para a aba, o envio, o cURL e o ambiente.
pub fn is_blank_script(text: &str) -> bool {
    text.trim().is_empty()
}

/// Se a requisição tem algum script para rodar.
pub fn has_scripts(form: &Form) -> bool {
    !is_blank_script(&form.script_before) || !is_blank_script(&form.script_after)
}

/// `req` como o script o vê: a URL com a consulta, só os cabeçalhos ativos e o corpo como a
/// janela o guarda. Multipart, arquivo e GraphQL não têm corpo para o script.
pub fn script_request(form: &Form) -> ScriptRequest {
    ScriptRequest {
        method: form.method.clone(),
        url: form.url.clone(),
        headers: form
            .headers
            .iter()
            .filter(|row| row.enabled && !row.is_blank())
            .map(|row| (row.key.clone(), row.value.clone()))
            .collect(),
        body: script_body(form),
    }
}

fn script_body(form: &Form) -> Body {
    match form.body_kind {
        BodyKind::None => Body::Absent,
        BodyKind::Raw if form.raw_format == 0 => Body::Json(form.raw.clone()),
        BodyKind::Raw => Body::Text(form.raw.clone()),
        BodyKind::UrlEncoded => match write_rows(&form.urlencoded, "corpo urlencoded", '=') {
            Ok(text) => Body::Text(text),
            Err(_) => Body::Unavailable("corpo urlencoded inválido".to_owned()),
        },
        BodyKind::FormData => Body::Unavailable("multipart".to_owned()),
        BodyKind::Binary => Body::Unavailable("arquivo".to_owned()),
        BodyKind::GraphQl => Body::Unavailable("GraphQL".to_owned()),
    }
}

/// Copia para `edit` o que o script mudou em `req`. O que ficou igual não é tocado, e a aba e o
/// arquivo não mudam aqui: só o envio que sai. A validação do formulário fica com quem chama.
pub fn apply_script_request(
    edit: &mut Edit,
    input: &ScriptRequest,
    output: &ScriptRequest,
) -> Result<(), String> {
    let form = &mut edit.form;
    if output.method != input.method {
        let method = HttpMethod::parse(&output.method)
            .map_err(|error| format!("O script definiu um método inválido. {error}"))?;
        form.method = method.as_str().to_owned();
    }
    if output.url != input.url {
        form.params = params_from_url(&output.url, &form.params);
        form.url.clone_from(&output.url);
    }
    if output.headers != input.headers {
        // Os cabeçalhos desativados não chegam ao script; ficam depois dos que ele devolveu.
        let mut rows: Vec<Row> = output
            .headers
            .iter()
            .map(|(key, value)| Row::new(key, value))
            .collect();
        rows.extend(
            form.headers
                .iter()
                .filter(|row| !row.enabled && !row.is_blank())
                .cloned(),
        );
        form.headers = rows;
    }
    if output.body != input.body {
        apply_body(form, &output.body);
    }
    Ok(())
}

/// Linhas de `params` para uma URL nova: as ativas vêm da consulta, e as desativadas ficam.
fn params_from_url(url: &str, old: &[Row]) -> Vec<Row> {
    let mut rows: Vec<Row> = query_parts(url)
        .filter(|(key, value, _)| !key.is_empty() || !value.is_empty())
        .map(|(key, value, has_equals)| Row {
            bare: !has_equals,
            ..Row::new(key, value)
        })
        .collect();
    rows.extend(
        old.iter()
            .filter(|row| !row.enabled && !row.is_blank())
            .cloned(),
    );
    rows
}

/// No tipo raw, o texto novo é o corpo; no urlencoded, são as linhas. Sem corpo, um texto cria
/// um corpo raw, JSON se for JSON. Corpo removido volta a não ter corpo.
fn apply_body(form: &mut Form, body: &Body) {
    let kind = form.body_kind;
    match (body, kind) {
        (Body::Absent, _) => {
            form.body_kind = BodyKind::None;
            form.raw.clear();
            form.urlencoded.clear();
        }
        (Body::Json(text) | Body::Text(text), BodyKind::Raw) => form.raw.clone_from(text),
        (Body::Json(text) | Body::Text(text), BodyKind::UrlEncoded) => {
            form.urlencoded = lines_to_rows(text, '=');
        }
        (Body::Json(text) | Body::Text(text), BodyKind::None) => {
            form.body_kind = BodyKind::Raw;
            form.raw_format = usize::from(serde_json::from_str::<Value>(text).is_err());
            form.raw.clone_from(text);
        }
        // Multipart, arquivo e GraphQL não têm corpo para o script, e o motor já recusa a mudança.
        _ => {}
    }
}

/// Aplica o que o script gravou ao ambiente: troca o valor da linha ativa de mesmo nome, ou
/// cria uma. A linha desativada de mesmo nome fica como está.
pub fn apply_env_changes(form: &mut EnvForm, changes: &[EnvChange]) {
    for (name, value) in changes {
        let active = form
            .variables
            .iter()
            .position(|variable| variable.enabled && variable.name == *name);
        match (value, active) {
            (Some(value), Some(at)) => form.variables[at].value.clone_from(value),
            // Linha nova com referência do cofre nasce secreta: a referência não vira texto comum.
            (Some(value), None) => form.variables.push(Variable {
                name: name.clone(),
                value: value.clone(),
                enabled: true,
                secret: from_vault(value),
            }),
            (None, Some(at)) => {
                form.variables.remove(at);
            }
            (None, None) => {}
        }
    }
}

/// Roda o script em segundo plano, com o cofre do sistema. Nada aqui toca a janela.
pub fn run_script(job: ScriptJob) -> ScriptResult {
    run_script_with(job, store_in_vault)
}

/// Como `run_script`, com o lugar onde as gravações no cofre acontecem. A janela usa o cofre do
/// sistema; os testes usam um cofre de teste, sem o keyring.
pub fn run_script_with(
    job: ScriptJob,
    mut write: impl FnMut(VaultKind, &str, &str) -> Result<String, String>,
) -> ScriptResult {
    let cancel = job.cancel.clone();
    let hooks = Hooks {
        cancelled: Box::new(move || cancel.is_cancelled()),
        variable_error: if job.has_environment {
            variable_name_error
        } else {
            no_environment
        },
    };
    let outcome = myhttp_script::run(
        &job.script,
        &job.env,
        &job.request,
        job.response.as_ref(),
        Limits::default(),
        hooks,
    );

    let mut report = ScriptReport::default();
    if let Some(error) = outcome.error {
        let message = if job.cancel.is_cancelled() {
            CANCELLED.to_owned()
        } else {
            error.message
        };
        report.failure = Some(ScriptFailure {
            message,
            line: error.line,
        });
    }
    report.tests = outcome
        .tests
        .into_iter()
        .map(|test| ScriptTest {
            name: test.name,
            passed: test.passed,
        })
        .collect();
    report.tests_truncated = outcome.tests_truncated;
    report.logs = outcome.logs;
    report.logs_truncated = outcome.logs_truncated;

    // Valores gravados em variável oculta. Entram na máscara antes da gravação, para que uma
    // falha do cofre não deixe o valor aparecer nos registros. Também entram os descartados do
    // motor: os que um "antes" que falhou escreveu, porque a mensagem de erro pode citá-los, e
    // os que foram sobrescritos, restaurados ou apagados no script, em qualquer fase. Nenhum
    // deles vai para `changes`, então nunca chega ao cofre nem ao arquivo.
    let mut hidden_values: Vec<String> = outcome
        .discarded
        .iter()
        .filter(|(name, value)| !value.is_empty() && hidden(name, &job.secret_names, &job.vault))
        .map(|(_, value)| value.clone())
        .collect();
    let mut vault_errors = Vec::new();
    let mut changes = Vec::new();
    for (name, value) in outcome.env {
        let Some(value) = value else {
            changes.push((name, None));
            continue;
        };
        if !value.is_empty() && hidden(&name, &job.secret_names, &job.vault) {
            hidden_values.push(value.clone());
        }
        match job.vault.get(&name).copied() {
            Some(kind) if can_save(&value) => match write(kind, &name, &value) {
                Ok(reference) => changes.push((name, Some(reference))),
                Err(message) => vault_errors.push(format!(
                    "A variável \"{name}\" não foi gravada no cofre: {message}"
                )),
            },
            _ => changes.push((name, Some(value))),
        }
    }

    let mut request = outcome.request;
    if let (Phase::Before, Some(message)) = (job.phase, vault_errors.first()) {
        // Antes do envio, uma gravação que falha cancela tudo: nada é enviado nem gravado.
        report.failure = Some(ScriptFailure {
            message: message.clone(),
            line: None,
        });
        changes.clear();
        request = None;
    } else {
        report.notes.extend(vault_errors);
    }

    // O redator do envio ainda não conhece os valores que este script acabou de guardar, nem os
    // sensíveis que ele leu do ambiente da tela.
    let mut secrets = job.secrets;
    secrets.extend(hidden_values);
    secrets.sort();
    secrets.dedup();
    let redactor = job.redactor.with(secrets.clone());
    if let Some(failure) = &mut report.failure {
        failure.message = redactor.redact_text(&failure.message);
    }
    report.tests = report
        .tests
        .into_iter()
        .map(|test| ScriptTest {
            name: redactor.redact_text(&test.name),
            passed: test.passed,
        })
        .collect();
    report.logs = redact_all(report.logs, &redactor);
    report.notes = redact_all(report.notes, &redactor);

    ScriptResult {
        report,
        changes,
        request,
        secrets,
    }
}

fn redact_all(texts: Vec<String>, redactor: &Redactor) -> Vec<String> {
    texts
        .into_iter()
        .map(|text| redactor.redact_text(&text))
        .collect()
}

fn no_environment(_name: &str) -> Option<String> {
    Some(NO_ENVIRONMENT.to_owned())
}

/// Variável cujo valor não pode aparecer nos registros: do cofre, marcada como secreta ou de
/// nome sensível, mesmo fora do cofre.
fn hidden(name: &str, secret_names: &[String], vault: &HashMap<String, VaultKind>) -> bool {
    vault.contains_key(name)
        || secret_names.iter().any(|secret| secret == name)
        || sensitive_name(name)
}

/// Guarda o valor novo no lugar da referência antiga. A mensagem de erro não traz o valor.
fn store_in_vault(kind: VaultKind, name: &str, value: &str) -> Result<String, String> {
    match kind {
        VaultKind::Keyring => {
            let keyring = shared_keyring().map_err(|error| error.to_string())?;
            let label = format!("myhttp · variável {name}");
            save_literal(&*keyring, value, &label).map_err(|error| error.message)
        }
        VaultKind::Session => save_session(value).map_err(|error| error.message),
    }
}

impl Store {
    /// O que o script lê de `req` e `env`, com o ambiente e as variáveis que a janela mostra. O
    /// ambiente é o de `screen`, e não o ativo: o envio segue o que estava ativo no clique.
    pub fn script_plan(&self, edit: &Edit, screen: &Screen) -> Result<ScriptPlan, String> {
        let scopes = self.scopes(
            edit.slot,
            edit.collection_id.as_deref(),
            edit.base.as_ref(),
            screen,
        )?;
        // Uma referência do cofre pode estar só na tela ou só no arquivo: nos dois casos ela
        // continua do cofre, para o valor novo não ir para o arquivo em texto claro.
        let saved = screen
            .environment_slot
            .and_then(|slot| self.workspace().environments.get(slot))
            .map(env_form);
        // A tela vence o arquivo no tipo de cofre: a primeira referência que aparece para um nome
        // é a da tela. Se a tela tem só um valor literal, o nome não tem tipo nela, e a referência
        // do arquivo continua valendo, para o valor novo não ir para o arquivo em texto claro.
        let mut vault = HashMap::new();
        let mut secrets = Vec::new();
        let mut secret_names = Vec::new();
        for form in screen.environment.iter().chain(saved.iter()) {
            for variable in form.variables.iter().filter(|variable| variable.enabled) {
                if variable.secret {
                    secret_names.push(variable.name.clone());
                }
                let kind = if from_session(&variable.value) {
                    Some(VaultKind::Session)
                } else if from_vault(&variable.value) {
                    Some(VaultKind::Keyring)
                } else {
                    None
                };
                match kind {
                    Some(kind) => {
                        vault.entry(variable.name.clone()).or_insert(kind);
                    }
                    None if variable.secret && !variable.value.is_empty() => {
                        secrets.push(variable.value.clone());
                    }
                    None => {}
                }
            }
        }
        // O que o script lê de `env`, em qualquer escopo: o nome sensível, sem referência do cofre.
        let env = scopes.script_env();
        secrets.extend(
            env.iter()
                .filter(|(name, value)| {
                    sensitive_name(name) && !from_vault(value) && !value.is_empty()
                })
                .map(|(_, value)| value.clone()),
        );
        Ok(ScriptPlan {
            request: script_request(&edit.form),
            env,
            vault,
            secrets,
            secret_names,
        })
    }

    /// Grava no arquivo o que o script mudou, sobre o ambiente salvo. Edições que ainda estão
    /// só na tela não entram: quem as grava é o salvamento do ambiente.
    pub fn save_script_env(&mut self, slot: usize, changes: &[EnvChange]) -> Result<(), String> {
        let saved = self
            .workspace()
            .environments
            .get(slot)
            .ok_or("Ambiente não encontrado.")?;
        let mut form = env_form(saved);
        apply_env_changes(&mut form, changes);
        self.save_environment(Some(slot), &form, Active::Keep)
            .map(|_| ())
    }

    /// Nomes que a requisição vence no ambiente. Um valor gravado no ambiente não vale para eles.
    pub fn shadowed_names(&self, edit: &Edit, screen: &Screen, names: &[&str]) -> Vec<String> {
        self.scopes(
            edit.slot,
            edit.collection_id.as_deref(),
            edit.base.as_ref(),
            screen,
        )
        .map_or_else(|_| Vec::new(), |scopes| scopes.shadowed(names))
    }
}
