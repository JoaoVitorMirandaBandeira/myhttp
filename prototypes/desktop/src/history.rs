//! Seção Histórico da janela. As leituras e gravações do arquivo rodam em segundo plano.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

use gpui_kit::{prelude::*, *};
use myhttp_history::{
    BodyState, Entry, ErrorFilter, Filter, History, HistoryError, Retention, SavedResponse,
};

use crate::{
    Draft, HttpMethod, Workbench, action,
    compare::{self, Body, Comparison, Mark, Side},
    demo::Exchange,
    method_label,
    redaction::{Redactor, SentRequest},
    response::ResponseState,
    response_model::Prepared,
    response_view::Inspection,
    store::{
        Dispatch, Edit, Listing, Recording, Screen, Snapshot, environment_warning, load_history,
        prune_history, saved_exchange,
    },
    theme::*,
};

const DAY: u64 = 24 * 60 * 60;
const MAX_ENTRIES: [usize; 3] = [100, 500, 2000];
const MAX_DAYS: [u64; 3] = [7, 30, 90];
/// Linhas diferentes mostradas no comparativo da barra lateral. O resto é contado, não desenhado.
const MAX_SHOWN_CHANGES: usize = 300;
const NO_DIRECTORY: &str =
    "Sem diretório de dados (XDG_DATA_HOME ou HOME): os envios não vão para o histórico.";
/// Aparece com a opção ligada ou desligada: a pessoa precisa ver o aviso antes de ligar.
const KEEP_WARNING: &str = "Guardar o corpo das respostas: ele pode ter dados sensíveis e fica em texto claro neste computador.";
const KEEP_ON_NOTE: &str = "Ligada: até 512 KiB por resposta e 50 MiB no total; o mais antigo sai primeiro. Desligar não apaga o que já foi guardado: para apagar, use Apagar tudo ou o × de cada item.";
const KEEP_OFF_NOTE: &str = "Desligada: os envios novos não guardam o corpo. O que já foi guardado continua até Apagar tudo ou o × de cada item.";

/// O comparativo na tela e os itens que ele compara. Quando um deles sai do histórico, sai junto.
pub struct Compared {
    ids: [u64; 2],
    result: Result<Shown, String>,
}

/// Uma comparação em andamento. Soltá-la cancela a tarefa.
struct Comparing {
    ids: [u64; 2],
    _task: Task<()>,
}

/// O comparativo pronto para a tela: as datas das duas respostas e o resultado.
pub struct Shown {
    /// A mais antiga, que é `−` no relatório.
    older: String,
    /// A mais nova, que é `+`.
    newer: String,
    result: Comparison,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StatusChoice {
    Success,
    Redirect,
    ClientError,
    ServerError,
    Failure,
}

impl StatusChoice {
    const ALL: [Self; 5] = [
        Self::Success,
        Self::Redirect,
        Self::ClientError,
        Self::ServerError,
        Self::Failure,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Success => "2xx",
            Self::Redirect => "3xx",
            Self::ClientError => "4xx",
            Self::ServerError => "5xx",
            Self::Failure => "Falha",
        }
    }
}

#[derive(Clone, Default)]
struct Selection {
    collection: Option<String>,
    method: Option<String>,
    status: Option<StatusChoice>,
}

impl Selection {
    fn filter(&self) -> Filter {
        let range = self.status.and_then(|status| match status {
            StatusChoice::Success => Some(200..=299),
            StatusChoice::Redirect => Some(300..=399),
            StatusChoice::ClientError => Some(400..=499),
            StatusChoice::ServerError => Some(500..=599),
            StatusChoice::Failure => None,
        });
        Filter {
            collection_id: self.collection.clone(),
            method: self.method.clone(),
            status: range,
            error: (self.status == Some(StatusChoice::Failure)).then_some(ErrorFilter::Any),
        }
    }

    fn is_empty(&self) -> bool {
        self.collection.is_none() && self.method.is_none() && self.status.is_none()
    }
}

/// Uma ação que apaga entradas e espera confirmação.
#[derive(Clone, Copy)]
enum Confirm {
    Clear,
    Retention(Retention),
}

/// Se a primeira leitura do arquivo já terminou. Antes disso, a lista vazia não diz nada.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reading {
    Pending,
    Done,
    Failed,
}

/// O que fazer com uma troca de retenção pedida pelo usuário.
#[derive(Debug, PartialEq, Eq)]
enum RetentionChange {
    /// A leitura ainda não terminou: a troca espera, sem alterar nada.
    Wait,
    Confirm,
    Apply,
}

/// Reduzir a retenção apaga entradas, então pede confirmação. Sem a leitura, a retenção
/// gravada é desconhecida e a confirmação sempre aparece.
fn retention_change(
    reading: Reading,
    current: Retention,
    has_entries: bool,
    next: Retention,
) -> RetentionChange {
    match reading {
        Reading::Pending => RetentionChange::Wait,
        Reading::Failed => RetentionChange::Confirm,
        Reading::Done => {
            let shrinks = next.max_entries < current.max_entries || next.max_age < current.max_age;
            if shrinks && has_entries {
                RetentionChange::Confirm
            } else {
                RetentionChange::Apply
            }
        }
    }
}

