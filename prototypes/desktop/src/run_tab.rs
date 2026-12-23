//! Aba "Executar" de uma coleção ou pasta: prepara a execução, mostra o progresso por requisição e
//! iteração, o resumo e o relatório. A lógica sem GPUI fica em `run_model.rs`.
//!
//! A execução roda numa thread própria e manda avisos para a janela por um `Mutex`, lido a cada
//! 60 ms. O cancelamento usa o `CancelHandle`; fechar a aba ou a janela também cancela.

use std::{
    collections::BTreeSet,
    path::PathBuf,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    thread,
    time::{Duration, Instant},
};

use gpui_kit::{component::checkbox::Checkbox, prelude::*, *};
use myhttp_core::Workspace;
use myhttp_runner::{
    CheckReport, ErrorPolicy, Plan, Progress, Report, Review, ScriptReport, StepReport,
};
use myhttp_transport::CancelHandle;

use crate::{
    TabKey, Workbench, action,
    body::pick_file,
    control,
    run_model::{
        Format, Grid, Listed, LoadedData, SHOWN_ROWS, build_plan, cell_text, execute,
        execution_workspace, iteration_count, listed_steps, next_serial, plan_names, preview,
        problems, read_data, summary_text,
    },
    store::{MovedFolder, NodeRef, shared_vault},
    tab_button,
    theme::*,
};

const POLL_INTERVAL: Duration = Duration::from_millis(60);

/// A aba de execução. Só uma existe: outra coleção reaproveita a aba, quando nada roda nela.
pub struct RunTab {
    serial: u64,
    /// Coleção ou pasta, do jeito que a tela a nomeia.
    kind: &'static str,
    name: String,
    /// `None` quando a coleção ou pasta foi excluída enquanto a aba estava aberta.
    node: Option<NodeRef>,
    listed: Vec<Listed>,
    skipped: BTreeSet<String>,
    without_environment: bool,
    on_error: ErrorPolicy,
    data: Option<LoadedData>,
    /// Muda a cada escolha ou remoção de arquivo; uma leitura antiga não vale mais.
    data_ticket: u64,
    loading_data: bool,
    data_error: Option<String>,
    /// Revisão do plano como ficaria agora, ou o motivo de não haver plano.
    preview: Result<Review, String>,
    notice: Option<String>,
    /// Linha escolhida para os detalhes, como (iteração, etapa) a partir de zero.
    selected: Option<(usize, usize)>,
    phase: Phase,
}

enum Phase {
    Preparing,
    Running(Live),
    Finished(Done),
    /// Falha que impediu o envio de começar ou de terminar o relatório.
    Failed(String),
}

struct Live {
    started: Instant,
    grid: Grid,
    names: Vec<String>,
    cancel: CancelHandle,
    cancelling: bool,
}

impl Drop for Live {
    /// Fechar a aba ou a janela no meio de uma execução a cancela.
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Done {
    report: Report,
    grid: Grid,
    elapsed: Duration,
}

/// O que a thread de envio deixa para a janela.
#[derive(Default)]
struct Shared {
    events: Vec<Progress>,
    outcome: Option<Result<Report, String>>,
}

fn lock(shared: &Mutex<Shared>) -> MutexGuard<'_, Shared> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RunTab {
    fn new(node: NodeRef, kind: &'static str, name: String) -> Self {
        Self {
            serial: next_serial(),
            kind,
            name,
            node: Some(node),
            listed: Vec::new(),
            skipped: BTreeSet::new(),
            without_environment: false,
            on_error: ErrorPolicy::Stop,
            data: None,
            data_ticket: 0,
            loading_data: false,
            data_error: None,
            preview: Err("Preparando a execução.".to_owned()),
            notice: None,
            selected: None,
            phase: Phase::Preparing,
        }
    }

    fn running(&self) -> bool {
        matches!(self.phase, Phase::Running(_))
    }

    /// Pode trocar as opções: só enquanto nada roda.
    fn editable(&self) -> bool {
        !self.running()
    }
}

