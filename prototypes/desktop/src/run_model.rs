//! Execução de coleções na janela, sem GPUI: as requisições marcadas, o workspace e o plano, o que
//! cada aviso de progresso muda na tabela, o resumo e os formatos do relatório.
//!
//! Tudo aqui é função pura ou dado: a tela e a thread de envio ficam em `run_tab.rs`.

use std::{collections::BTreeSet, ffi::OsStr, path::Path, sync::Arc};

use myhttp_core::Workspace;
use myhttp_runner::{
    DataSet, ErrorPolicy, Plan, Progress, Report, Review, StepReport, StepStatus, review,
    run_with_progress, to_junit,
};
use myhttp_secrets::SecretResolver;
use myhttp_transport::CancelHandle;

use crate::{
    live_http::{self, WindowSender},
    network::{Network, PersistOnDrop},
    store::{EnvForm, NodeRef, apply_env_form, new_environment, new_id},
};

/// Linhas da tabela desenhadas de uma vez. O relatório salvo traz todas.
pub const SHOWN_ROWS: usize = 200;

/// Uma requisição da lista, na ordem da árvore.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub request_id: String,
    pub name: String,
    /// Envio de arquivo ou multipart: o motor não prepara esse tipo, e a etapa falha com aviso.
    pub upload: bool,
}

/// Dados de teste lidos de um arquivo. Só a contagem aparece na tela.
pub struct LoadedData {
    pub name: String,
    pub dataset: DataSet,
}

/// Coleção e pasta do nó; a raiz da coleção tem caminho vazio. Requisição não executa.
pub fn scope(node: &NodeRef) -> Option<(&str, &str)> {
    match node {
        NodeRef::Collection(id) => Some((id, "")),
        NodeRef::Folder { collection, path } => Some((collection, path)),
        NodeRef::Request(_) => None,
    }
}

/// Requisições do nó na ordem do plano, com nome e se são de upload. Vazio se o nó não existe.
pub fn listed_steps(workspace: &Workspace, node: &NodeRef) -> Vec<Listed> {
    let Some((collection, folder)) = scope(node) else {
        return Vec::new();
    };
    let Ok(plan) = Plan::from_folder(workspace, collection, folder) else {
        return Vec::new();
    };
    let requests = workspace
        .collections
        .iter()
        .find(|item| item.id == collection)
        .map(|item| item.requests.as_slice())
        .unwrap_or_default();
    plan.steps
        .into_iter()
        .map(|step| {
            let request = requests
                .iter()
                .find(|request| request.id == step.request_id);
            Listed {
                name: request.map_or_else(|| step.request_id.clone(), |item| item.name.clone()),
                upload: request.is_some_and(|item| item.upload.is_some()),
                request_id: step.request_id,
            }
        })
        .collect()
}

/// Workspace da execução: o que está salvo, com o ambiente da tela no lugar do arquivo. Devolve o
/// workspace e o ID do ambiente do plano. Um ambiente nunca salvo ganha um ID próprio, porque ID
/// vazio quer dizer "sem ambiente" no plano.
pub fn execution_workspace(
    saved: &Workspace,
    environment: Option<(Option<usize>, &EnvForm)>,
) -> Result<(Workspace, String), String> {
    let mut workspace = saved.clone();
    let Some((slot, form)) = environment else {
        return Ok((workspace, String::new()));
    };
    let mut environment = match slot {
        Some(index) => {
            let original = saved
                .environments
                .get(index)
                .ok_or("O ambiente não existe mais no arquivo.")?;
            apply_env_form(original, form)?
        }
        None => apply_env_form(&new_environment(), form)?,
    };
    let id = match slot {
        Some(index) => {
            workspace.environments[index] = environment.clone();
            environment.id
        }
        None => {
            environment.id = new_id();
            workspace.environments.push(environment.clone());
            environment.id
        }
    };
    Ok((workspace, id))
}

/// Plano da execução: as requisições não desmarcadas, na ordem da árvore, com o ambiente, a
/// política de erro e os dados.
pub fn build_plan(
    workspace: &Workspace,
    node: &NodeRef,
    skipped: &BTreeSet<String>,
    environment: &str,
    on_error: ErrorPolicy,
    data: Option<&DataSet>,
) -> Result<Plan, String> {
    let (collection, folder) = scope(node).ok_or("Só coleções e pastas podem ser executadas.")?;
    let mut plan = Plan::from_folder(workspace, collection, folder).map_err(|e| e.to_string())?;
    plan.steps
        .retain(|step| !skipped.contains(&step.request_id));
    if plan.steps.is_empty() {
        return Err("Marque pelo menos uma requisição.".to_owned());
    }
    plan.environment = environment.to_owned();
    plan.on_error = on_error;
    plan.data = data.cloned();
    Ok(plan)
}

