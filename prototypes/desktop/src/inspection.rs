//! O que a janela passa ao núcleo e o que mostra da resposta dele antes do envio.

use std::collections::HashMap;

use gpui_kit::{prelude::*, *};
use myhttp_core::HeaderState;

use crate::{
    Workbench, action,
    pairs::{fixed_cell, flexible_cell, header_cell, table, table_header, table_row},
    store::{
        EffectiveAuth, FROM_VAULT, GraphQlPreview, InheritedView, Inspected, Scopes, Screen,
        auth_label, fake_examples,
    },
    theme::*,
    upload::render_upload_preview,
};

impl Workbench {
    /// Ambiente ativo e escopos alterados, como estão nos editores.
    pub fn screen(&self, cx: &App) -> Screen {
        self.screen_for(self.active_environment, cx)
    }

    /// Como `screen`, para o ambiente dado. Um envio usa o ambiente que estava ativo no clique,
    /// mesmo que o usuário troque o ativo enquanto ele roda.
    pub fn screen_for(&self, environment: Option<usize>, cx: &App) -> Screen {
        Screen {
            environment: environment.map(|id| self.environments[id].form(cx)),
            environment_slot: environment.and_then(|id| self.environments[id].slot),
            // Uma aba com edição em lote inválida não tem formulário: quem chama a barra antes,
            // com o motivo (`scope_batch_error`).
            scopes: (0..self.scopes.len())
                .filter(|&id| self.scope_dirty(id, cx))
                .filter_map(|id| {
                    Some((self.scopes[id].node.clone(), self.scopes[id].form(cx).ok()?))
                })
                .collect(),
        }
    }

    /// Escopos da requisição, com as alterações que ainda estão na tela.
    pub fn request_scopes(&self, id: usize, cx: &App) -> Option<Scopes> {
        let draft = &self.drafts[id];
        self.store
            .scopes(
                draft.slot,
                draft.collection_id.as_deref(),
                draft.base.as_ref(),
                &self.screen(cx),
            )
            .ok()
    }