/// O que a aba aberta do histórico precisa avisar.
struct Opened {
    warnings: Vec<String>,
    /// ID e nome do ambiente do envio.
    environment: Option<(String, String)>,
    /// A resposta guardada que a aba recebeu, e a data do envio dela. Some quando um envio novo a substitui.
    saved: Option<(Arc<Exchange>, String)>,
}

pub struct HistoryPanel {
    file: Option<History>,
    path: Option<PathBuf>,
    listing: Listing,
    selection: Selection,
    confirm: Option<Confirm>,
    write_error: Option<String>,
    read_error: Option<String>,
    reading: Reading,
    /// Substituir a tarefa descarta a leitura anterior, que já não vale.
    loading: Option<Task<()>>,
    /// Pelo ID do rascunho da aba.
    opened: HashMap<String, Opened>,
    /// Itens marcados para comparar, do mais antigo marcado ao mais novo. No máximo dois.
    marked: Vec<u64>,
    /// O último comparativo pedido, ou o erro de quem tentou.
    comparison: Option<Compared>,
    /// Substituir a comparação em andamento descarta a anterior, que já não vale.
    comparing: Option<Comparing>,
}

impl HistoryPanel {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            file: path.as_ref().map(History::new),
            path,
            listing: Listing::default(),
            selection: Selection::default(),
            confirm: None,
            write_error: None,
            read_error: None,
            reading: Reading::Pending,
            loading: None,
            opened: HashMap::new(),
            marked: Vec::new(),
            comparison: None,
            comparing: None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        self.write_error.as_deref().or(self.read_error.as_deref())
    }

    /// Tira os erros da tela; uma falha nova de leitura ou de gravação os traz de volta.
    pub fn dismiss_error(&mut self) {
        self.write_error = None;
        self.read_error = None;
    }
}

/// Data do envio, no fuso local.
fn local_date(entry: &Entry) -> String {
    chrono::DateTime::<chrono::Local>::from(entry.at())
        .format("%d/%m/%Y %H:%M:%S")
        .to_string()
}

/// A resposta guardada pronta para a aba. A análise do corpo fica fora da thread da janela, por
/// isso roda em segundo plano.
fn saved_view(entry: &Entry, saved: SavedResponse) -> (Arc<Exchange>, Prepared) {
    let exchange = saved_exchange(entry, saved);
    let sent = SentRequest::recorded(&entry.method, &entry.url);
    let redactor = Redactor::new(&[], &[]);
    // `false`: o histórico não guarda a requisição GraphQL, então não há como dizer se a resposta é GraphQL.
    let mut prepared = Prepared::new(&exchange, sent, &redactor, false);
    // A URL final não foi guardada: a aba não mostra uma que não foi seguida.
    prepared.final_url = None;
    // Primeiro byte, cabeçalhos e corpo enviados não foram guardados: a aba diz isso em vez de mostrar valores.
    prepared.from_history = true;
    (Arc::new(exchange), prepared)
}

fn status_text(entry: &Entry) -> (String, u32) {
    if let Some(status) = entry.status {
        let color = if (200..300).contains(&status) {
            SUCCESS
        } else {
            DANGER
        };
        return (status.to_string(), color);
    }
    let failure = match entry.error.as_deref() {
        Some("cancelled") => return ("cancelado".to_owned(), WARNING),
        Some("dns") => "DNS",
        Some("connect") => "conexão",
        Some("proxy") => "proxy",
        Some("tls") => "TLS",
        Some("timeout") => "tempo",
        Some("redirect_limit") => "redirecionamentos",
        Some("body_too_large") => "tamanho",
        Some("protocol") => "protocolo",
        Some("invalid_request") => "requisição",
        _ => "envio",
    };
    (format!("falha: {failure}"), DANGER)
}

fn chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
) -> gpui_kit::base::Button {
    let label = label.into();
    action(id)
        .accessibility_label(if selected {
            format!("{label}, selecionado")
        } else {
            label.to_string()
        })
        .px_2()
        .py(px(2.))
        .text_size(px(11.))
        .border_1()
        .border_color(rgb(if selected { ACCENT } else { BORDER }))
        .when(selected, |chip| {
            chip.bg(rgb(BG_SELECTED)).text_color(rgb(TEXT))
        })
        .child(label)
}

fn chip_row(title: &'static str) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .px(px(6.))
        .child(
            div()
                .text_size(px(11.))
                .text_color(rgb(TEXT_SUBTLE))
                .child(title),
        )
}

fn note(text: impl Into<SharedString>, color: u32) -> Div {
    div()
        .px(px(6.))
        .py_1()
        .text_size(px(12.))
        .text_color(rgb(color))
        .child(text.into())
}