/// Quantas iterações o plano terá: uma por linha de dados, ou uma sem dados.
pub fn iteration_count(plan: &Plan) -> usize {
    plan.data.as_ref().map_or(1, |data| data.rows().len())
}

/// Lê um arquivo de dados pela extensão. Os erros citam a linha, nunca o conteúdo.
pub fn parse_data(name: &str, extension: Option<&str>, bytes: &[u8]) -> Result<LoadedData, String> {
    let dataset = match extension.map(str::to_ascii_lowercase).as_deref() {
        Some("csv") => DataSet::from_csv(bytes),
        Some("json") => DataSet::from_json(bytes),
        _ => return Err("Escolha um arquivo .csv ou .json.".to_owned()),
    }
    .map_err(|error| error.to_string())?;
    Ok(LoadedData {
        name: name.to_owned(),
        dataset,
    })
}

/// Lê o arquivo escolhido. Chamada fora da thread da janela.
pub fn read_data(path: &Path) -> Result<LoadedData, String> {
    let bytes = std::fs::read(path)
        .map_err(|error| format!("Não foi possível ler o arquivo de dados: {error}"))?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    parse_data(&name, path.extension().and_then(OsStr::to_str), &bytes)
}

/// O que a tabela mostra de uma etapa.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cell {
    Waiting,
    Sending,
    Done(Outcome),
}

/// O resultado de uma etapa executada, sem textos. Os textos só existem no relatório final.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub status: StepStatus,
    pub http_status: Option<u16>,
    pub latency_ms: Option<u64>,
    pub tests_passed: usize,
    pub tests_total: usize,
}

/// Uma linha por iteração e etapa, na ordem da execução.
#[derive(Debug, PartialEq, Eq)]
pub struct Grid {
    steps: usize,
    cells: Vec<Cell>,
}

/// Contagens de uma tabela.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Counts {
    pub sent: usize,
    pub failed: usize,
    pub not_executed: usize,
    /// Esperando ou enviando.
    pub pending: usize,
}

impl Grid {
    pub fn new(iterations: usize, steps: usize) -> Self {
        Self {
            steps,
            cells: vec![Cell::Waiting; iterations * steps],
        }
    }

    /// A tabela de um relatório terminado. Sem etapas, a tabela fica vazia.
    pub fn from_report(report: &Report) -> Self {
        let steps = report
            .iterations
            .first()
            .map_or(0, |iteration| iteration.steps.len());
        let cells = report
            .iterations
            .iter()
            .flat_map(|iteration| &iteration.steps)
            .map(|step| Cell::Done(outcome_of(step)))
            .collect();
        Self { steps, cells }
    }

    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// Etapa `index` (começando em zero) da linha, com a iteração e a etapa em base 0.
    pub fn cell(&self, iteration: usize, step: usize) -> Option<Cell> {
        self.cells.get(iteration * self.steps + step).copied()
    }

    /// Aplica um aviso de progresso. Aviso fora da grade é ignorado.
    pub fn apply(&mut self, progress: Progress) {
        match progress {
            Progress::Started { iteration, step } => {
                self.set(iteration, step, Cell::Sending);
            }
            Progress::Finished {
                iteration,
                step,
                status,
                http_status,
                latency_ms,
                tests_passed,
                tests_total,
            } => self.set(
                iteration,
                step,
                Cell::Done(Outcome {
                    status,
                    http_status,
                    latency_ms,
                    tests_passed,
                    tests_total,
                }),
            ),
        }
    }

    /// Posições de 1 em diante, como o progresso as manda.
    fn set(&mut self, iteration: usize, step: usize, cell: Cell) {
        let Some(index) = iteration
            .checked_sub(1)
            .zip(step.checked_sub(1))
            .map(|(iteration, step)| iteration * self.steps + step)
            .filter(|index| *index < self.cells.len())
        else {
            return;
        };
        self.cells[index] = cell;
    }

    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for cell in &self.cells {
            match cell {
                Cell::Waiting | Cell::Sending => counts.pending += 1,
                Cell::Done(outcome) => match outcome.status {
                    StepStatus::Sent => counts.sent += 1,
                    StepStatus::Failed => counts.failed += 1,
                    StepStatus::NotExecuted => counts.not_executed += 1,
                },
            }
        }
        counts
    }
}