impl Workbench {
    /// Abre a aba de execução da coleção ou pasta. Com outra execução em curso, só mostra a aba.
    pub fn open_run(&mut self, node: NodeRef, cx: &mut Context<Self>) {
        if self.run_tab.as_ref().is_some_and(RunTab::running) {
            self.open_tab(TabKey::Run, cx);
            if let Some(tab) = self.run_tab.as_mut() {
                tab.notice = Some(
                    "Cancele a execução em curso antes de executar outra coleção ou pasta."
                        .to_owned(),
                );
            }
            cx.notify();
            return;
        }
        let Some(name) = self.store.node_name(&node) else {
            self.save_error = Some("A pasta ou coleção não existe mais.".to_owned());
            cx.notify();
            return;
        };
        let kind = if matches!(node, NodeRef::Folder { .. }) {
            "pasta"
        } else {
            "coleção"
        };
        self.run_tab = Some(RunTab::new(node, kind, name));
        self.open_tab(TabKey::Run, cx);
    }

    /// Nome da aba na barra de abas.
    pub fn run_tab_name(&self) -> String {
        self.run_tab
            .as_ref()
            .map_or_else(|| "Executar".to_owned(), |tab| tab.name.clone())
    }

    /// Recalcula a lista e a revisão com o que está salvo e com o ambiente da tela. Chamada ao
    /// abrir a aba e a cada mudança de opção.
    pub fn run_refresh(&mut self, cx: &App) {
        let Some(tab) = self.run_tab.as_ref() else {
            return;
        };
        if tab.running() {
            return;
        }
        let listed = tab
            .node
            .as_ref()
            .map(|node| listed_steps(self.store.workspace(), node))
            .unwrap_or_default();
        let name = tab
            .node
            .as_ref()
            .and_then(|node| self.store.node_name(node));
        let revision = self
            .run_inputs(tab, cx)
            .and_then(|(workspace, plan)| preview(&plan, &workspace));
        let Some(tab) = self.run_tab.as_mut() else {
            return;
        };
        tab.listed = listed;
        tab.preview = revision;
        if let Some(name) = name {
            tab.name = name;
        }
        tab.selected = None;
        tab.skipped
            .retain(|id| tab.listed.iter().any(|item| &item.request_id == id));
    }

    /// Workspace e plano da execução agora: o salvo, com o ambiente da tela e as opções da aba.
    fn run_inputs(&self, tab: &RunTab, cx: &App) -> Result<(Workspace, Plan), String> {
        let node = tab
            .node
            .as_ref()
            .ok_or("A pasta ou coleção não existe mais.")?;
        let environment = match self.active_environment {
            Some(id) if !tab.without_environment => {
                Some((self.environments[id].slot, self.environments[id].form(cx)))
            }
            _ => None,
        };
        let (workspace, environment_id) = execution_workspace(
            self.store.workspace(),
            environment.as_ref().map(|(slot, form)| (*slot, form)),
        )?;
        let plan = build_plan(
            &workspace,
            node,
            &tab.skipped,
            &environment_id,
            tab.on_error,
            tab.data.as_ref().map(|data| &data.dataset),
        )?;
        Ok((workspace, plan))
    }