/// O que o histórico diz do corpo de um envio, quando há algo a dizer.
fn body_note(entry: &Entry) -> Option<&'static str> {
    match entry.body? {
        BodyState::Saved { .. } => Some("resposta guardada"),
        BodyState::TooLarge => Some("corpo não guardado: maior que 512 KiB"),
        BodyState::Binary => Some("corpo não guardado: binário"),
        BodyState::Evicted => Some("corpo apagado pelo limite total"),
        BodyState::Failed => Some("corpo não gravado: erro de E/S"),
    }
}

/// Uma linha do comparativo. O sinal vem antes da cor: a diferença aparece também em tela sem cor.
fn change_line(line: &compare::Line) -> Div {
    let (sign, color) = match line.mark {
        Mark::Removed => ("−", DANGER),
        Mark::Added => ("+", SUCCESS),
        Mark::Same => (" ", TEXT_MUTED),
    };
    div()
        .w_full()
        .px(px(6.))
        .font_family(MONO)
        .text_size(px(11.))
        .text_color(rgb(color))
        .child(format!("{sign} {}", line.text))
}

/// O comparativo como linhas da barra lateral. Mostra só as linhas que mudam, até um limite.
fn comparison_rows(shown: &Shown) -> Vec<Div> {
    let result = &shown.result;
    let mut rows = vec![note(
        format!(
            "− é a mais antiga ({}) e + a mais nova ({}).",
            shown.older, shown.newer
        ),
        TEXT_MUTED,
    )];
    rows.push(match result.status {
        Some((old, new)) => note(format!("Status: {old} → {new}"), WARNING),
        None => note("Status: igual.", TEXT_MUTED),
    });
    if result.headers.is_empty() {
        rows.push(note("Cabeçalhos: iguais.", TEXT_MUTED));
    } else {
        rows.push(note("Cabeçalhos diferentes:", WARNING));
        rows.extend(result.headers.iter().map(change_line));
    }
    if result.masked_headers > 0 {
        rows.push(note(
            format!(
                "{} cabeçalho(s) mascarado(s) nos dois lados: não comparado(s).",
                result.masked_headers
            ),
            TEXT_MUTED,
        ));
    }
    match &result.body {
        Body::Equal => rows.push(note("Corpo: igual.", TEXT_MUTED)),
        Body::TooLarge => rows.push(note(
            "Corpo grande demais para comparar linha a linha.",
            WARNING,
        )),
        Body::Changed {
            lines,
            total,
            clipped,
        } => {
            rows.push(note(
                format!("Corpo: {total} linha(s) diferentes."),
                WARNING,
            ));
            rows.extend(lines.iter().take(MAX_SHOWN_CHANGES).map(change_line));
            if lines.len() > MAX_SHOWN_CHANGES {
                rows.push(note(
                    format!(
                        "Mostrando as primeiras {MAX_SHOWN_CHANGES} de {} linhas diferentes.",
                        lines.len()
                    ),
                    TEXT_MUTED,
                ));
            }
            if *clipped {
                rows.push(note(
                    format!(
                        "Passou de {} linhas diferentes: o resto ficou de fora.",
                        compare::MAX_REPORT_LINES
                    ),
                    WARNING,
                ));
            }
        }
    }
    rows.extend(
        result
            .notes
            .iter()
            .map(|text| note(text.clone(), TEXT_MUTED)),
    );
    rows
}

/// Lê as duas respostas guardadas e as compara. O erro vai para a tela como está.
fn compare_saved(history: &History, older: &Entry, newer: &Entry) -> Result<Shown, String> {
    let read = |entry: &Entry| {
        history
            .saved_response(entry.id)
            .map_err(|error| format!("A comparação não foi feita. {error}"))?
            .ok_or_else(|| {
                "Um dos corpos não está mais guardado: a comparação não foi feita.".to_owned()
            })
    };
    let (old, new) = (read(older)?, read(newer)?);
    let result = compare::compare(
        Side {
            status: old.status,
            headers: &old.headers,
            body: &old.body,
        },
        Side {
            status: new.status,
            headers: &new.headers,
            body: &new.body,
        },
    );
    Ok(Shown {
        older: local_date(older),
        newer: local_date(newer),
        result,
    })
}

impl Workbench {
    /// ID no arquivo e nome do ambiente dado.
    fn environment_key(&self, environment: Option<usize>, cx: &App) -> Option<(String, String)> {
        let environment = &self.environments[environment?];
        let id = environment.slot.map_or_else(String::new, |slot| {
            self.store.workspace().environments[slot].id.clone()
        });
        Some((id, environment.label(cx).to_string()))
    }

    /// O que registrar de um envio, lido da tela antes de ele sair. `environment` é o do clique.
    pub fn history_snapshot(
        &self,
        edit: &Edit,
        screen: &Screen,
        environment: Option<usize>,
        cx: &App,
    ) -> Option<Snapshot> {
        let environment = self.environment_key(environment, cx).unwrap_or_default().0;
        // Se a tela não dá para montar, o envio também não sai, e a resposta mostra o motivo.
        self.store.history_snapshot(edit, screen, &environment).ok()
    }

