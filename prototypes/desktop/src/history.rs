//! Seção Histórico da janela. As leituras e gravações do arquivo rodam em segundo plano.

use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use gpui_kit::{prelude::*, *};
use myhttp_history::{Entry, ErrorFilter, Filter, History, HistoryError, Retention};

use crate::{
    Draft, HttpMethod, Workbench, action, method_label,
    store::{
        Dispatch, Edit, Listing, Recording, Screen, Snapshot, environment_warning, load_history,
        prune_history,
    },
    theme::*,
};

const DAY: u64 = 24 * 60 * 60;
const MAX_ENTRIES: [usize; 3] = [100, 500, 2000];
const MAX_DAYS: [u64; 3] = [7, 30, 90];
const NO_DIRECTORY: &str =
    "Sem diretório de dados (XDG_DATA_HOME ou HOME): os envios não vão para o histórico.";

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
        Recording::new(move |outcome, duration| {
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
            Confirm::Clear => self.write_history(
                "O histórico não foi apagado.",
                |history| history.clear(),
                cx,
            ),
            Confirm::Retention(retention) => self.write_history(
                "A retenção não foi alterada.",
                move |history| history.set_retention(retention, SystemTime::now()),
                cx,
            ),
        }
        cx.notify();
    }

    fn remove_history_entry(&mut self, id: u64, cx: &mut Context<Self>) {
        self.write_history(
            "A entrada não foi apagada.",
            move |history| history.remove(id, SystemTime::now()).map(|_| ()),
            cx,
        );
    }

    /// Abre a entrada numa aba nova, para revisar. Nada é enviado.
    fn open_history_entry(&mut self, id: u64, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self
            .history
            .listing
            .shown
            .iter()
            .find(|entry| entry.id == id)
        else {
            return;
        };
        let reopened = self.store.reopen_history(entry);
        let environment = entry
            .environment_id
            .clone()
            .zip(entry.environment_name.clone());
        let index = self.drafts.len();
        let mut draft = Draft::new(index, None, &reopened.request, window, cx);
        draft.collection_id = reopened.collection_id;
        // Sem a base, o que o formulário não mostra, como pasta e variáveis, se perderia.
        draft.base = Some(reopened.request);
        self.history.opened.insert(
            draft.draft_id.clone(),
            Opened {
                warnings: reopened.warnings,
                environment,
            },
        );
        self.drafts.push(draft);
        self.select(index, cx);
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
        std::iter::once("Cópia do histórico: revise antes de enviar.".to_owned())
            .chain(opened.warnings.iter().cloned())
            .chain(environment)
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

    fn history_row(&self, entry: &Entry, cx: &Context<Self>) -> Div {
        let id = entry.id;
        let (status, color) = status_text(entry);
        let moment = chrono::DateTime::<chrono::Local>::from(entry.at()).format("%d/%m %H:%M:%S");
        let environment = entry.environment_name.as_deref().unwrap_or("Sem ambiente");
        let details = format!("{moment} · {} ms · {environment}", entry.duration_ms);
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
        div().flex().items_center().child(open).child(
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
