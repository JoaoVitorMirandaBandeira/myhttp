use std::collections::HashMap;

use gpui_kit::{
    component::{
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
    },
    prelude::*,
    *,
};
use myhttp_core::{read_pair_lines, write_pair_line};

use crate::store::{
    Row, carry_bare, continued, keep_origins, query_parts, query_string, sensitive_header,
};
use crate::{
    Workbench, action,
    completion::{self, CompletionSource, VariableTarget},
    field,
    theme::*,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PairKind {
    Params,
    Headers,
    UrlEncoded,
}

pub struct PairEditor {
    raw: Entity<TextareaState>,
    rows: Vec<PairRow>,
    separator: char,
    bulk: bool,
    invalid_bulk: bool,
    /// A edição em lote foi pedida uma vez com valores sensíveis ocultos.
    confirm_bulk: bool,
    owner: VariableTarget,
    kind: PairKind,
    /// Mostra a coluna Descrição. As tabelas de escopo não a têm: o arquivo não guarda descrição.
    described: bool,
    _raw_subscription: Subscription,
}

pub struct PairRow {
    pub key: Entity<InputState>,
    pub value: Entity<InputState>,
    description: Entity<InputState>,
    pub enabled: bool,
    /// Chave ou valor digitados aqui, e não na URL.
    from_table: bool,
    /// Sem `=` na URL, como `flag`. Um valor digitado torna `=` obrigatório.
    bare: bool,
    masked: bool,
    /// O usuário pediu para ver o valor de um cabeçalho sensível.
    revealed: bool,
    _subscriptions: [Subscription; 3],
}

impl PairEditor {
    pub fn new(
        owner: VariableTarget,
        kind: PairKind,
        data: &[Row],
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let separator = if kind == PairKind::Headers { ':' } else { '=' };
        let raw = cx.new(|cx| TextareaState::new(window, cx).rows(4));
        let raw_subscription = cx.subscribe_in(
            &raw,
            window,
            move |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) && this.pair_editor(owner, kind).bulk {
                    this.pair_editor_mut(owner, kind).remember_bulk_bare(cx);
                    this.pairs_changed(owner, kind, window, cx);
                }
            },
        );
        let mut editor = Self {
            raw,
            rows: Vec::new(),
            separator,
            bulk: false,
            invalid_bulk: false,
            confirm_bulk: false,
            owner,
            kind,
            described: true,
            _raw_subscription: raw_subscription,
        };
        editor.rows = data
            .iter()
            .map(|row| {
                let mut pair = editor.row(
                    &row.key,
                    &row.value,
                    &row.description,
                    row.enabled,
                    window,
                    cx,
                );
                pair.bare = row.bare;
                pair
            })
            .collect();
        editor
    }

    /// Sem a coluna Descrição, como nas tabelas de escopo.
    pub fn without_description(mut self) -> Self {
        self.described = false;
        self
    }

    /// Linhas como estão na tela, incluindo as desativadas; `None` se a edição em lote
    /// for inválida.
    pub fn snapshot(&self, cx: &App) -> Option<Vec<Row>> {
        let description = |index: usize| {
            if !self.described {
                return String::new();
            }
            self.rows
                .get(index)
                .map(|row| row.description.read(cx).value().to_string())
                .unwrap_or_default()
        };
        if self.bulk {
            let mut rows: Vec<Row> = parse(&self.raw.read(cx).value(), self.separator)?
                .into_iter()
                .enumerate()
                .map(|(index, (key, value, enabled))| Row {
                    key: key.to_owned(),
                    value: value.to_owned(),
                    description: description(index),
                    enabled,
                    from_table: false,
                    bare: false,
                })
                .collect();
            keep_origins(&self.origins(cx), &mut rows, true);
            carry_bare(&self.origins(cx), &mut rows);
            return Some(rows);
        }
        Some(
            self.rows
                .iter()
                .enumerate()
                .map(|(index, row)| Row {
                    key: row.key.read(cx).value().to_string(),
                    value: row.value.read(cx).value().to_string(),
                    description: description(index),
                    enabled: row.enabled,
                    from_table: row.from_table,
                    bare: row.bare,
                })
                .collect(),
        )
    }

    /// Pares das linhas e a origem de cada um, para mantê-la quando a tabela é refeita.
    fn origins(&self, cx: &App) -> Vec<Row> {
        self.rows
            .iter()
            .map(|row| Row {
                key: row.key.read(cx).value().to_string(),
                value: row.value.read(cx).value().to_string(),
                enabled: row.enabled,
                from_table: row.from_table,
                bare: row.bare,
                ..Row::default()
            })
            .collect()
    }

    fn mark_typed(&mut self, input: EntityId, cx: &App) {
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|row| [row.key.entity_id(), row.value.entity_id()].contains(&input))
        {
            row.from_table = true;
            row.bare = still_bare(
                row.bare,
                input == row.value.entity_id(),
                &row.value.read(cx).value(),
            );
        }
    }

    /// Com o texto do lote válido, cada linha da tabela que continua nele recebe o `bare`
    /// que o texto deixou. Sem isso, `flag=x` seguido de `flag=` voltaria a ser `flag`.
    fn remember_bulk_bare(&mut self, cx: &App) {
        let Some(next) = self.snapshot(cx) else {
            return;
        };
        for (old, row) in continued(&self.origins(cx), &next).into_iter().zip(&next) {
            if let Some(old) = old {
                self.rows[old].bare = row.bare;
            }
        }
    }

    fn row(
        &self,
        key: &str,
        value: &str,
        description: &str,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> PairRow {
        // Um nome com variável começa oculto, até `sync_masks` resolvê-lo.
        let masked = self.kind == PairKind::Headers && sensitive_header(key, |_| None);
        let [key, value, description] = [
            ("chave", key, false),
            ("valor", value, masked),
            ("descrição", description, false),
        ]
        .map(|(hint, value, masked)| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(hint)
                    .default_value(value.to_owned())
                    .masked(masked)
            })
        });
        let (owner, kind) = (self.owner, self.kind);
        let key_state = key.clone();
        let subscriptions = [(0u8, &key), (1, &value), (2, &description)].map(|(column, state)| {
            let key_state = key_state.clone();
            cx.subscribe_in(
                state,
                window,
                move |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.pair_editor_mut(owner, kind)
                            .mark_typed(input.entity_id(), cx);
                        this.pairs_changed(owner, kind, window, cx);
                        if let Some(source) = pair_source(owner, kind, column, &key_state) {
                            this.completion_input_changed(&source, input, cx);
                        }
                    }
                    InputEvent::Focus => cx.notify(),
                    InputEvent::Blur => {
                        this.completion_blurred(input, cx);
                        cx.notify();
                    }
                    _ => {}
                },
            )
        });
        PairRow {
            key,
            value,
            description,
            enabled,
            from_table: false,
            bare: false,
            masked,
            revealed: false,
            _subscriptions: subscriptions,
        }
    }

    fn replace(
        &mut self,
        rows: Vec<(&str, &str, bool)>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) {
        // Só se chega aqui vindo da edição em lote, que é a tabela em texto.
        let mut origins: Vec<Row> = rows
            .iter()
            .map(|&(key, value, _)| Row {
                key: key.to_owned(),
                value: value.to_owned(),
                ..Row::default()
            })
            .collect();
        keep_origins(&self.origins(cx), &mut origins, true);
        carry_bare(&self.origins(cx), &mut origins);
        self.rows = rows
            .into_iter()
            .zip(origins)
            .enumerate()
            .map(|(i, ((key, value, enabled), origin))| {
                let description = self
                    .rows
                    .get(i)
                    .map(|p| p.description.read(cx).value())
                    .unwrap_or_default();
                let mut row = self.row(key, value, &description, enabled, window, cx);
                row.from_table = origin.from_table;
                row.bare = origin.bare;
                row
            })
            .collect();
    }

    pub fn read_url(&mut self, url: &str, window: &mut Window, cx: &mut Context<Workbench>) {
        if self.bulk {
            let raw = self.raw.read(cx).value();
            if let Some(rows) = parse(&raw, self.separator) {
                self.replace(rows, window, cx);
            }
        }
        let descriptions: Vec<_> = self
            .rows
            .iter()
            .filter(|row| row.enabled)
            .map(|row| row.description.read(cx).value())
            .collect();
        let previous: Vec<Row> = self
            .origins(cx)
            .into_iter()
            .filter(|row| row.enabled)
            .collect();
        let mut origins: Vec<Row> = query_parts(url)
            .map(|(key, value, has_equals)| Row {
                key: key.to_owned(),
                value: value.to_owned(),
                bare: !has_equals,
                ..Row::default()
            })
            .collect();
        keep_origins(&previous, &mut origins, false);
        let active: Vec<_> = origins
            .into_iter()
            .enumerate()
            .map(|(i, origin)| {
                let description = descriptions.get(i).map_or("", |s| s.as_ref());
                let mut row = self.row(&origin.key, &origin.value, description, true, window, cx);
                row.from_table = origin.from_table;
                row.bare = origin.bare;
                row
            })
            .collect();
        self.rows.retain(|row| !row.enabled);
        self.rows.splice(..0, active);
        if self.bulk {
            let text = self.serialize_rows(true, cx);
            self.raw.update(cx, |s, cx| s.set_value(text, window, cx));
        }
    }

    pub fn url_query(&self, cx: &App) -> Option<String> {
        Some(query_string(&self.snapshot(cx)?))
    }

    /// Mascara os valores de cabeçalhos de credencial que não foram revelados. `values`
    /// resolve as variáveis do nome.
    pub fn sync_masks(
        &mut self,
        values: &HashMap<SharedString, SharedString>,
        window: &mut Window,
        cx: &mut App,
    ) {
        if self.kind != PairKind::Headers {
            return;
        }
        for row in &mut self.rows {
            let masked = !row.revealed
                && sensitive_header(&row.key.read(cx).value(), |name| {
                    values
                        .get(&SharedString::new(name))
                        .map(|value| value.as_ref())
                });
            if masked != row.masked {
                row.masked = masked;
                row.value
                    .update(cx, |input, cx| input.set_masked(masked, window, cx));
            }
        }
    }

    /// Há valor de credencial escondido que a edição em lote mostraria.
    fn hides_secrets(&self, cx: &App) -> bool {
        self.rows
            .iter()
            .any(|row| row.masked && !row.value.read(cx).value().is_empty())
    }

    pub fn count(&self, cx: &App) -> usize {
        if self.bulk {
            return parse(&self.raw.read(cx).value(), self.separator)
                .unwrap_or_default()
                .iter()
                .filter(|(_, _, enabled)| *enabled)
                .count();
        }
        self.rows
            .iter()
            .filter(|row| row.enabled && !row.key.read(cx).value().is_empty())
            .count()
    }

    fn serialize_rows(&self, include_disabled: bool, cx: &App) -> String {
        self.rows
            .iter()
            .filter(|row| include_disabled || row.enabled)
            .filter_map(|row| {
                let key = row.key.read(cx).value();
                let value = row.value.read(cx).value();
                if key.is_empty() && value.is_empty() {
                    return None;
                }
                let line = write_pair_line(&key, &value, self.separator, row.enabled);
                // Uma linha incompleta continua no texto, para ser corrigida ali.
                Some(line.unwrap_or_else(|_| {
                    let prefix = if row.enabled { "" } else { "# " };
                    format!("{prefix}{key}{}{value}", self.separator)
                }))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn toggle_mode(&mut self, window: &mut Window, cx: &mut Context<Workbench>) {
        if self.bulk {
            let raw = self.raw.read(cx).value();
            let Some(rows) = parse(&raw, self.separator) else {
                self.invalid_bulk = true;
                return;
            };
            self.replace(rows, window, cx);
            self.invalid_bulk = false;
        } else {
            if self.hides_secrets(cx) && !self.confirm_bulk {
                self.confirm_bulk = true;
                return;
            }
            self.confirm_bulk = false;
            let text = self.serialize_rows(true, cx);
            self.raw
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
        self.bulk = !self.bulk;
    }

    pub fn preferred_height(&self) -> f32 {
        if self.bulk {
            220.
        } else {
            154. + 34. * self.rows.len() as f32
        }
    }

    pub fn render(&self, window: &Window, cx: &Context<Workbench>) -> Div {
        let (owner, kind) = (self.owner, self.kind);
        let (title, hint, add) = match kind {
            PairKind::Params => (
                "Query params",
                "Sincronizado com a URL",
                "+ Adicionar parâmetro",
            ),
            PairKind::Headers => (
                "Cabeçalhos",
                "Aceita {{variáveis}}",
                "+ Adicionar cabeçalho",
            ),
            _ => ("", "", "+ Adicionar campo"),
        };
        let mut content = div().flex().flex_col().when(!title.is_empty(), |content| {
            content.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .pb_2()
                    .child(div().flex_1().text_color(rgb(TEXT_MUTED)).child(title))
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(TEXT_SUBTLE))
                            .child(hint),
                    )
                    .child(
                        action("bulk-edit")
                            .text_color(rgb(ACCENT_TEXT))
                            .child(if self.bulk {
                                "Ver tabela"
                            } else if self.confirm_bulk {
                                "Mostrar e editar em lote"
                            } else {
                                "Edição em lote"
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.pair_editor_mut(owner, kind).toggle_mode(window, cx);
                                cx.notify();
                            })),
                    ),
            )
        });
        if self.confirm_bulk && !self.bulk {
            content = content.child(
                div()
                    .pb_2()
                    .text_size(px(12.))
                    .text_color(rgb(WARNING))
                    .child("Há valores sensíveis ocultos; a edição em lote os mostra em texto."),
            );
        }
        if self.bulk {
            return content
                .child(field().child(Textarea::new(&self.raw).appearance(false).font_family(MONO)))
                .child(
                    div()
                        .mt_2()
                        .text_size(px(12.))
                        .text_color(rgb(TEXT_MUTED))
                        .child(if self.invalid_bulk {
                            "Corrija as linhas sem chave ou separador antes de voltar à tabela."
                        } else if self.separator == '=' {
                            "Use nome=valor. Prefixe com # e espaço para desativar."
                        } else {
                            "Use Nome: valor. Prefixe com # e espaço para desativar."
                        }),
                );
        }
        content = content.child(
            table()
                .child(
                    table_header()
                        .child(fixed_cell(40., false))
                        .child(header_cell("Chave", 1.))
                        .child(header_cell("Valor", 1.))
                        .when(self.described, |header| {
                            header.child(header_cell("Descrição", 1.2))
                        })
                        .child(fixed_cell(40., true)),
                )
                .children(self.rows.iter().enumerate().map(|(i, row)| {
                    table_row(("pair", row.key.entity_id()), row.enabled)
                        .child(
                            fixed_cell(40., false).child(
                                Checkbox::new("enabled")
                                    .accessibility_label("Ativar")
                                    .checked(row.enabled)
                                    .on_change(cx.listener(move |this, enabled, window, cx| {
                                        this.pair_editor_mut(owner, kind).rows[i].enabled =
                                            *enabled;
                                        this.pairs_changed(owner, kind, window, cx);
                                    })),
                            ),
                        )
                        .child(completion_input_cell(
                            &row.key,
                            1.,
                            true,
                            pair_source(owner, kind, 0, &row.key),
                            window,
                            cx,
                        ))
                        .child(
                            completion_input_cell(
                                &row.value,
                                1.,
                                true,
                                pair_source(owner, kind, 1, &row.key),
                                window,
                                cx,
                            )
                            .when(row.masked || row.revealed, |cell| {
                                cell.child(
                                    action("show-header")
                                        .flex_none()
                                        .px_1()
                                        .text_size(px(12.))
                                        .text_color(rgb(ACCENT_TEXT))
                                        .child(if row.revealed { "Ocultar" } else { "Mostrar" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            let editor = this.pair_editor_mut(owner, kind);
                                            editor.rows[i].revealed = !editor.rows[i].revealed;
                                            cx.notify();
                                        })),
                                )
                            }),
                        )
                        .when(self.described, |line| {
                            line.child(input_cell(&row.description, 1.2, false, window, cx))
                        })
                        .child(
                            fixed_cell(40., true).child(
                                action("remove")
                                    .size(px(28.))
                                    .child("×")
                                    .accessibility_label("Remover")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.pair_editor_mut(owner, kind).rows.remove(i);
                                        this.pairs_changed(owner, kind, window, cx);
                                    })),
                            ),
                        )
                })),
        );
        content.child(
            action("add-pair")
                .self_start()
                .mt(px(10.))
                .text_color(rgb(ACCENT_TEXT))
                .child(add)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let editor = this.pair_editor_mut(owner, kind);
                    let row = editor.row("", "", "", true, window, cx);
                    editor.rows.push(row);
                    this.pairs_changed(owner, kind, window, cx);
                })),
        )
    }
}