    /// Definições cruas vencedoras das variáveis que o usuário definiu, com a precedência do
    /// núcleo, para o aviso de JSON. Valores do cofre ficam trocados por `FROM_VAULT`.
    pub fn user_values(&self, id: usize, cx: &App) -> HashMap<SharedString, SharedString> {
        self.request_scopes(id, cx)
            .map(|scopes| {
                scopes
                    .raw_definitions()
                    .into_iter()
                    .map(|(name, value)| (name.into(), value.into()))
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Valor final das variáveis da requisição, com a precedência do núcleo. Os dados falsos
    /// entram com o exemplo, para não aparecer como ausentes; o envio gera outro valor.
    pub fn effective_values(&self, id: usize, cx: &App) -> HashMap<SharedString, SharedString> {
        self.scope_values(id, cx)
            .map(|mut values| {
                for (name, example) in fake_examples() {
                    values.entry(name.into()).or_insert_with(|| example.into());
                }
                values
            })
            .unwrap_or_default()
    }

    /// Variáveis do usuário; `None` se os escopos da requisição não montam.
    fn scope_values(&self, id: usize, cx: &App) -> Option<HashMap<SharedString, SharedString>> {
        self.request_scopes(id, cx).map(|scopes| {
            scopes
                .values(false, None)
                .into_iter()
                .map(|(name, value)| (name.into(), value.into()))
                .collect()
        })
    }

    pub fn inspection(&self, id: usize, cx: &App) -> Result<Inspected, String> {
        if let Some(error) = self.scope_batch_error(cx) {
            return Err(error);
        }
        let edit = self.drafts[id].edit(cx)?;
        self.store.inspect(&edit, &self.screen(cx))
    }

    /// Desativa, nesta requisição, ou reativa o cabeçalho herdado de mesmo nome.
    pub fn toggle_inherited_header(&mut self, id: usize, name: &str, cx: &mut Context<Self>) {
        let off = &mut self.drafts[id].inherited_off;
        if off.iter().any(|item| item.eq_ignore_ascii_case(name)) {
            // Tira todas as grafias do nome: um arquivo pode ter `X-A` e `x-a` ao mesmo tempo.
            off.retain(|item| !item.eq_ignore_ascii_case(name));
        } else {
            off.push(name.to_owned());
        }
        self.touch(id, cx);
        cx.notify();
    }

    /// Cabeçalhos herdados de coleção e pastas, só leitura, com a origem e a opção de desativar
    /// cada um nesta requisição. Sem herdados, não há nada na tela, nem controle focável.
    pub fn inherited_headers_panel(&self, id: usize, cx: &Context<Self>) -> Option<Div> {
        let headers = self.inspection(id, cx).ok()?.headers;
        if headers.is_empty() {
            return None;
        }
        let rows = headers.into_iter().enumerate().map(|(row, header)| {
            let name = header.name.clone();
            let control = match header.state {
                HeaderState::Replaced => None,
                HeaderState::Active => Some("Desativar"),
                HeaderState::Disabled => Some("Reativar"),
            };
            table_row(
                ("inherited-header", row),
                header.state != HeaderState::Disabled,
            )
            .font_family(MONO)
            .child(
                flexible_cell(1.)
                    .text_color(rgb(ACCENT_TEXT))
                    .child(header.name),
            )
            .child(flexible_cell(1.).child(shown_value(&header.value)))
            .child(flexible_cell(1.4).child(format!(
                "{} · {}",
                header.origin,
                state_label(header.state)
            )))
            .child(fixed_cell(110., true).when_some(control, |cell, label| {
                cell.child(
                    action("toggle-inherited-header")
                        .px_2()
                        .text_size(px(12.))
                        .text_color(rgb(ACCENT_TEXT))
                        .child(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.toggle_inherited_header(id, &name, cx);
                        })),
                )
            }))
        });
        Some(
            div()
                .flex()
                .flex_col()
                .gap_2()
                .pb_3()
                .child(div().text_color(rgb(TEXT_MUTED)).child(
                    "Herdados de coleção e pastas. Só leitura: a coleção ou a pasta é quem os edita.",
                ))
                .child(
                    table()
                        .child(
                            table_header()
                                .child(header_cell("Cabeçalho", 1.))
                                .child(header_cell("Valor", 1.))
                                .child(header_cell("Origem", 1.4))
                                .child(fixed_cell(110., true)),
                        )
                        .children(rows),
                ),
        )
    }

    /// Regra de autenticação em vigor, mesmo que o formulário não possa ser enviado.
    pub fn effective_rule(&self, id: usize, cx: &Context<Self>) -> Div {
        let draft = &self.drafts[id];
        let scopes = self.store.scopes(
            draft.slot,
            draft.collection_id.as_deref(),
            draft.base.as_ref(),
            &self.screen(cx),
        );
        let edited = draft
            .edit(cx)
            .ok()
            .and_then(|edit| self.store.edited(&edit).ok());
        match scopes {
            Ok(scopes) => rule_line(scopes.rule(draft.auth.kind, edited.as_ref()), cx),
            Err(error) => div().text_color(rgb(DANGER)).child(error),
        }
    }

    /// Prévia: ambiente, regra de autenticação, erros e cada variável usada.
    pub fn preview_panel(&self, id: usize, cx: &Context<Self>) -> Div {
        let mut content = div().flex().flex_col().gap_2().child(
            div()
                .text_color(rgb(TEXT_MUTED))
                .child(format!("Ambiente ativo: {}", self.environment_name(cx))),
        );
        if self.drafts[id].script_count(cx) > 0 {
            // A prévia não roda scripts: os valores abaixo são os de antes deles.
            content =
                content.child(div().text_color(rgb(TEXT_MUTED)).child(
                    "Os scripts não foram executados: os valores abaixo podem mudar no envio.",
                ));
        }
        let inspected = match self.inspection(id, cx) {
            Ok(inspected) => inspected,
            Err(error) => {
                return content
                    .child(self.effective_rule(id, cx))
                    .child(div().text_color(rgb(DANGER)).child(error));
            }
        };
        let content = content
            .child(rule_line(inspected.auth, cx))
            .children(render_inherited_preview(inspected.headers, cx))
            .when_some(inspected.upload.as_ref(), |panel, upload| {
                panel.child(render_upload_preview(upload))
            })
            .when_some(inspected.graphql.as_ref(), |panel, graphql| {
                panel.child(render_graphql_preview(graphql))
            })
            .children(
                inspected
                    .errors
                    .into_iter()
                    .map(|error| div().text_color(rgb(DANGER)).child(error)),
            );
        if inspected.variables.is_empty() {
            return content.child(
                div()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Nenhuma variável resolvida nesta requisição."),
            );
        }
        content.child(
            table()
                .child(
                    table_header()
                        .child(header_cell("Variável", 1.))
                        .child(header_cell("Valor", 1.4))
                        .child(header_cell("Origem", 1.6)),
                )
                .children(
                    inspected
                        .variables
                        .into_iter()
                        .enumerate()
                        .map(|(row, variable)| {
                            let origin = if variable.overrides.is_empty() {
                                variable.origin
                            } else {
                                format!(
                                    "{} (sobrepõe {})",
                                    variable.origin,
                                    variable.overrides.join(", ")
                                )
                            };
                            let value = if variable.value.is_empty() {
                                "(vazio)".to_owned()
                            } else {
                                variable.value
                            };
                            table_row(("used-variable", row), true)
                                .font_family(MONO)
                                .child(
                                    flexible_cell(1.)
                                        .text_color(rgb(ACCENT_TEXT))
                                        .child(variable.name),
                                )
                                .child(flexible_cell(1.4).child(value))
                                .child(flexible_cell(1.6).child(origin))
                        }),
                ),
        )
    }
}

/// Valor de um cabeçalho herdado na tela; vazio aparece como tal.
fn shown_value(value: &str) -> String {
    if value.is_empty() {
        "(vazio)".to_owned()
    } else {
        value.to_owned()
    }
}

/// Estado de um cabeçalho herdado, em texto.
fn state_label(state: HeaderState) -> &'static str {
    match state {
        HeaderState::Active => "enviado",
        HeaderState::Replaced => "substituído",
        HeaderState::Disabled => "desativado nesta requisição",
    }
}