    /// Acompanha um envio despachado e grava o desfecho dele.
    pub fn record_dispatch(
        snapshot: Snapshot,
        dispatch: Dispatch,
        view: WeakEntity<Self>,
        cx: &AsyncApp,
    ) -> Recording {
        let app = cx.clone();
        Recording::new(move |outcome, duration, response| {
            // O desfecho pode vir do descarte da tarefa do envio: a gravação sai em outra.
            app.spawn(async move |cx| {
                let _ = view.update(cx, |this, cx| {
                    this.write_history(
                        "O envio não foi para o histórico.",
                        move |history| {
                            snapshot.record(
                                history,
                                &dispatch,
                                outcome,
                                duration,
                                response,
                                SystemTime::now(),
                            )
                        },
                        cx,
                    );
                });
            })
            .detach();
        })
    }

    fn write_history(
        &mut self,
        failure: &'static str,
        operation: impl FnOnce(&History) -> Result<(), HistoryError> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let Some(history) = self.history.file.clone() else {
            self.history.write_error = Some(NO_DIRECTORY.to_owned());
            cx.notify();
            return;
        };
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { operation(&history) })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.history.write_error = result.err().map(|error| format!("{failure} {error}"));
                this.reload_history(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_history(&mut self, cx: &mut Context<Self>) {
        let Some(history) = self.history.file.clone() else {
            return;
        };
        let filter = self.history.selection.filter();
        self.history.loading = Some(cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { load_history(&history, &filter) })
                .await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(listing) => {
                        // Só fica marcado quem ainda tem corpo guardado: apagado, pela retenção ou pelo limite, sai.
                        this.history.marked.retain(|id| {
                            listing.all.iter().any(|entry| {
                                entry.id == *id
                                    && matches!(entry.body, Some(BodyState::Saved { .. }))
                            })
                        });
                        // Um comparativo cujo item sumiu já não diz respeito à lista.
                        let still_listed = |ids: &[u64; 2]| {
                            ids.iter()
                                .all(|id| listing.all.iter().any(|entry| entry.id == *id))
                        };
                        if this
                            .history
                            .comparison
                            .as_ref()
                            .is_some_and(|compared| !still_listed(&compared.ids))
                        {
                            this.history.comparison = None;
                        }
                        this.history.listing = listing;
                        this.history.read_error = None;
                        this.history.reading = Reading::Done;
                    }
                    Err(error) => {
                        this.history.listing = Listing::default();
                        this.history.read_error =
                            Some(format!("O histórico não foi lido. {error}"));
                        this.history.reading = Reading::Failed;
                    }
                }
                cx.notify();
            });
        }));
    }

    /// Na abertura da janela. Não cria o arquivo de quem ainda não enviou nada, mas lê mesmo
    /// assim: sem leitura, os controles de retenção ficariam em "Carregando…" para sempre.
    pub fn open_history(&mut self, cx: &mut Context<Self>) {
        if self
            .history
            .path
            .as_ref()
            .is_some_and(|path| path.is_file())
        {
            self.write_history(
                "A retenção do histórico não foi aplicada.",
                |history| prune_history(history, SystemTime::now()),
                cx,
            );
        } else {
            self.reload_history(cx);
        }
    }

    fn select_history(&mut self, change: impl FnOnce(&mut Selection), cx: &mut Context<Self>) {
        change(&mut self.history.selection);
        self.reload_history(cx);
        cx.notify();
    }

    /// Reduzir a retenção apaga entradas, e por isso pede confirmação.
    fn choose_retention(&mut self, next: Retention, cx: &mut Context<Self>) {
        let listing = &self.history.listing;
        let change = retention_change(
            self.history.reading,
            listing.retention,
            !listing.all.is_empty(),
            next,
        );
        match change {
            RetentionChange::Wait => {}
            RetentionChange::Confirm => {
                self.history.confirm = Some(Confirm::Retention(next));
                cx.notify();
            }
            RetentionChange::Apply => self.apply_history(Confirm::Retention(next), cx),
        }
    }

    fn apply_history(&mut self, confirmed: Confirm, cx: &mut Context<Self>) {
        self.history.confirm = None;
        match confirmed {
            Confirm::Clear => {
                // Apagar tudo tira também o comparativo e a comparação em andamento.
                self.history.comparison = None;
                self.history.comparing = None;
                self.write_history(
                    "O histórico não foi apagado.",
                    |history| history.clear(),
                    cx,
                )
            }
            Confirm::Retention(retention) => self.write_history(
                "A retenção não foi alterada.",
                move |history| history.set_retention(retention, SystemTime::now()),
                cx,
            ),
        }
        cx.notify();
    }

    /// Marca ou desmarca um item para comparar. Com dois marcados, marcar outro tira o mais antigo.
    fn toggle_mark(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(index) = self.history.marked.iter().position(|marked| *marked == id) {
            self.history.marked.remove(index);
        } else {
            if self.history.marked.len() == 2 {
                self.history.marked.remove(0);
            }
            self.history.marked.push(id);
        }
        cx.notify();
    }

    /// Compara os dois itens marcados, do mais antigo para o mais novo, em segundo plano.
    fn compare_marked(&mut self, cx: &mut Context<Self>) {
        let Some(history) = self.history.file.clone() else {
            return;
        };
        let find = |id: u64| {
            self.history
                .listing
                .all
                .iter()
                .find(|entry| entry.id == id)
                .cloned()
        };
        let (Some(first), Some(second)) = (
            self.history.marked.first().copied(),
            self.history.marked.get(1).copied(),
        ) else {
            return;
        };
        let (Some(a), Some(b)) = (find(first), find(second)) else {
            return;
        };
        let (older, newer) = if (a.at_ms, a.id) <= (b.at_ms, b.id) {
            (a, b)
        } else {
            (b, a)
        };
        let ids = [older.id, newer.id];
        let task = cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { compare_saved(&history, &older, &newer) })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.history.comparison = Some(Compared { ids, result });
                cx.notify();
            });
        });
        self.history.comparing = Some(Comparing { ids, _task: task });
        cx.notify();
    }

    /// Tira da tela o comparativo e a comparação em andamento de um item que saiu do histórico.
    fn forget_comparisons_of(&mut self, id: u64) {
        if self
            .history
            .comparison
            .as_ref()
            .is_some_and(|compared| compared.ids.contains(&id))
        {
            self.history.comparison = None;
        }
        if self
            .history
            .comparing
            .as_ref()
            .is_some_and(|comparing| comparing.ids.contains(&id))
        {
            self.history.comparing = None;
        }
    }

    fn remove_history_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        self.forget_comparisons_of(id);
        self.write_history(
            "A entrada não foi apagada.",
            move |history| history.remove(id, SystemTime::now()).map(|_| ()),
            cx,
        );
    }

    /// Abre a entrada numa aba nova, para revisar. Nada é enviado. Se a resposta foi guardada, ela
    /// aparece na aba; a resposta de outra aba não muda.
    fn open_history_entry(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self
            .history
            .listing
            .shown
            .iter()
            .find(|entry| entry.id == id)
            .cloned()
        else {
            return;
        };
        let reopened = self.store.reopen_history(&entry);
        let environment = entry
            .environment_id
            .clone()
            .zip(entry.environment_name.clone());
        let index = self.drafts.len();
        let mut draft = Draft::new(index, None, &reopened.request, window, cx);
        draft.collection_id = reopened.collection_id;
        // Sem a base, o que o formulário não mostra, como pasta e variáveis, se perderia.
        draft.base = Some(reopened.request);
        let draft_id = draft.draft_id.clone();
        self.history.opened.insert(
            draft_id.clone(),
            Opened {
                warnings: reopened.warnings,
                environment,
                saved: None,
            },
        );
        self.drafts.push(draft);
        self.select(index, cx);
        if matches!(entry.body, Some(BodyState::Saved { .. })) {
            self.show_saved_response(entry, draft_id, cx);
        }
    }

    /// Lê a resposta guardada em segundo plano e a põe na aba, se ela ainda não tiver resposta.
    fn show_saved_response(&mut self, entry: Entry, draft_id: String, cx: &mut Context<Self>) {
        let Some(history) = self.history.file.clone() else {
            return;
        };
        let saved_at = local_date(&entry);
        cx.spawn(async move |view, cx| {
            let loaded = cx
                .background_executor()
                .spawn(async move {
                    let saved = history.saved_response(entry.id)?;
                    Ok::<_, HistoryError>(saved.map(|saved| saved_view(&entry, saved)))
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                let Some(index) = this
                    .drafts
                    .iter()
                    .position(|draft| draft.draft_id == draft_id)
                else {
                    return;
                };
                match loaded {
                    Ok(Some((exchange, prepared)))
                        if matches!(this.drafts[index].response, ResponseState::Idle) =>
                    {
                        this.drafts[index].response = ResponseState::Complete(
                            exchange.clone(),
                            Box::new(Inspection::new(prepared)),
                        );
                        if let Some(opened) = this.history.opened.get_mut(&draft_id) {
                            opened.saved = Some((exchange, saved_at));
                        }
                    }
                    Ok(_) => {}
                    Err(error) => {
                        this.history.read_error =
                            Some(format!("A resposta guardada não foi lida. {error}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Liga ou desliga o registro do corpo das respostas. Desligar não apaga nada.
    fn toggle_keep_responses(&mut self, keep: bool, cx: &mut Context<Self>) {
        self.write_history(
            "A opção de guardar respostas não foi alterada.",
            move |history| history.set_keep_responses(keep),
            cx,
        );
    }

    /// Avisos de uma aba aberta do histórico, um por linha, até ela ser salva.
    pub fn history_notices(&self, id: usize, cx: &App) -> Vec<String> {
        let draft = &self.drafts[id];
        let Some(opened) = self
            .history
            .opened
            .get(&draft.draft_id)
            .filter(|_| draft.slot.is_none())
        else {
            return Vec::new();
        };
        let active = self.environment_key(self.active_environment, cx);
        let pair = |pair: &(String, String)| (pair.0.clone(), pair.1.clone());
        let sent = opened.environment.as_ref().map(pair);
        let environment = environment_warning(
            sent.as_ref().map(|(id, name)| (id.as_str(), name.as_str())),
            active
                .as_ref()
                .map(|(id, name)| (id.as_str(), name.as_str())),
        );
        // Só enquanto a aba ainda mostra a resposta guardada, e não uma de um envio novo.
        let saved = opened
            .saved
            .as_ref()
            .filter(|(exchange, _)| {
                matches!(&draft.response, ResponseState::Complete(current, _) if Arc::ptr_eq(current, exchange))
            })
            .map(|(_, date)| {
                format!("Resposta guardada em {date}, de um envio anterior. Nada foi enviado.")
            });
        std::iter::once("Cópia do histórico: revise antes de enviar.".to_owned())
            .chain(opened.warnings.iter().cloned())
            .chain(environment)
            .chain(saved)
            .collect()
    }

    pub fn history_notice(&self, id: usize, cx: &App) -> Option<Stateful<Div>> {
        let notices = self.history_notices(id, cx);
        if notices.is_empty() {
            return None;
        }
        Some(
            div()
                .id("history-notice")
                .role(Role::Status)
                .aria_label(notices.join(" "))
                .mx_5()
                .mb(px(10.))
                .text_size(px(12.))
                .text_color(rgb(WARNING))
                .children(notices.into_iter().map(|notice| div().child(notice))),
        )
    }

    fn history_filters(&self, cx: &Context<Self>) -> Div {
        let selection = &self.history.selection;
        let mut collections: Vec<(&str, &str)> = Vec::new();
        let mut methods: Vec<&str> = Vec::new();
        // Vêm das entradas: incluem coleções excluídas e verbos personalizados.
        for entry in &self.history.listing.all {
            if !collections.iter().any(|(id, _)| *id == entry.collection_id) {
                collections.push((&entry.collection_id, &entry.collection_name));
            }
            if !methods.contains(&entry.method.as_str()) {
                methods.push(&entry.method);
            }
        }
        methods.sort_unstable();

        let collection_row = chip_row("Coleção")
            .child(
                chip(
                    "history-collection-all",
                    "Todas",
                    selection.collection.is_none(),
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.select_history(|selection| selection.collection = None, cx)
                })),
            )
            .children(collections.into_iter().enumerate().map(|(i, (id, name))| {
                let selected = selection.collection.as_deref() == Some(id);
                let id = id.to_owned();
                chip(("history-collection", i), name.to_owned(), selected).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.select_history(|selection| selection.collection = Some(id.clone()), cx)
                    },
                ))
            }));
        let method_row = chip_row("Método")
            .child(
                chip("history-method-all", "Todos", selection.method.is_none()).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.select_history(|selection| selection.method = None, cx)
                    }),
                ),
            )
            .children(methods.into_iter().enumerate().map(|(i, method)| {
                let selected = selection.method.as_deref() == Some(method);
                let method = method.to_owned();
                chip(("history-method", i), method.clone(), selected).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.select_history(|selection| selection.method = Some(method.clone()), cx)
                    },
                ))
            }));
        let status_row = chip_row("Status")
            .child(
                chip("history-status-all", "Todos", selection.status.is_none()).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.select_history(|selection| selection.status = None, cx)
                    }),
                ),
            )
            .children(
                StatusChoice::ALL
                    .into_iter()
                    .enumerate()
                    .map(|(i, status)| {
                        chip(
                            ("history-status", i),
                            status.title(),
                            selection.status == Some(status),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.select_history(|selection| selection.status = Some(status), cx)
                        }))
                    }),
            );
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(collection_row)
            .child(method_row)
            .child(status_row)
    }

    fn history_retention(&self, cx: &Context<Self>) -> Div {
        // Antes da primeira leitura, a retenção mostrada é só o padrão, não a do arquivo.
        let pending = self.history.reading == Reading::Pending;
        let current = self.history.listing.retention;
        let entries = chip_row("Guardar até").children(MAX_ENTRIES.into_iter().enumerate().map(
            |(i, max_entries)| {
                chip(
                    ("history-max-entries", i),
                    format!("{max_entries} envios"),
                    !pending && current.max_entries == max_entries,
                )
                .disabled(pending)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let next = Retention {
                        max_entries,
                        ..this.history.listing.retention
                    };
                    this.choose_retention(next, cx);
                }))
            },
        ));
        let ages = chip_row("Por").children(MAX_DAYS.into_iter().enumerate().map(|(i, days)| {
            let max_age = Duration::from_secs(days * DAY);
            chip(
                ("history-max-age", i),
                format!("{days} dias"),
                !pending && current.max_age == max_age,
            )
            .disabled(pending)
            .on_click(cx.listener(move |this, _, _, cx| {
                let next = Retention {
                    max_age,
                    ..this.history.listing.retention
                };
                this.choose_retention(next, cx);
            }))
        }));
        let confirmation = self.history.confirm.map(|confirm| {
            let question = match confirm {
                Confirm::Clear => "Apagar todo o histórico deste workspace?".to_owned(),
                Confirm::Retention(next) => format!(
                    "Guardar até {} envios por {} dias? O que passar disso é apagado.",
                    next.max_entries,
                    next.max_age.as_secs() / DAY
                ),
            };
            div()
                .flex()
                .flex_col()
                .gap_1()
                .child(note(question, WARNING))
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .px(px(6.))
                        .child(
                            chip("history-cancel", "Cancelar", false).on_click(cx.listener(
                                |this, _, _, cx| {
                                    this.history.confirm = None;
                                    cx.notify();
                                },
                            )),
                        )
                        .child(chip("history-confirm", "Apagar", false).on_click(
                            cx.listener(move |this, _, _, cx| this.apply_history(confirm, cx)),
                        )),
                )
        });
        div()
            .flex()
            .flex_col()
            .gap_1()
            .children(pending.then(|| note("Carregando…", TEXT_MUTED)))
            .child(entries)
            .child(ages)
            .child(self.keep_responses_row(pending, cx))
            .child(
                div().flex().px(px(6.)).child(
                    chip("history-clear", "Apagar tudo", false)
                        .disabled(pending)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.history.confirm = Some(Confirm::Clear);
                            cx.notify();
                        })),
                ),
            )
            .children(confirmation)
    }

    /// A opção de guardar o corpo das respostas, junto da retenção, com o aviso ao lado.
    fn keep_responses_row(&self, pending: bool, cx: &Context<Self>) -> Div {
        let keep = self.history.listing.keep_responses;
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px(px(6.))
            .child(
                div().flex().flex_wrap().child(
                    chip(
                        "history-keep-responses",
                        if keep {
                            "Guardar respostas: ligado"
                        } else {
                            "Guardar respostas: desligado"
                        },
                        keep,
                    )
                    .disabled(pending)
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.toggle_keep_responses(!keep, cx)),
                    ),
                ),
            )
            .child(note(KEEP_WARNING, WARNING))
            .child(note(
                if keep { KEEP_ON_NOTE } else { KEEP_OFF_NOTE },
                TEXT_MUTED,
            ))
    }

    /// Os dois itens marcados e o botão que compara.
    fn compare_row(&self, cx: &Context<Self>) -> Div {
        let marked = self.history.marked.len();
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px(px(6.))
            .child(note(
                format!("Marcados para comparar: {marked} de 2"),
                TEXT_MUTED,
            ))
            .child(
                chip("history-compare", "Comparar", false)
                    .disabled(marked != 2)
                    .on_click(cx.listener(|this, _, _, cx| this.compare_marked(cx))),
            )
    }

    /// O último comparativo, com `−` para a resposta mais antiga e `+` para a mais nova, além das cores.
    fn comparison_view(&self, cx: &Context<Self>) -> Option<Div> {
        let compared = self.history.comparison.as_ref()?;
        let rows: Vec<Div> = match &compared.result {
            Err(error) => vec![note(error.clone(), DANGER)],
            Ok(shown) => comparison_rows(shown),
        };
        // O Fechar fica no título, para ser alcançável sem rolar a lista que o comparativo empurra.
        Some(
            div()
                .flex()
                .flex_col()
                .gap_1()
                .px(px(6.))
                .py_1()
                .border_t_1()
                .border_color(rgb(BORDER))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_size(px(12.))
                                .child("Comparação"),
                        )
                        .child(chip("history-compare-close", "Fechar", false).on_click(
                            cx.listener(|this, _, _, cx| {
                                this.history.comparison = None;
                                cx.notify();
                            }),
                        )),
                )
                .children(rows),
        )
    }

    fn history_row(&self, entry: &Entry, cx: &Context<Self>) -> Div {
        let id = entry.id;
        let (status, color) = status_text(entry);
        let moment = chrono::DateTime::<chrono::Local>::from(entry.at()).format("%d/%m %H:%M:%S");
        let environment = entry.environment_name.as_deref().unwrap_or("Sem ambiente");
        let stored = body_note(entry).map_or_else(String::new, |note| format!(" · {note}"));
        let details = format!(
            "{moment} · {} ms · {environment}{stored}",
            entry.duration_ms
        );
        let marked = self.history.marked.contains(&id);
        // Só quem tem corpo guardado pode ser comparado.
        let mark = matches!(entry.body, Some(BodyState::Saved { .. })).then(|| {
            action(("history-mark", id as usize))
                .accessibility_label(format!(
                    "{} para comparar: {}",
                    if marked { "Desmarcar" } else { "Marcar" },
                    entry.request_name
                ))
                .flex_none()
                .px_1()
                .text_size(px(11.))
                .when(marked, |button| button.text_color(rgb(ACCENT)))
                .child(if marked { "Desmarcar" } else { "Marcar" })
                .on_click(cx.listener(move |this, _, _, cx| this.toggle_mark(id, cx)))
        });
        let method = HttpMethod::parse(&entry.method)
            .unwrap_or_else(|_| HttpMethod(SharedString::new_static("GET")));
        let open = action(("history-open", id as usize))
            .accessibility_label(format!(
                "Abrir para revisão: {} {} · {status} · {} · {details}",
                entry.method, entry.request_name, entry.url
            ))
            .flex_col()
            .items_start()
            .flex_1()
            .min_w_0()
            .gap(px(2.))
            .px(px(6.))
            .py_2()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(rgb(TEXT))
                    .child(method_label(&method).min_w_0().w_auto().max_w(px(64.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(entry.request_name.clone()),
                    )
                    .child(
                        div()
                            .flex_none()
                            .font_family(MONO)
                            .text_size(px(11.))
                            .text_color(rgb(color))
                            .child(status),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .truncate()
                    .font_family(MONO)
                    .text_size(px(11.))
                    .child(entry.url.clone()),
            )
            .child(div().w_full().truncate().text_size(px(11.)).child(details))
            .on_click(
                cx.listener(move |this, _, window, cx| this.open_history_entry(id, window, cx)),
            );
        div()
            .flex()
            .items_center()
            .child(open)
            .children(mark)
            .child(
                action(("history-remove", id as usize))
                    .size(px(22.))
                    .flex_none()
                    .child("×")
                    .accessibility_label(format!("Apagar do histórico: {}", entry.request_name))
                    .on_click(cx.listener(move |this, _, _, cx| this.remove_history_entry(id, cx))),
            )
    }

    pub fn history_list(&self, cx: &Context<Self>) -> Div {
        let history = &self.history;
        let list = div().flex().flex_col().gap_1();
        if history.file.is_none() {
            return list.child(note(NO_DIRECTORY, DANGER));
        }
        let empty = history.listing.shown.is_empty().then(|| {
            if history.selection.is_empty() {
                "Nenhum envio ainda. Clique em Enviar em uma requisição."
            } else {
                "Nenhum envio atende aos filtros."
            }
        });
        list.children(history.error().map(|error| note(error.to_owned(), DANGER)))
            .child(self.history_filters(cx))
            .child(self.history_retention(cx))
            .child(self.compare_row(cx))
            .children(self.comparison_view(cx))
            .children(empty.map(|text| note(text, TEXT_MUTED)))
            .children(
                history
                    .listing
                    .shown
                    .iter()
                    .map(|entry| self.history_row(entry, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ErrorFilter, Reading, Retention, RetentionChange, Selection, StatusChoice, retention_change,
    };

    #[test]
    fn retention_waits_for_the_first_read_and_confirms_when_it_failed() {
        let kept = Retention::default();
        let fewer = Retention {
            max_entries: 100,
            ..kept
        };
        let more = Retention {
            max_entries: 2000,
            ..kept
        };
        // Antes da leitura, nada se aplica, nem reduzir com entradas.
        assert_eq!(
            retention_change(Reading::Pending, kept, true, fewer),
            RetentionChange::Wait
        );
        assert_eq!(
            retention_change(Reading::Pending, kept, false, more),
            RetentionChange::Wait
        );
        // Leitura falhada: a retenção gravada é desconhecida, então sempre confirma.
        assert_eq!(
            retention_change(Reading::Failed, kept, false, more),
            RetentionChange::Confirm
        );
        assert_eq!(
            retention_change(Reading::Failed, kept, false, fewer),
            RetentionChange::Confirm
        );
        // Leitura feita: só reduzir com entradas confirma.
        assert_eq!(
            retention_change(Reading::Done, kept, false, fewer),
            RetentionChange::Apply
        );
        assert_eq!(
            retention_change(Reading::Done, kept, true, fewer),
            RetentionChange::Confirm
        );
        assert_eq!(
            retention_change(Reading::Done, kept, true, more),
            RetentionChange::Apply
        );
    }

    #[test]
    fn a_status_filter_is_a_range_or_any_failure_and_never_both() {
        for status in StatusChoice::ALL {
            let filter = Selection {
                status: Some(status),
                ..Selection::default()
            }
            .filter();
            let failure = status == StatusChoice::Failure;
            assert_eq!(filter.status.is_none(), failure, "{}", status.title());
            assert_eq!(filter.error, failure.then_some(ErrorFilter::Any));
        }
    }
}