/// Se a linha continua sem `=` depois de digitar. Digitar um valor põe o `=`: `flag` vira
/// `flag=valor`, e esvaziado fica `flag=`.
fn still_bare(bare: bool, value_typed: bool, value: &str) -> bool {
    bare && (!value_typed || value.is_empty())
}

pub fn table() -> Div {
    div()
        .overflow_hidden()
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(BORDER))
}

pub fn table_header() -> Div {
    div()
        .flex()
        .h(px(34.))
        .bg(rgb(BG_SIDEBAR))
        .text_color(rgb(TEXT_MUTED))
        .text_size(px(12.))
}

pub fn table_row(id: impl Into<ElementId>, enabled: bool) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .min_h(px(34.))
        .border_t_1()
        .border_color(rgb(BORDER))
        .hover(|s| s.bg(rgb(BG_ROW_HOVER)))
        .opacity(if enabled { 1. } else { 0.5 })
}

pub fn fixed_cell(width: f32, border: bool) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(width))
        .flex_none()
        .when(border, |cell| cell.border_l_1().border_color(rgb(BORDER)))
}

pub fn flexible_cell(weight: f32) -> Div {
    div()
        .flex_basis(px(0.))
        .flex_grow(weight)
        .min_w_0()
        .flex()
        .items_center()
        .px_3()
        .border_l_1()
        .border_color(rgb(BORDER))
}

