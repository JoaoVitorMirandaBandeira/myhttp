//! Ação "Importar…": escolha do arquivo, confirmação do que entra e gravação.

use std::{collections::BTreeSet, rc::Rc};

use gpui_kit::{component::checkbox::Checkbox, prelude::*, *};

use crate::{
    Section, Workbench, action,
    dialog::Dialog,
    environments::Environment,
    store::{self, Import, NodeRef, Summary},
    theme::*,
};

/// Avisos desenhados na confirmação; os demais só são contados.
const SHOWN_WARNINGS: usize = 200;
/// Duplicatas listadas na confirmação; as demais só são contadas.
const SHOWN_DUPLICATES: usize = 200;

/// Onde o teclado pode estar na confirmação.
#[derive(Debug, PartialEq, Eq)]
pub enum Stop {
    Answer(usize),
    MarkAll,
    UnmarkAll,
    Duplicate(usize),
}

/// As respostas vêm primeiro, para "Cancelar" começar marcada; depois delas, a volta do
/// teclado continua no topo da lista de duplicatas.
pub fn stop(position: usize, answers: usize) -> Stop {
    match position.checked_sub(answers) {
        None => Stop::Answer(position),
        Some(0) => Stop::MarkAll,
        Some(1) => Stop::UnmarkAll,
        Some(row) => Stop::Duplicate(row - 2),
    }
}

/// Quantas posições o teclado percorre.
pub fn stops(answers: usize, duplicates: usize) -> usize {
    match duplicates {
        0 => answers,
        _ => answers + 2 + duplicates.min(SHOWN_DUPLICATES),
    }
}

impl Workbench {
    /// Pede o arquivo, ou a pasta exportada pelo Git se `folder`, e a interpreta fora da thread
    /// da interface. Um novo pedido abandona o anterior.
    pub fn pick_import(&mut self, folder: bool, window: &mut Window, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: !folder,
            directories: folder,
            multiple: false,
            prompt: Some("Importar".into()),
        });
        self.importing = Some(cx.spawn_in(window, async move |view, cx| {
            let result = match receiver.await {
                Ok(Ok(paths)) => {
                    // Escolha cancelada.
                    let Some(path) = paths.and_then(|mut paths| paths.pop()) else {
                        return;
                    };
                    cx.background_executor()
                        .spawn(async move {
                            if folder {
                                store::read_import_folder(&path)
                            } else {
                                store::read_import(&path)
                            }
                        })
                        .await
                }
                Ok(Err(error)) => Err(format!("Não foi possível escolher a origem: {error}")),
                Err(_) => return,
            };
            let _ = view.update_in(cx, |this, window, cx| {
                this.confirm_import(result, window, cx);
            });
        }));
    }

    fn confirm_import(
        &mut self,
        result: Result<Import, String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opened = result.and_then(|import| {
            // Outra pergunta aberta enquanto o arquivo era lido não é substituída.
            if self.dialog.is_some() {
                return Err("Feche a caixa aberta e importe de novo.".to_owned());
            }
            let summary = self.store.preview_import(&import)?;
            self.open_dialog(
                Dialog::Import {
                    import: Rc::new(import),
                    summary,
                    highlighted: 0,
                    scroll: ScrollHandle::new(),
                },
                window,
                cx,
            );
            Ok(())
        });
        if let Err(error) = opened {
            self.report_import(error);
        }
        cx.notify();
    }

    /// Grava a importação confirmada. As abas e os rascunhos abertos ficam como estão.
    pub fn apply_import(
        &mut self,
        import: &Import,
        skipped: &BTreeSet<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let before = self.store.workspace().environments.len();
        match self.store.import(import, skipped) {
            Ok(collection) => {
                self.save_error = None;
                // Requisições e ambientes importados entram na prévia da execução aberta.
                self.run_refresh(cx);
                // Nada marcado e nada novo: a janela fica onde estava.
                if collection.is_none() && self.store.workspace().environments.len() == before {
                    cx.notify();
                    return;
                }
                // Os ambientes entram no fim; a lista da janela não é refeita.
                for slot in before..self.store.workspace().environments.len() {
                    let form = store::env_form(&self.store.workspace().environments[slot]);
                    self.environments
                        .push(Environment::new(&form, Some(slot), window, cx));
                }
                self.section = if collection.is_some() {
                    Section::Collections
                } else {
                    Section::Environments
                };
                self.tree.reveal(collection.map(NodeRef::Collection));
                self.focus_tree(window, cx);
            }
            Err(error) => self.report_import(error),
        }
        cx.notify();
    }

    fn report_import(&mut self, error: String) {
        self.save_error = Some(format!("A importação não foi feita. {error}"));
    }

    /// Alterna, marca ou desmarca duplicatas e leva o destaque do teclado junto, também quando
    /// a escolha vem do mouse.
    pub fn choose_duplicates(
        &mut self,
        position: usize,
        answers: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(Dialog::Import {
            summary,
            highlighted,
            ..
        }) = &mut self.dialog
        else {
            return;
        };
        match stop(position, answers) {
            Stop::Answer(_) => return,
            Stop::MarkAll => summary.select_all(true),
            Stop::UnmarkAll => summary.select_all(false),
            Stop::Duplicate(row) => {
                if let Some(duplicate) = summary.duplicates.get_mut(row) {
                    duplicate.selected = !duplicate.selected;
                }
            }
        }
        *highlighted = position;
        // O clique pode ter focado a caixa ou o botão, e o espaço seguinte agiria nele também.
        self.dialog_focus.focus(window, cx);
        cx.notify();
    }

    /// Botões de marcar e desmarcar todas e a lista rolável, com uma caixa por duplicata.
    pub fn duplicates_view(
        &self,
        summary: &Summary,
        answers: usize,
        highlighted: usize,
        scroll: &ScrollHandle,
        cx: &Context<Self>,
    ) -> Div {
        let total = summary.duplicates.len();
        let selected = summary
            .duplicates
            .iter()
            .filter(|duplicate| duplicate.selected)
            .count();
        let marks = ["Marcar todas", "Desmarcar todas"]
            .into_iter()
            .enumerate()
            .map(|(at, label)| {
                let position = answers + at;
                action(("import-mark", at))
                    .accessibility_label(label)
                    .h(px(28.))
                    .px_2()
                    .border_1()
                    .border_color(rgb(if position == highlighted {
                        ACCENT
                    } else {
                        BORDER_STRONG
                    }))
                    .text_color(rgb(TEXT))
                    .child(label)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_duplicates(position, answers, window, cx);
                    }))
            });
        let rows = summary
            .duplicates
            .iter()
            .take(SHOWN_DUPLICATES)
            .enumerate()
            .map(|(row, duplicate)| {
                // As duas primeiras posições depois das respostas são os botões acima.
                let position = answers + 2 + row;
                div()
                    .id(("import-duplicate", row))
                    .flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_1()
                    .py(px(2.))
                    .rounded(px(4.))
                    .when(position == highlighted, |line| {
                        line.bg(rgb(BG_RAIL_SELECTED))
                    })
                    .child(
                        Checkbox::new("selected")
                            .accessibility_label(duplicate.label.clone())
                            .checked(duplicate.selected)
                            .on_change(cx.listener(move |this, _, window, cx| {
                                this.choose_duplicates(position, answers, window, cx);
                            })),
                    )
                    // O nome também marca a caixa, pela mesma rotina do clique nela.
                    .child(
                        div()
                            .id(("import-duplicate-label", row))
                            .min_w_0()
                            .child(duplicate.label.clone())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.choose_duplicates(position, answers, window, cx);
                            })),
                    )
            });
        let hidden = total.saturating_sub(SHOWN_DUPLICATES);
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div().flex().items_center().gap_2().children(marks).child(
                    div()
                        .text_color(rgb(TEXT_SECONDARY))
                        .child(format!("{selected} de {total} marcadas")),
                ),
            )
            .child(
                div()
                    .id("import-duplicates")
                    .track_scroll(scroll)
                    .flex()
                    .flex_col()
                    .max_h(px(96.))
                    .overflow_y_scroll()
                    .children(rows),
            )
            .when(hidden > 0, |view| {
                view.child(div().text_color(rgb(TEXT_SECONDARY)).child(format!(
                    "Há mais {hidden} não listada(s); os botões acima valem para todas."
                )))
            })
    }
}

