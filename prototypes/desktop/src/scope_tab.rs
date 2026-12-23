//! Aba de coleção ou pasta: variáveis e autenticação do escopo.

use gpui_kit::{
    assets::IconName,
    component::{
        Icon,
        input::{InputEvent, InputState},
    },
    prelude::*,
    *,
};

use crate::{
    TabKey, Workbench, action,
    auth::AuthInputs,
    completion::VariableTarget,
    pairs::{
        PairEditor, PairKind, fixed_cell, header_cell, input_cell, table, table_header, table_row,
    },
    store::{NodeRef, ScopeForm, scope_unsaved, sensitive_name, variable_name_error},
    theme::*,
};

/// Texto da edição em lote de cabeçalhos que não cabe na tabela.
const BATCH_INVALID: &str = "Corrija a edição em lote dos cabeçalhos";

pub struct ScopeTab {
    pub node: NodeRef,
    /// Fechada ou de item excluído. Continua na lista porque o índice identifica a aba.
    pub removed: bool,
    variables: Vec<ScopeRow>,
    pub auth: AuthInputs,
    /// Cabeçalhos que as requisições herdam; a mesma tabela da requisição, sem descrição.
    pub headers: PairEditor,
}

struct ScopeRow {
    name: Entity<InputState>,
    value: Entity<InputState>,
    masked: bool,
    revealed: bool,
    _subscriptions: [Subscription; 2],
}

impl ScopeRow {
    fn new(
        tab: usize,
        name: &str,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let masked = sensitive_name(name);
        let name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("nome")
                .default_value(name.to_owned())
        });
        let value = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("valor")
                .default_value(value.to_owned())
                .masked(masked)
        });
        let subscriptions = [&name, &value].map(|state| {
            cx.subscribe_in(
                state,
                window,
                move |this, _, event: &InputEvent, window, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.close_warning.edited();
                        this.scopes[tab].sync_masks(window, cx);
                    }
                    cx.notify();
                },
            )
        });
        Self {
            name,
            value,
            masked,
            revealed: false,
            _subscriptions: subscriptions,
        }
    }
}

impl ScopeTab {
    /// O que a aba mostra. Uma edição em lote inválida é erro, nunca uma lista vazia: sem ele, os
    /// cabeçalhos sumiriam do envio, da prévia e do cURL sem aviso.
    pub fn form(&self, cx: &App) -> Result<ScopeForm, String> {
        let headers = self
            .headers
            .snapshot(cx)
            .ok_or_else(|| format!("{BATCH_INVALID}."))?;
        Ok(ScopeForm {
            variables: self
                .variables
                .iter()
                .map(|row| {
                    (
                        row.name.read(cx).value().to_string(),
                        row.value.read(cx).value().to_string(),
                    )
                })
                .collect(),
            auth: self.auth.kind,
            auth_fields: self.auth.fields(cx),
            headers,
        })
    }

    /// Mascara o valor assim que o nome passa a ser de credencial.
    fn sync_masks(&mut self, window: &mut Window, cx: &mut App) {
        for row in &mut self.variables {
            let masked = !row.revealed && sensitive_name(&row.name.read(cx).value());
            if masked != row.masked {
                row.masked = masked;
                row.value
                    .update(cx, |input, cx| input.set_masked(masked, window, cx));
            }
        }
    }
}

impl Workbench {
    /// Abre a coleção ou pasta, reaproveitando a aba que já está aberta.
    pub fn open_scope(&mut self, node: NodeRef, window: &mut Window, cx: &mut Context<Self>) {
        let open = self
            .scopes
            .iter()
            .position(|tab| !tab.removed && tab.node == node);
        let index = match open {
            Some(index) => index,
            None => {
                let Some(form) = self.store.scope_form(&node) else {
                    self.save_error = Some("A pasta ou coleção não existe mais.".to_owned());
                    cx.notify();
                    return;
                };
                let index = self.scopes.len();
                let variables = form
                    .variables
                    .iter()
                    .map(|(name, value)| ScopeRow::new(index, name, value, window, cx))
                    .collect();
                let auth = AuthInputs::new(
                    TabKey::Scope(index),
                    form.auth,
                    &form.auth_fields,
                    window,
                    cx,
                );
                let headers = PairEditor::new(
                    VariableTarget::Scope(index),
                    PairKind::Headers,
                    &form.headers,
                    window,
                    cx,
                )
                .without_description();
                self.scopes.push(ScopeTab {
                    node,
                    removed: false,
                    variables,
                    auth,
                    headers,
                });
                index
            }
        };
        self.open_tab(TabKey::Scope(index), cx);
    }

    pub fn scope_dirty(&self, id: usize, cx: &App) -> bool {
        let tab = &self.scopes[id];
        !tab.removed
            && self
                .store
                .scope_form(&tab.node)
                .is_some_and(|saved| scope_unsaved(&saved, &tab.form(cx)))
    }

    /// Primeira aba de escopo aberta com edição em lote inválida. Enquanto ela existir, envio,
    /// cópia e prévia param com este motivo, pois o que está digitado não entraria neles.
    pub fn scope_batch_error(&self, cx: &App) -> Option<String> {
        let id = (0..self.scopes.len())
            .find(|&id| !self.scopes[id].removed && self.scopes[id].form(cx).is_err())?;
        let of = if self.scope_kind(id) == "Pasta" {
            "da pasta"
        } else {
            "da coleção"
        };
        Some(format!(
            "{BATCH_INVALID} {of} \"{}\" antes de continuar.",
            self.scope_name(id)
        ))
    }