pub fn header_cell(label: &'static str, weight: f32) -> Div {
    flexible_cell(weight).child(label)
}

pub fn input_cell(
    state: &Entity<InputState>,
    weight: f32,
    mono: bool,
    window: &Window,
    cx: &App,
) -> Div {
    flexible_cell(weight)
        .when(state.read(cx).focus_handle(cx).is_focused(window), |cell| {
            cell.bg(rgb(BG_RAISED))
        })
        .child(
            Input::new(state)
                .appearance(false)
                .text_size(px(BASE_SIZE))
                .w_full()
                .when(mono, |input| input.font_family(MONO)),
        )
}

/// A fonte de sugestões de uma célula de par, pela coluna: cabeçalhos têm nomes e valores, os
/// outros pares têm só variáveis, e a descrição não tem sugestões. O valor do cabeçalho precisa da
/// chave da mesma linha.
fn pair_source(
    owner: VariableTarget,
    kind: PairKind,
    column: u8,
    key: &Entity<InputState>,
) -> Option<CompletionSource> {
    match (kind, column) {
        (PairKind::Headers, 0) => Some(CompletionSource::HeaderKey { target: owner }),
        (PairKind::Headers, 1) => Some(CompletionSource::HeaderValue {
            target: owner,
            key: key.clone(),
        }),
        (_, 0 | 1) => Some(CompletionSource::Variables(owner)),
        _ => None,
    }
}