/// Lista rolável do que entra e dos avisos.
pub fn summary_view(summary: &Summary) -> Stateful<Div> {
    let collections = summary.entering_collections();
    let environments = summary.entering_environments();
    let requests: usize = collections.iter().map(|(_, count)| count).sum();
    let totals = format!(
        "Coleções: {} · Requisições: {requests} · Ambientes: {}",
        collections.len(),
        environments.len()
    );
    let nothing = !summary.is_empty() && collections.is_empty() && environments.is_empty();
    let entries = collections
        .into_iter()
        .map(|(name, count)| format!("Coleção \"{name}\": {count} requisição(ões)."))
        .chain(
            environments
                .into_iter()
                .map(|name| format!("Ambiente \"{name}\".")),
        )
        .chain(nothing.then(|| "Nada marcado para entrar.".to_owned()));
    let hidden = summary.warnings.len().saturating_sub(SHOWN_WARNINGS);
    let warnings = summary
        .warnings
        .iter()
        .take(SHOWN_WARNINGS)
        .map(|warning| format!("Aviso: {warning}"))
        .chain((hidden > 0).then(|| format!("Há mais {hidden} aviso(s) não listado(s).")));
    div()
        .id("import-summary")
        // Com a lista de duplicatas, os botões ainda precisam caber na janela mínima.
        .max_h(px(if summary.duplicates.is_empty() {
            240.
        } else {
            96.
        }))
        .overflow_y_scroll()
        .text_color(rgb(TEXT_SECONDARY))
        .child(div().text_color(rgb(TEXT)).child(totals))
        .children(entries.map(|line| div().child(line)))
        .children(warnings.map(|line| div().mt_1().text_color(rgb(WARNING)).child(line)))
}

#[cfg(test)]
mod tests {
    use super::{SHOWN_DUPLICATES, Stop, stop, stops};

    #[test]
    fn o_teclado_percorre_respostas_botoes_e_duplicatas_exibidas() {
        assert_eq!(stops(2, 0), 2, "sem duplicatas, só as respostas");
        let walk: Vec<Stop> = (0..stops(2, 2)).map(|position| stop(position, 2)).collect();
        assert_eq!(
            walk,
            [
                Stop::Answer(0),
                Stop::Answer(1),
                Stop::MarkAll,
                Stop::UnmarkAll,
                Stop::Duplicate(0),
                Stop::Duplicate(1),
            ]
        );
        let length = stops(2, SHOWN_DUPLICATES + 50);
        assert_eq!(stop(length - 1, 2), Stop::Duplicate(SHOWN_DUPLICATES - 1));
    }
}