    pub fn scope_name(&self, id: usize) -> String {
        self.store
            .node_name(&self.scopes[id].node)
            .unwrap_or_default()
    }

    fn scope_kind(&self, id: usize) -> &'static str {
        if matches!(self.scopes[id].node, NodeRef::Folder { .. }) {
            "Pasta"
        } else {
            "Coleção"
        }
    }

    /// Salva a aba e devolve se deu certo.
    pub fn save_scope(&mut self, id: usize, cx: &mut Context<Self>) -> bool {
        let active = self.active_environment_change();
        let saves_active = active != crate::store::Active::Keep;
        let form = match self.scopes[id].form(cx) {
            Ok(form) => form,
            Err(_) => {
                self.save_error = Some(format!("{BATCH_INVALID} antes de salvar."));
                cx.notify();
                return false;
            }
        };
        let name = self.scope_name(id);
        let result = self
            .store
            .save_scope(&self.scopes[id].node, &form, active)
            .map(|()| {
                if saves_active {
                    self.active_environment_touched = false;
                }
            })
            .map_err(|error| format!("\"{name}\" não foi salva. {error}"));
        let saved = result.is_ok();
        self.report_save(result, cx);
        saved
    }

    pub fn scope_editor(&self, id: usize, window: &Window, cx: &Context<Self>) -> Stateful<Div> {
        let tab = &self.scopes[id];
        let dirty = self.scope_dirty(id, cx);
        let invalid_variable = tab.variables.iter().find_map(|variable| {
            let name = variable.name.read(cx).value().to_string();
            if name.is_empty() {
                None
            } else {
                variable_name_error(&name)
            }
        });
        let save_label = crate::save_label(dirty);
        div()
            .id("scope-editor")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!(
                                        "{} {}",
                                        self.scope_kind(id),
                                        self.scope_name(id)
                                    )),
                            )
                            .child(div().flex_1())
                            .child(
                                action("save-scope")
                                    .accessibility_label(save_label)
                                    .h(px(30.))
                                    .px(px(14.))
                                    .gap(px(6.))
                                    .flex_none()
                                    .border_1()
                                    .border_color(rgb(BORDER_STRONG))
                                    .text_color(rgb(if dirty { TEXT } else { TEXT_MUTED }))
                                    .child(Icon::new(IconName::Save).size(px(14.)))
                                    .child(save_label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.save_scope(id, cx);
                                    })),
                            ),
                    )
                    .child(div().text_color(rgb(TEXT_MUTED)).child(
                        "Autenticação usada pelas requisições que escolhem Herdar. \"Herdar\" \
                         aqui passa a decisão ao nível de cima.",
                    ))
                    .child(self.auth_editor(TabKey::Scope(id), &tab.auth, cx))
                    .child(div().text_color(rgb(TEXT_MUTED)).child(
                        "Variáveis deste escopo. A requisição vence o ambiente, que vence as \
                         pastas, da mais interna para a externa, e depois a coleção.",
                    ))
                    .child(
                        table()
                            .child(
                                table_header()
                                    .child(header_cell("Variável", 1.))
                                    .child(header_cell("Valor", 1.4))
                                    .child(fixed_cell(90., true))
                                    .child(fixed_cell(40., true)),
                            )
                            .children(tab.variables.iter().enumerate().map(|(row, variable)| {
                                let sensitive = sensitive_name(&variable.name.read(cx).value());
                                table_row(("scope-variable", variable.name.entity_id()), true)
                                    .child(input_cell(&variable.name, 1., true, window, cx))
                                    .child(input_cell(&variable.value, 1.4, true, window, cx))
                                    .child(fixed_cell(90., true).when(sensitive, |cell| {
                                        cell.child(
                                            action("show-variable")
                                                .px_2()
                                                .text_color(rgb(ACCENT_TEXT))
                                                .child(if variable.revealed {
                                                    "Ocultar"
                                                } else {
                                                    "Mostrar"
                                                })
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        let tab = &mut this.scopes[id];
                                                        let variable = &mut tab.variables[row];
                                                        variable.revealed = !variable.revealed;
                                                        tab.sync_masks(window, cx);
                                                        cx.notify();
                                                    },
                                                )),
                                        )
                                    }))
                                    .child(
                                        fixed_cell(40., true).child(
                                            action("remove")
                                                .size(px(28.))
                                                .child("×")
                                                .accessibility_label("Remover variável")
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.scopes[id].variables.remove(row);
                                                    this.close_warning.edited();
                                                    cx.notify();
                                                })),
                                        ),
                                    )
                            })),
                    )
                    .when_some(invalid_variable, |editor, notice| {
                        editor.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(DANGER))
                                .child(notice),
                        )
                    })
                    .child(
                        action("add-scope-variable")
                            .self_start()
                            .text_color(rgb(ACCENT_TEXT))
                            .child("+ Adicionar variável")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let row = ScopeRow::new(id, "", "", window, cx);
                                this.scopes[id].variables.push(row);
                                cx.notify();
                            })),
                    )
                    .child(div().text_color(rgb(TEXT_MUTED)).child(
                        "Cabeçalhos que as requisições deste escopo herdam. Uma requisição \
                         com o mesmo nome substitui o valor daqui.",
                    ))
                    .child(tab.headers.render(window, cx)),
            )
    }
}