fn completion_input_cell(
    state: &Entity<InputState>,
    weight: f32,
    mono: bool,
    source: Option<CompletionSource>,
    window: &Window,
    cx: &Context<Workbench>,
) -> Div {
    flexible_cell(weight)
        .when(state.read(cx).focus_handle(cx).is_focused(window), |cell| {
            cell.bg(rgb(BG_RAISED))
        })
        .child(completion::input_with_completion(
            state,
            source,
            cx,
            Input::new(state)
                .appearance(false)
                .text_size(px(BASE_SIZE))
                .w_full()
                .when(mono, |input| input.font_family(MONO)),
        ))
}

/// Nome, valor e se está ativa, como o núcleo lê; `None` se alguma linha não tem nome.
pub fn parse(text: &str, separator: char) -> Option<Vec<(&str, &str, bool)>> {
    read_pair_lines(text, separator)
        .map(|line| (!line.name.is_empty()).then_some((line.name, line.value, line.enabled)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{parse, still_bare};

    #[test]
    fn typing_a_value_gives_a_bare_name_its_equals_sign() {
        // Digitar na chave não muda nada, qualquer que seja o valor.
        assert!(still_bare(true, false, ""));
        assert!(still_bare(true, false, "x"));
        assert!(!still_bare(true, true, "x"));
        // Um evento no valor que continua vazio não põe o `=`.
        assert!(still_bare(true, true, ""));
        // Esvaziado depois, o `=` não volta a sumir.
        assert!(!still_bare(false, true, ""));
    }

    #[test]
    fn bulk_edit_keeps_disabled_rows_and_values_with_separators() {
        assert_eq!(
            parse("ordem=data=asc\n# limite=20\n", '='),
            Some(vec![("ordem", "data=asc", true), ("limite", "20", false)])
        );
        assert!(parse("linha inválida", '=').is_none());
        assert!(parse(":sem chave", ':').is_none());
    }

    #[test]
    fn bulk_edit_keeps_the_spaces_of_a_value() {
        assert_eq!(
            parse("a=  dois espaços \n# b= um", '='),
            Some(vec![("a", "  dois espaços ", true), ("b", " um", false)])
        );
        // Em cabeçalhos, os espaços iniciais não fazem parte do valor.
        assert_eq!(parse("A:  x", ':'), Some(vec![("A", "x", true)]));
    }
}