    /// Começa a execução com o que está na tela. Erros de preparo ficam na faixa da aba.
    pub fn run_start(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.run_tab.as_ref() else {
            return;
        };
        if tab.running() {
            return;
        }
        let inputs = self.run_inputs(tab, cx);
        let (workspace, plan) = match inputs {
            Ok(inputs) => inputs,
            Err(error) => {
                if let Some(tab) = self.run_tab.as_mut() {
                    tab.notice = Some(error);
                }
                cx.notify();
                return;
            }
        };
        let Some(tab) = self.run_tab.as_mut() else {
            return;
        };
        let serial = tab.serial;
        tab.notice = None;
        tab.selected = None;
        let live = Live {
            started: Instant::now(),
            grid: Grid::new(iteration_count(&plan), plan.steps.len()),
            names: plan_names(&plan, &tab.listed),
            cancel: CancelHandle::new(),
            cancelling: false,
        };
        let cancel = live.cancel.clone();
        tab.phase = Phase::Running(live);

        let shared = Arc::new(Mutex::new(Shared::default()));
        let network = Arc::clone(&self.network.state);
        {
            let shared = Arc::clone(&shared);
            thread::spawn(move || {
                let outcome = match shared_vault() {
                    Ok(vault) => {
                        let mut progress = |event: Progress| lock(&shared).events.push(event);
                        execute(&plan, &workspace, &vault, &network, &cancel, &mut progress)
                    }
                    Err(error) => Err(error.to_string()),
                };
                lock(&shared).outcome = Some(outcome);
            });
        }
        let poll = Arc::clone(&shared);
        cx.spawn(async move |view, cx| {
            loop {
                cx.background_executor().timer(POLL_INTERVAL).await;
                let (events, outcome) = {
                    let mut shared = lock(&poll);
                    (std::mem::take(&mut shared.events), shared.outcome.take())
                };
                let finished = outcome.is_some();
                let current = view
                    .update(cx, move |this, cx| {
                        this.run_apply(serial, events, outcome, cx)
                    })
                    .unwrap_or(false);
                if finished || !current {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
    }

    /// Aplica os avisos e, no fim, o relatório. Devolve se a espera deve continuar.
    fn run_apply(
        &mut self,
        serial: u64,
        events: Vec<Progress>,
        outcome: Option<Result<Report, String>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(tab) = self.run_tab.as_mut() else {
            return false;
        };
        if tab.serial != serial {
            return false;
        }
        let Phase::Running(live) = &mut tab.phase else {
            return false;
        };
        for event in events {
            live.grid.apply(event);
        }
        let Some(outcome) = outcome else {
            cx.notify();
            return true;
        };
        let elapsed = live.started.elapsed();
        tab.phase = match outcome {
            Ok(report) => {
                let grid = Grid::from_report(&report);
                Phase::Finished(Done {
                    report,
                    grid,
                    elapsed,
                })
            }
            Err(error) => Phase::Failed(error),
        };
        cx.notify();
        false
    }

    /// Pede o cancelamento. A tela continua até o relatório parcial chegar.
    pub fn run_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.run_tab.as_mut()
            && let Phase::Running(live) = &mut tab.phase
        {
            live.cancel.cancel();
            live.cancelling = true;
        }
        cx.notify();
    }

    /// Marca ou desmarca uma requisição. Desmarcada, ela sai do plano.
    pub fn run_toggle(&mut self, request_id: &str, cx: &mut Context<Self>) {
        let Some(tab) = self.run_tab.as_mut() else {
            return;
        };
        if !tab.editable() {
            return;
        }
        if !tab.skipped.remove(request_id) {
            tab.skipped.insert(request_id.to_owned());
        }
        self.run_refresh(cx);
        cx.notify();
    }

    /// Marca ou desmarca todas as requisições da lista.
    pub fn run_select_all(&mut self, selected: bool, cx: &mut Context<Self>) {
        let Some(tab) = self.run_tab.as_mut() else {
            return;
        };
        if !tab.editable() {
            return;
        }
        tab.skipped = if selected {
            BTreeSet::new()
        } else {
            tab.listed
                .iter()
                .map(|item| item.request_id.clone())
                .collect()
        };
        self.run_refresh(cx);
        cx.notify();
    }

    pub fn run_set_policy(&mut self, policy: ErrorPolicy, cx: &mut Context<Self>) {
        if let Some(tab) = self.run_tab.as_mut()
            && tab.editable()
        {
            tab.on_error = policy;
        }
        self.run_refresh(cx);
        cx.notify();
    }

    pub fn run_set_without_environment(&mut self, without: bool, cx: &mut Context<Self>) {
        if let Some(tab) = self.run_tab.as_mut()
            && tab.editable()
        {
            tab.without_environment = without;
        }
        self.run_refresh(cx);
        cx.notify();
    }

    /// Escolhe o arquivo de dados. A leitura é feita fora da janela.
    pub fn run_choose_data(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.run_tab.as_ref() else {
            return;
        };
        if !tab.editable() {
            return;
        }
        let serial = tab.serial;
        pick_file(cx, move |this, path, cx| {
            this.run_read_data(serial, path, cx)
        });
    }

    fn run_read_data(&mut self, serial: u64, path: PathBuf, cx: &mut Context<Self>) {
        let Some(tab) = self.run_tab.as_mut() else {
            return;
        };
        if tab.serial != serial {
            return;
        }
        tab.data_ticket += 1;
        tab.loading_data = true;
        tab.data_error = None;
        let ticket = tab.data_ticket;
        cx.spawn(async move |view, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move { read_data(&path) })
                .await;
            let _ = view.update(cx, move |this, cx| {
                this.run_data_read(serial, ticket, loaded, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn run_data_read(
        &mut self,
        serial: u64,
        ticket: u64,
        loaded: Result<LoadedData, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self.run_tab.as_mut() else {
            return;
        };
        if tab.serial != serial || tab.data_ticket != ticket {
            return;
        }
        tab.loading_data = false;
        match loaded {
            Ok(data) => {
                tab.data = Some(data);
                tab.data_error = None;
            }
            Err(error) => {
                tab.data = None;
                tab.data_error = Some(error);
            }
        }
        self.run_refresh(cx);
        cx.notify();
    }

    /// Tira o arquivo de dados; uma leitura que ainda está no caminho é descartada.
    pub fn run_remove_data(&mut self, cx: &mut Context<Self>) {
        let Some(tab) = self.run_tab.as_mut() else {
            return;
        };
        if !tab.editable() {
            return;
        }
        tab.data = None;
        tab.data_ticket += 1;
        tab.loading_data = false;
        tab.data_error = None;
        self.run_refresh(cx);
        cx.notify();
    }

    /// Escolhe a linha que mostra os detalhes. Só depois do fim há detalhes.
    pub fn run_select(&mut self, iteration: usize, step: usize, cx: &mut Context<Self>) {
        if let Some(tab) = self.run_tab.as_mut() {
            tab.selected = Some((iteration, step));
        }
        cx.notify();
    }

    /// Volta a tela para a preparação. As opções ficam como estavam.
    pub fn run_again(&mut self, cx: &mut Context<Self>) {
        if let Some(tab) = self.run_tab.as_mut()
            && !tab.running()
        {
            tab.phase = Phase::Preparing;
            tab.selected = None;
        }
        self.run_refresh(cx);
        cx.notify();
    }

    /// Salva o relatório terminado no formato pedido.
    pub fn run_save_report(&mut self, format: Format, cx: &mut Context<Self>) {
        let Some(tab) = self.run_tab.as_ref() else {
            return;
        };
        let Phase::Finished(done) = &tab.phase else {
            return;
        };
        let report = done.report.clone();
        let serial = tab.serial;
        let directory = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&directory, Some(format.file_name()));
        cx.spawn(async move |view, cx| {
            let outcome = match receiver.await {
                Ok(Ok(Some(path))) => {
                    cx.background_executor()
                        .spawn(async move {
                            format.encode(&report).and_then(|text| {
                                std::fs::write(&path, text)
                                    .map(|()| format!("Relatório salvo em {}", path.display()))
                                    .map_err(|error| {
                                        format!("Não foi possível salvar o relatório: {error}")
                                    })
                            })
                        })
                        .await
                }
                Ok(Ok(None)) => return,
                Ok(Err(error)) => Err(format!("Não foi possível escolher o arquivo: {error}")),
                Err(_) => Err("O seletor de arquivo foi fechado sem resposta.".to_owned()),
            };
            let _ = view.update(cx, move |this, cx| {
                if let Some(tab) = this.run_tab.as_mut()
                    && tab.serial == serial
                {
                    tab.notice = Some(outcome.unwrap_or_else(|error| error));
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Acompanha uma pasta movida ou excluída: a aba segue o caminho novo, ou perde a coleção.
    pub fn run_follow_change(&mut self, moved: Option<&MovedFolder>) {
        let Some(tab) = self.run_tab.as_mut() else {
            return;
        };
        if let (Some(NodeRef::Folder { collection, path }), Some(moved)) =
            (tab.node.as_mut(), moved)
            && let Some((to_collection, to_path)) = moved.relocate(collection, path)
        {
            *collection = to_collection;
            *path = to_path;
        }
        if tab
            .node
            .as_ref()
            .is_some_and(|node| self.store.node_name(node).is_none())
        {
            tab.node = None;
        }
    }

    /// Nomes das requisições marcadas que têm alteração não salva na aba dela.
    fn run_unsaved(&self, tab: &RunTab) -> Vec<String> {
        let selected: Vec<&Listed> = tab
            .listed
            .iter()
            .filter(|item| !tab.skipped.contains(&item.request_id))
            .collect();
        self.drafts
            .iter()
            .filter(|draft| draft.unsaved())
            .filter_map(|draft| {
                selected
                    .iter()
                    .find(|item| item.request_id == draft.request_id)
                    .map(|item| item.name.clone())
            })
            .collect()
    }

    pub fn run_editor(&self, cx: &Context<Self>) -> Stateful<Div> {
        let page = match self.run_tab.as_ref() {
            Some(tab) => self.run_page(tab, cx),
            None => div(),
        };
        div()
            .id("run-editor")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(page)
    }

    fn run_page(&self, tab: &RunTab, cx: &Context<Self>) -> Div {
        let running = tab.running();
        let mut page = div()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(900.))
            .child(run_header(tab, running, cx));
        if let Some(notice) = &tab.notice {
            page = page.child(banner("run-notice", notice.clone()));
        }
        page.child(self.run_environment(tab, running, cx))
            .child(run_policy(tab, running, cx))
            .child(run_data(tab, running, cx))
            .child(run_requests(tab, running, cx))
            .child(self.run_review(tab))
            .child(run_results(tab, cx))
    }

    fn run_environment(&self, tab: &RunTab, running: bool, cx: &Context<Self>) -> Div {
        let label = if tab.without_environment {
            "Sem ambiente nesta execução".to_owned()
        } else {
            format!("Ambiente: {}", self.environment_name(cx))
        };
        section()
            .child(heading("Ambiente"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().child(label))
                    .child(
                        Checkbox::new("run-without-environment")
                            .accessibility_label("Executar sem ambiente")
                            .checked(tab.without_environment)
                            .on_change(cx.listener(move |this, checked: &bool, _, cx| {
                                this.run_set_without_environment(*checked, cx);
                            })),
                    )
                    .child(div().child("Executar sem ambiente")),
            )
            .child(muted(
                "Os valores que os scripts gravam em env valem só nesta execução; o ambiente salvo não muda.",
            ))
            .when(running, |section| {
                section.child(muted("Ambiente, dados e requisições ficam travados durante a execução."))
            })
    }

    fn run_review(&self, tab: &RunTab) -> Div {
        let mut section = section().child(heading("Revisão"));
        match &tab.preview {
            Err(error) => {
                section = section.child(banner_text(error.clone()));
            }
            Ok(review) => {
                let problems = problems(review);
                let iterations = review.iterations;
                section = section.child(muted(format!(
                    "{iterations} iteração(ões) · {} etapa(s)",
                    review.steps.len()
                )));
                for problem in problems {
                    section = section.child(banner_text(problem));
                }
            }
        }
        let unsaved = self.run_unsaved(tab);
        if !unsaved.is_empty() {
            section = section.child(banner_text(format!(
                "Alterações não salvas em {}. A execução usa o que está salvo no arquivo.",
                unsaved.join(", ")
            )));
        }
        let uploads: Vec<&str> = tab
            .listed
            .iter()
            .filter(|item| item.upload && !tab.skipped.contains(&item.request_id))
            .map(|item| item.name.as_str())
            .collect();
        if !uploads.is_empty() {
            section = section.child(banner_text(format!(
                "Envio de arquivo ou multipart não roda na janela nesta versão: {}. Essas etapas falham com aviso de preparo.",
                uploads.join(", ")
            )));
        }
        section
    }
}

fn run_header(tab: &RunTab, running: bool, cx: &Context<Workbench>) -> Div {
    let cancelling = matches!(&tab.phase, Phase::Running(live) if live.cancelling);
    let mut row = div()
        .flex()
        .items_center()
        .gap_3()
        .child(
            div()
                .text_size(px(18.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("Executar {} {}", tab.kind, tab.name)),
        )
        .child(div().flex_1());
    row = if running {
        let cancel = control(
            "run-cancel",
            if cancelling {
                "Cancelando…"
            } else {
                "Cancelar"
            },
            false,
        );
        row.child(if cancelling {
            cancel
        } else {
            cancel.on_click(cx.listener(|this, _, _, cx| this.run_cancel(cx)))
        })
    } else {
        row.child(
            control("run-start", "Executar", true)
                .on_click(cx.listener(|this, _, _, cx| this.run_start(cx))),
        )
    };
    row
}

fn run_policy(tab: &RunTab, running: bool, cx: &Context<Workbench>) -> Div {
    let stop = tab.on_error == ErrorPolicy::Stop;
    let stop_button = tab_button("run-policy-stop", "Parar", stop);
    let continue_button = tab_button("run-policy-continue", "Continuar", !stop);
    section()
        .child(heading("Se der erro"))
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(if running {
                    stop_button
                } else {
                    stop_button.on_click(cx.listener(|this, _, _, cx| {
                        this.run_set_policy(ErrorPolicy::Stop, cx)
                    }))
                })
                .child(if running {
                    continue_button
                } else {
                    continue_button.on_click(cx.listener(|this, _, _, cx| {
                        this.run_set_policy(ErrorPolicy::Continue, cx)
                    }))
                }),
        )
        .child(muted(
            "Parar encerra a execução na primeira falha. Continuar segue com as iterações e etapas seguintes.",
        ))
}

fn run_data(tab: &RunTab, running: bool, cx: &Context<Workbench>) -> Div {
    let summary = if tab.loading_data {
        "Lendo o arquivo…".to_owned()
    } else if let Some(data) = &tab.data {
        let rows = data.dataset.rows().len();
        format!("{}: {rows} linha(s), uma iteração por linha", data.name)
    } else {
        "Sem arquivo: uma iteração.".to_owned()
    };
    let mut row = div()
        .flex()
        .items_center()
        .gap_2()
        .child(div().child(summary));
    if !running {
        row = row.child(
            action("run-choose-data")
                .accessibility_label("Escolher arquivo de dados")
                .h(px(28.))
                .px_3()
                .border_1()
                .border_color(rgb(BORDER_STRONG))
                .text_color(rgb(ACCENT_TEXT))
                .child("Escolher…")
                .on_click(cx.listener(|this, _, _, cx| this.run_choose_data(cx))),
        );
        if tab.data.is_some() {
            row = row.child(
                action("run-remove-data")
                    .accessibility_label("Remover arquivo de dados")
                    .h(px(28.))
                    .px_3()
                    .border_1()
                    .border_color(rgb(BORDER_STRONG))
                    .text_color(rgb(TEXT))
                    .child("Remover")
                    .on_click(cx.listener(|this, _, _, cx| this.run_remove_data(cx))),
            );
        }
    }
    let mut section = section().child(heading("Dados")).child(row).child(muted(
        "CSV ou JSON, com uma iteração por linha. Os valores ficam só nesta execução.",
    ));
    if let Some(error) = &tab.data_error {
        section = section.child(banner_text(error.clone()));
    }
    section
}

fn run_requests(tab: &RunTab, running: bool, cx: &Context<Workbench>) -> Div {
    let selected = tab
        .listed
        .iter()
        .filter(|item| !tab.skipped.contains(&item.request_id))
        .count();
    let total = tab.listed.len();
    let mut section = section().child(heading("Requisições")).child(
        div()
            .flex()
            .items_center()
            .gap_2()
            .when(!running, |row| {
                row.child(
                    control("run-select-all", "Marcar todas", false)
                        .on_click(cx.listener(|this, _, _, cx| this.run_select_all(true, cx))),
                )
                .child(
                    control("run-clear-all", "Desmarcar todas", false)
                        .on_click(cx.listener(|this, _, _, cx| this.run_select_all(false, cx))),
                )
            })
            .child(
                div()
                    .text_color(rgb(TEXT_SECONDARY))
                    .child(format!("{selected} de {total} marcada(s)")),
            ),
    );
    if tab.listed.is_empty() {
        section = section.child(muted("Nenhuma requisição nesta coleção ou pasta."));
    }
    for (index, item) in tab.listed.iter().enumerate() {
        let request_id = item.request_id.clone();
        let checked = !tab.skipped.contains(&item.request_id);
        let mut row = div()
            .id(("run-request", index))
            .flex()
            .items_center()
            .gap_2()
            .child(
                Checkbox::new("run-request-check")
                    .accessibility_label(format!("Executar {}", item.name))
                    .checked(checked)
                    .on_change(cx.listener(move |this, _, _, cx| {
                        this.run_toggle(&request_id, cx);
                    })),
            )
            .child(div().min_w_0().truncate().child(item.name.clone()));
        if item.upload {
            row = row.child(muted("arquivo ou multipart"));
        }
        section = section.child(row);
    }
    section
}

/// Resultados: resumo, tabela por iteração e etapa, e detalhes da linha escolhida.
fn run_results(tab: &RunTab, cx: &Context<Workbench>) -> Div {
    match &tab.phase {
        Phase::Preparing => div(),
        Phase::Failed(error) => section()
            .child(heading("Execução não iniciada"))
            .child(banner_text(error.clone())),
        Phase::Running(live) => {
            let counts = live.grid.counts();
            let elapsed = live.started.elapsed().as_millis() as u64;
            let mut section = section()
                .child(heading("Progresso"))
                .child(div().child(summary_text(&counts, elapsed)));
            if live.cancelling {
                section = section.child(muted(
                    "Cancelando: o envio em curso é interrompido e as etapas seguintes não são enviadas.",
                ));
            }
            section.child(grid_table(&live.grid, &live.names, tab.selected, false, cx))
        }
        Phase::Finished(done) => {
            let counts = done.grid.counts();
            let mut section = section().child(heading("Resultado")).child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(div().child(summary_text(&counts, done.elapsed.as_millis() as u64)))
                    .child(
                        control("run-save-json", "Salvar relatório JSON…", false).on_click(
                            cx.listener(|this, _, _, cx| this.run_save_report(Format::Json, cx)),
                        ),
                    )
                    .child(
                        control("run-save-junit", "Salvar relatório JUnit…", false).on_click(
                            cx.listener(|this, _, _, cx| this.run_save_report(Format::JUnit, cx)),
                        ),
                    )
                    .child(
                        control("run-again", "Voltar à preparação", false)
                            .on_click(cx.listener(|this, _, _, cx| this.run_again(cx))),
                    ),
            );
            if done.report.cancelled {
                section = section.child(muted(
                    "Cancelada: as etapas que faltavam não foram executadas.",
                ));
            }
            section = section.child(muted(
                "Erros e testes aparecem aqui depois do fim; durante a execução, a tela mostra só o estado.",
            ));
            section
                .child(grid_table(
                    &done.grid,
                    &report_names(&done.report),
                    tab.selected,
                    true,
                    cx,
                ))
                .when_some(
                    tab.selected.and_then(|(iteration, step)| {
                        done.report.iterations.get(iteration)?.steps.get(step)
                    }),
                    |section, step| section.child(details(step)),
                )
        }
    }
}

/// Nomes das etapas do relatório, da primeira iteração.
fn report_names(report: &Report) -> Vec<String> {
    report
        .iterations
        .first()
        .map(|iteration| {
            iteration
                .steps
                .iter()
                .map(|step| step.name.clone())
                .collect()
        })
        .unwrap_or_default()
}

/// Tabela por iteração e etapa. Desenha até `SHOWN_ROWS`; o resto fica no relatório salvo. Só
/// as linhas do relatório terminado abrem os detalhes.
fn grid_table(
    grid: &Grid,
    names: &[String],
    selected: Option<(usize, usize)>,
    clickable: bool,
    cx: &Context<Workbench>,
) -> Div {
    let steps = names.len();
    let total = grid.len();
    let mut table = div().flex().flex_col().gap_1().child(
        div()
            .flex()
            .gap_3()
            .text_color(rgb(TEXT_SECONDARY))
            .child(div().w(px(90.)).child("Iteração"))
            .child(div().flex_1().child("Requisição"))
            .child(div().flex_1().child("Resultado")),
    );
    for index in 0..total.min(SHOWN_ROWS) {
        let (iteration, step) = (index / steps.max(1), index % steps.max(1));
        let Some(cell) = grid.cell(iteration, step) else {
            continue;
        };
        let name = names.get(step).cloned().unwrap_or_default();
        let marker = if selected == Some((iteration, step)) {
            "▸ "
        } else {
            ""
        };
        let mut row = div()
            .id(("run-row", index))
            .flex()
            .gap_3()
            .py_1()
            .child(div().w(px(90.)).child(format!("{}", iteration + 1)))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(format!("{marker}{}. {name}", step + 1)),
            )
            .child(div().flex_1().min_w_0().child(cell_text(cell)));
        if clickable {
            row = row.on_click(cx.listener(move |this, _, _, cx| {
                this.run_select(iteration, step, cx);
            }));
        }
        table = table.child(row);
    }
    if total > SHOWN_ROWS {
        table = table.child(muted(format!(
            "Há mais {} linha(s) não listada(s); o relatório salvo traz todas.",
            total - SHOWN_ROWS
        )));
    }
    table
}

/// Verificações, erro e registros de uma etapa do relatório. Os textos já vêm mascarados.
fn details(step: &StepReport) -> Div {
    let mut block = section().child(heading(step.name.clone()));
    if let Some(error) = &step.error {
        block = block.child(banner_text(format!("Erro: {error}")));
    }
    for check in step.assertions.iter().chain(&step.extractions) {
        block = block.child(check_line(check));
    }
    for (label, script) in [
        ("Script antes", &step.script_before),
        ("Script depois", &step.script_after),
    ] {
        if let Some(script) = script {
            block = script_details(block, label, script);
        }
    }
    if step.assertions.is_empty() && step.extractions.is_empty() && step.error.is_none() {
        block = block.child(muted("Nenhuma verificação nesta etapa."));
    }
    block
}

fn check_line(check: &CheckReport) -> Div {
    let verdict = if check.passed {
        "Passou"
    } else {
        "Não passou"
    };
    div()
        .text_color(rgb(if check.passed { TEXT } else { DANGER }))
        .child(format!("{verdict}: {}", check.message))
}

fn script_details(mut block: Div, label: &str, script: &ScriptReport) -> Div {
    block = block.child(
        div()
            .font_weight(FontWeight::SEMIBOLD)
            .child(label.to_owned()),
    );
    if let Some(error) = &script.error {
        block = block.child(banner_text(format!("Erro do script: {error}")));
    }
    for test in &script.tests {
        let verdict = if test.passed {
            "Teste passou"
        } else {
            "Teste não passou"
        };
        block = block.child(div().child(format!("{verdict}: {}", test.name)));
    }
    if script.tests_truncated {
        block = block.child(muted("Há testes além do limite que não foram registrados."));
    }
    for line in &script.logs {
        block = block.child(
            div()
                .font_family(MONO)
                .text_size(px(12.))
                .child(line.clone()),
        );
    }
    if script.logs_truncated {
        block = block.child(muted(
            "Há registros além do limite que não foram guardados.",
        ));
    }
    block
}

fn section() -> Div {
    div().flex().flex_col().gap_2()
}

fn heading(text: impl Into<SharedString>) -> Div {
    div().font_weight(FontWeight::SEMIBOLD).child(text.into())
}

fn muted(text: impl Into<SharedString>) -> Div {
    div()
        .max_w(px(720.))
        .text_size(px(12.))
        .line_height(px(18.))
        .text_color(rgb(TEXT_MUTED))
        .child(text.into())
}

fn banner_text(text: String) -> Div {
    div()
        .px_3()
        .py_2()
        .rounded(px(8.))
        .bg(rgb(DANGER_BANNER_BG))
        .border_1()
        .border_color(rgb(DANGER_BANNER_BORDER))
        .text_color(rgb(DANGER_BANNER_TEXT))
        .child(text)
}

fn banner(id: &'static str, text: String) -> Stateful<Div> {
    div()
        .id(id)
        .role(Role::Status)
        .aria_label(text.clone())
        .px_3()
        .py_2()
        .rounded(px(8.))
        .bg(rgb(DANGER_BANNER_BG))
        .border_1()
        .border_color(rgb(DANGER_BANNER_BORDER))
        .text_color(rgb(DANGER_BANNER_TEXT))
        .child(text)
}