/// O resultado de uma etapa do relatório, com os testes das duas fases somados.
fn outcome_of(step: &StepReport) -> Outcome {
    let (tests_passed, tests_total) = step
        .script_before
        .iter()
        .chain(step.script_after.iter())
        .flat_map(|script| &script.tests)
        .fold((0, 0), |(passed, total), test| {
            (passed + usize::from(test.passed), total + 1)
        });
    Outcome {
        status: step.status,
        http_status: step.http_status,
        latency_ms: step.latency_ms,
        tests_passed,
        tests_total,
    }
}

/// O texto de uma célula. Cada estado tem palavra própria, não só cor.
pub fn cell_text(cell: Cell) -> String {
    match cell {
        Cell::Waiting => "Aguardando".to_owned(),
        Cell::Sending => "Enviando…".to_owned(),
        Cell::Done(outcome) => {
            let mut parts = vec![
                match outcome.status {
                    StepStatus::Sent => "Enviada",
                    StepStatus::Failed => "Falhou",
                    StepStatus::NotExecuted => "Não executada",
                }
                .to_owned(),
            ];
            if let Some(status) = outcome.http_status {
                parts.push(format!("HTTP {status}"));
            }
            if let Some(latency) = outcome.latency_ms {
                parts.push(duration_text(latency));
            }
            if outcome.tests_total > 0 {
                parts.push(format!(
                    "testes {}/{}",
                    outcome.tests_passed, outcome.tests_total
                ));
            }
            parts.join(" · ")
        }
    }
}

/// Duração em milissegundos ou segundos, com vírgula decimal como no resto da janela.
pub fn duration_text(milliseconds: u64) -> String {
    if milliseconds < 1000 {
        format!("{milliseconds} ms")
    } else {
        format!("{:.2} s", milliseconds as f64 / 1000.).replace('.', ",")
    }
}

/// Linha de resumo. A parte de pendentes só aparece enquanto há etapas em andamento.
pub fn summary_text(counts: &Counts, elapsed_ms: u64) -> String {
    let mut text = format!(
        "Enviadas: {} · Falharam: {} · Não executadas: {} · Tempo: {}",
        counts.sent,
        counts.failed,
        counts.not_executed,
        duration_text(elapsed_ms)
    );
    if counts.pending > 0 {
        text.push_str(&format!(" · Em andamento: {}", counts.pending));
    }
    text
}

/// Formatos de relatório que a janela salva.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Json,
    JUnit,
}

impl Format {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Json => "relatorio.json",
            Self::JUnit => "relatorio.xml",
        }
    }

    /// O mesmo texto que o `myhttp-engine run` grava. Os textos do relatório já vêm mascarados.
    pub fn encode(self, report: &Report) -> Result<String, String> {
        match self {
            Self::Json => serde_json::to_string_pretty(report).map_err(|error| error.to_string()),
            Self::JUnit => Ok(to_junit(report)),
        }
    }
}

/// Nome de cada etapa do plano, na ordem dele. Usado enquanto o relatório não chegou.
pub fn plan_names(plan: &Plan, listed: &[Listed]) -> Vec<String> {
    plan.steps
        .iter()
        .map(|step| {
            listed
                .iter()
                .find(|item| item.request_id == step.request_id)
                .map_or_else(|| step.request_id.clone(), |item| item.name.clone())
        })
        .collect()
}

/// Problemas que a revisão aponta, cada um com a etapa. A revisão não traz valores.
pub fn problems(review: &Review) -> Vec<String> {
    review
        .steps
        .iter()
        .enumerate()
        .filter_map(|(index, step)| {
            step.problem
                .as_ref()
                .map(|problem| format!("Etapa {}, {}: {problem}", index + 1, step.name))
        })
        .collect()
}

/// Revisão do plano, para a prévia da tela.
pub fn preview(plan: &Plan, workspace: &Workspace) -> Result<Review, String> {
    review(plan, workspace).map_err(|error| error.to_string())
}

/// Executa o plano pelo cliente da janela, com o mesmo proxy, certificados, cookies e limites do
/// envio normal. Bloqueia até o fim ou o cancelamento: chame fora da thread da interface. Os
/// cookies são gravados ao fim, também no cancelamento.
pub fn execute(
    plan: &Plan,
    workspace: &Workspace,
    resolver: &SecretResolver,
    network: &Arc<Network>,
    cancel: &CancelHandle,
    progress: &mut dyn FnMut(Progress),
) -> Result<Report, String> {
    let _cookies = PersistOnDrop(Arc::clone(network));
    let clients = network.clients().map_err(|error| error.to_string())?;
    let sender = WindowSender {
        runtime: live_http::runtime()?,
        client: clients.limited,
    };
    run_with_progress(plan, workspace, resolver, &sender, cancel, progress)
        .map_err(|error| error.to_string())
}

/// Nova identificação de execução. Um aviso de uma execução antiga não mexe na atual.
pub fn next_serial() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod tests;
