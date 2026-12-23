//! Caixas de nome, de exclusão, de fechamento de aba e de importação.

use std::{rc::Rc, sync::Arc};

use gpui_kit::{
    component::input::{Escape as InputEscape, Input, InputEvent, InputState},
    prelude::*,
    *,
};

use crate::{
    TabKey, Workbench, action,
    import::{Stop, stop, stops, summary_view},
    store::{
        Change, Import, NodeRef, Summary,
        export::{Kind, Prepared},
    },
    theme::*,
};

// Escolha entre as opções de um menu ou de uma caixa, só com o teclado.
actions!(escolhas, [PickNext, PickPrevious, PickConfirm]);

pub const CHOICES_CONTEXT: &str = "MyhttpChoices";

pub fn bind_keys(cx: &mut App) {
    let context = Some(CHOICES_CONTEXT);
    cx.bind_keys([
        KeyBinding::new("down", PickNext, context),
        KeyBinding::new("right", PickNext, context),
        KeyBinding::new("tab", PickNext, context),
        KeyBinding::new("up", PickPrevious, context),
        KeyBinding::new("left", PickPrevious, context),
        KeyBinding::new("shift-tab", PickPrevious, context),
        KeyBinding::new("enter", PickConfirm, context),
        KeyBinding::new("space", PickConfirm, context),
    ]);
}

pub enum NameTarget {
    NewCollection,
    NewFolder { collection: String, parent: String },
    Rename(NodeRef),
}

/// Ação que começa com a escolha do formato, antes do seletor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Transfer {
    Import,
    Export,
}

pub enum Dialog {
    Name {
        target: NameTarget,
        input: Entity<InputState>,
        error: Option<String>,
        _subscription: Subscription,
    },
    Delete {
        node: NodeRef,
        question: String,
        loss: String,
        highlighted: usize,
    },
    Close {
        tab: TabKey,
        highlighted: usize,
    },
    Import {
        import: Rc<Import>,
        summary: Summary,
        highlighted: usize,
        /// Rolagem da lista de duplicatas.
        scroll: ScrollHandle,
    },
    /// Qual formato importar ou exportar; a escolha abre o seletor de arquivo ou de pasta.
    Choose {
        transfer: Transfer,
        highlighted: usize,
    },
    /// O que a exportação grava, já preparado; só é gravado se for confirmado.
    Export {
        export: Arc<Prepared>,
        /// Há alterações não salvas, que a exportação não leva.
        unsaved: bool,
        highlighted: usize,
    },
}

impl Dialog {
    fn answers(&self) -> &'static [&'static str] {
        match self {
            Self::Name { .. } => &["Cancelar", "Confirmar"],
            // A primeira opção, já marcada, não apaga nada.
            Self::Delete { .. } => &["Cancelar", "Excluir"],
            Self::Close { .. } => &["Salvar", "Descartar", "Cancelar"],
            Self::Import { summary, .. } if summary.is_empty() => &["Cancelar"],
            Self::Import { .. } => &["Cancelar", "Importar"],
            Self::Choose {
                transfer: Transfer::Import,
                ..
            } => &["Cancelar", "Arquivo", "Pasta do Git"],
            Self::Choose {
                transfer: Transfer::Export,
                ..
            } => &["Cancelar", "Pasta para o Git", "Arquivo do Insomnia"],
            Self::Export { .. } => &["Cancelar", "Exportar"],
        }
    }
}

impl Workbench {
    pub fn open_dialog(&mut self, dialog: Dialog, window: &mut Window, cx: &mut Context<Self>) {
        let focus = match &dialog {
            Dialog::Name { input, .. } => input.read(cx).focus_handle(cx),
            _ => self.dialog_focus.clone(),
        };
        self.tree.close_menu();
        self.return_focus = window.focused(cx);
        self.environment_popup = None;
        self.dialog = Some(dialog);
        window.on_next_frame(move |window, cx| focus.focus(window, cx));
        cx.notify();
    }