/// Cabeçalhos herdados na prévia, com a origem e o botão que leva até a coleção ou pasta.
fn render_inherited_preview(headers: Vec<InheritedView>, cx: &Context<Workbench>) -> Option<Div> {
    if headers.is_empty() {
        return None;
    }
    Some(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Cabeçalhos herdados"),
            )
            .children(headers.into_iter().enumerate().map(|(row, header)| {
                let node = header.node.clone();
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .font_family(MONO)
                    .text_color(rgb(TEXT_SECONDARY))
                    .child(format!(
                        "{}: {} · origem: {} · {}",
                        header.name,
                        shown_value(&header.value),
                        header.origin,
                        state_label(header.state)
                    ))
                    .when_some(node, |line, node| {
                        line.child(
                            action(("open-inherited-origin", row))
                                .h(px(28.))
                                .px_3()
                                .border_1()
                                .border_color(rgb(BORDER_STRONG))
                                .text_color(rgb(ACCENT_TEXT))
                                .child("Ir para a origem")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_scope(node.clone(), window, cx);
                                })),
                        )
                    })
            })),
    )
}

/// Consulta e variáveis GraphQL, como o envio as manda, com os valores mascarados.
fn render_graphql_preview(graphql: &GraphQlPreview) -> Div {
    let block = |text: &str| {
        div()
            .font_family(MONO)
            .text_color(rgb(TEXT_SECONDARY))
            .children(text.lines().map(|line| {
                div().child(if line.is_empty() {
                    " ".to_owned()
                } else {
                    line.to_owned()
                })
            }))
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_color(rgb(TEXT_MUTED)).child("Consulta GraphQL"))
        .child(block(&graphql.query))
        .child(div().text_color(rgb(TEXT_MUTED)).child("Variáveis GraphQL"))
        .child(block(&graphql.variables))
}

/// A regra, a origem e o botão que leva até a pasta ou coleção que a define.
fn rule_line(rule: EffectiveAuth, cx: &Context<Workbench>) -> Div {
    let mut text = format!(
        "Regra efetiva: {} · origem: {}",
        auth_label(rule.kind),
        rule.origin
    );
    if rule.from_vault {
        text = format!("{text} · valor: {FROM_VAULT}");
    }
    div()
        .flex()
        .items_center()
        .gap_3()
        .text_color(rgb(TEXT_SECONDARY))
        .child(text)
        .when_some(rule.node, |line, node| {
            line.child(
                action("open-auth-origin")
                    .h(px(28.))
                    .px_3()
                    .border_1()
                    .border_color(rgb(BORDER_STRONG))
                    .text_color(rgb(ACCENT_TEXT))
                    .child(format!("Ir para {}", rule.origin))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_scope(node.clone(), window, cx);
                    })),
            )
        })
}