    pub fn ask_name(
        &mut self,
        target: NameTarget,
        current: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Nome")
                .default_value(current.to_owned())
        });
        input.update(cx, |input, cx| input.select_all(window, cx));
        let subscription =
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.answer(1, window, cx);
                }
            });
        self.open_dialog(
            Dialog::Name {
                target,
                input,
                error: None,
                _subscription: subscription,
            },
            window,
            cx,
        );
    }

    /// Fecha a caixa. A pergunta de fechar a aba, a de importação (que abre sozinha depois da
    /// leitura) e as de importar e exportar não levam o foco à árvore, onde Delete agiria sobre o
    /// item selecionado.
    pub fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self.return_focus.take();
        if let Some(
            Dialog::Close { .. }
            | Dialog::Import { .. }
            | Dialog::Choose { .. }
            | Dialog::Export { .. },
        ) = self.dialog.take()
        {
            previous
                .unwrap_or_else(|| self.focus.clone())
                .focus(window, cx);
        } else {
            self.focus_tree(window, cx);
        }
        cx.notify();
    }

    fn answer(&mut self, choice: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = &self.dialog else {
            return;
        };
        match dialog {
            Dialog::Name { target, input, .. } if choice == 1 => {
                let name = input.read(cx).value().to_string();
                let change = match target {
                    NameTarget::NewCollection => Change::NewCollection { name },
                    NameTarget::NewFolder { collection, parent } => Change::NewFolder {
                        collection: collection.clone(),
                        parent: parent.clone(),
                        name,
                    },
                    NameTarget::Rename(node) => Change::Rename(node.clone(), name),
                };
                match self.change(change, window, cx) {
                    Ok(created) => {
                        self.tree.reveal(created);
                        self.close_dialog(window, cx);
                    }
                    Err(failure) => {
                        if let Some(Dialog::Name { error, .. }) = &mut self.dialog {
                            *error = Some(failure);
                        }
                        cx.notify();
                    }
                }
            }
            Dialog::Delete { node, .. } if choice == 1 => {
                let change = Change::Delete(node.clone());
                self.close_dialog(window, cx);
                if let Err(error) = self.change(change, window, cx) {
                    self.save_error = Some(error);
                }
            }
            &Dialog::Close { tab, .. } => {
                self.close_dialog(window, cx);
                if choice < 2 {
                    // A aba sai da tela, e com ela o que tinha o foco.
                    self.focus.focus(window, cx);
                }
                match choice {
                    0 => self.save_and_close(tab, window, cx),
                    1 => self.discard_and_close(tab, window, cx),
                    _ => {}
                }
            }
            Dialog::Import {
                import, summary, ..
            } if choice == 1 => {
                let import = import.clone();
                let skipped = summary.skipped();
                self.close_dialog(window, cx);
                self.apply_import(&import, &skipped, window, cx);
            }
            Dialog::Choose { transfer, .. } if choice > 0 => {
                let transfer = *transfer;
                self.close_dialog(window, cx);
                match (transfer, choice) {
                    (Transfer::Import, 1) => self.pick_import(false, window, cx),
                    (Transfer::Import, _) => self.pick_import(true, window, cx),
                    (Transfer::Export, 1) => self.pick_export(Kind::Folder, window, cx),
                    (Transfer::Export, _) => self.pick_export(Kind::Insomnia, window, cx),
                }
            }
            Dialog::Export { export, .. } if choice == 1 => {
                let export = export.clone();
                self.close_dialog(window, cx);
                self.write_export(export, cx);
            }
            _ => self.close_dialog(window, cx),
        }
    }

    /// Enter ou espaço no que está destacado: uma resposta ou, na importação, uma duplicata.
    fn confirm_highlighted(
        &mut self,
        position: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = &self.dialog else {
            return;
        };
        let answers = dialog.answers().len();
        if matches!(dialog, Dialog::Import { .. })
            && !matches!(stop(position, answers), Stop::Answer(_))
        {
            self.choose_duplicates(position, answers, window, cx);
        } else {
            self.answer(position, window, cx);
        }
    }

    fn highlight_answer(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let answers = dialog.answers().len();
        let length = match dialog {
            Dialog::Import { summary, .. } => stops(answers, summary.duplicates.len()),
            _ => answers,
        };
        if let Dialog::Delete { highlighted, .. }
        | Dialog::Close { highlighted, .. }
        | Dialog::Import { highlighted, .. }
        | Dialog::Choose { highlighted, .. }
        | Dialog::Export { highlighted, .. } = dialog
        {
            *highlighted = (*highlighted + if forward { 1 } else { length - 1 }) % length;
            cx.notify();
        }
        if let Dialog::Import {
            highlighted,
            scroll,
            ..
        } = dialog
            && let Stop::Duplicate(row) = stop(*highlighted, answers)
        {
            scroll.scroll_to_item(row);
        }
    }

    pub fn dialog_layer(&self, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let dialog = self.dialog.as_ref()?;
        let answers = dialog.answers();
        let (title, highlighted) = match dialog {
            Dialog::Name { target, .. } => (
                match target {
                    NameTarget::NewCollection => "Nova coleção".to_owned(),
                    NameTarget::NewFolder { .. } => "Nova pasta".to_owned(),
                    NameTarget::Rename(_) => "Renomear".to_owned(),
                },
                1,
            ),
            Dialog::Delete {
                question,
                highlighted,
                ..
            } => (question.clone(), *highlighted),
            Dialog::Import {
                summary,
                highlighted,
                ..
            } => (
                if summary.is_empty() {
                    "Nada a importar".to_owned()
                } else {
                    "Importar para o workspace?".to_owned()
                },
                *highlighted,
            ),
            Dialog::Choose {
                transfer,
                highlighted,
            } => (
                match transfer {
                    Transfer::Import => "Importar de onde?",
                    Transfer::Export => "Exportar para onde?",
                }
                .to_owned(),
                *highlighted,
            ),
            Dialog::Export { highlighted, .. } => {
                ("Exportar o workspace?".to_owned(), *highlighted)
            }
            &Dialog::Close { tab, highlighted } => {
                let name = match tab {
                    TabKey::Request(id) => self.drafts[id].name.read(cx).value().to_string(),
                    TabKey::Scope(id) => self.scope_name(id),
                    TabKey::Environment(id) => self.environments[id].label(cx).to_string(),
                    TabKey::Network => "Rede".to_owned(),
                    TabKey::Run => "Executar".to_owned(),
                };
                (
                    format!("\"{name}\" tem alterações não salvas."),
                    highlighted,
                )
            }
        };
        let buttons = answers.iter().enumerate().map(|(choice, &label)| {
            action(("dialog-answer", choice))
                .accessibility_label(label)
                .h(px(32.))
                .px_3()
                .border_1()
                .border_color(rgb(if choice == highlighted {
                    ACCENT
                } else {
                    BORDER_STRONG
                }))
                .text_color(rgb(TEXT))
                .child(label)
                .on_click(cx.listener(move |this, _, window, cx| this.answer(choice, window, cx)))
        });
        let card = div()
            .id("dialog")
            .role(Role::Dialog)
            .aria_label(title.clone())
            .flex()
            .flex_col()
            .gap_3()
            .w(px(420.))
            .max_w_full()
            .p_4()
            .rounded(px(10.))
            .bg(rgb(BG_RAISED))
            .border_1()
            .border_color(rgb(BORDER_STRONG))
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title));
        let card = match dialog {
            Dialog::Name { input, error, .. } => card
                .on_action(cx.listener(|this, _: &InputEscape, window, cx| {
                    this.close_dialog(window, cx);
                }))
                .child(
                    div()
                        .rounded_md()
                        .border_1()
                        .border_color(rgb(BORDER_STRONG))
                        .bg(rgb(BG_FIELD))
                        .px_2()
                        .child(Input::new(input).appearance(false).aria_label("Nome")),
                )
                .when_some(error.clone(), |card, error| {
                    card.child(div().text_color(rgb(DANGER)).child(error))
                }),
            Dialog::Delete { loss, .. } => {
                card.child(div().text_color(rgb(TEXT_SECONDARY)).child(loss.clone()))
            }
            Dialog::Close { .. } | Dialog::Choose { .. } => card,
            Dialog::Export {
                export, unsaved, ..
            } => card.child(crate::export::export_summary_view(export, *unsaved)),
            Dialog::Import {
                summary, scroll, ..
            } => card
                .child(summary_view(summary))
                .when(!summary.duplicates.is_empty(), |card| {
                    card.child(self.duplicates_view(
                        summary,
                        answers.len(),
                        highlighted,
                        scroll,
                        cx,
                    ))
                }),
        };
        // Quebra a linha quando os botões não cabem no cartão, em vez de estourar a largura.
        let card = card.child(
            div()
                .flex()
                .flex_wrap()
                .justify_end()
                .gap_2()
                .children(buttons),
        );
        let card = if matches!(dialog, Dialog::Name { .. }) {
            card
        } else {
            card.key_context(CHOICES_CONTEXT)
                .track_focus(&self.dialog_focus)
                .on_action(cx.listener(|this, _: &PickNext, _, cx| this.highlight_answer(true, cx)))
                .on_action(
                    cx.listener(|this, _: &PickPrevious, _, cx| this.highlight_answer(false, cx)),
                )
                .on_action(cx.listener(move |this, _: &PickConfirm, window, cx| {
                    this.confirm_highlighted(highlighted, window, cx)
                }))
        };
        Some(
            div()
                .id("dialog-scrim")
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .bg(Hsla::from(rgb(POPOVER_SHADOW)).opacity(0.55))
                .child(card),
        )
    }
}
