use std::{collections::HashMap, path::PathBuf};

use gpui_kit::{
    component::{
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState, Textarea, TextareaState},
        select::{Select, SelectEvent},
    },
    prelude::*,
    *,
};

use crate::body::{file_name, pick_file};
use crate::store::{Row, keep_origins, query_pairs, sensitive_header};
use crate::{Choice, ChoiceState, Icon, IconName, Workbench, action, choice, field, theme::*};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PairKind {
    Params,
    Headers,
    FormData,
    UrlEncoded,
}

const FIELD_TYPES: [&str; 2] = ["Texto", "Arquivo"];

struct FormKind {
    select: ChoiceState,
    file_mode: bool,
    path: Option<PathBuf>,
    _subscription: Subscription,
}

pub struct PairEditor {
    raw: Entity<TextareaState>,
    rows: Vec<PairRow>,
    separator: char,
    bulk: bool,
    invalid_bulk: bool,
    /// A edição em lote foi pedida uma vez com valores sensíveis ocultos.
    confirm_bulk: bool,
    request: usize,
    kind: PairKind,
    _raw_subscription: Subscription,
}

pub struct PairRow {
    pub key: Entity<InputState>,
    pub value: Entity<InputState>,
    description: Entity<InputState>,
    pub enabled: bool,
    /// Chave ou valor digitados aqui, e não na URL.
    from_table: bool,
    masked: bool,
    /// O usuário pediu para ver o valor de um cabeçalho sensível.
    revealed: bool,
    _subscriptions: [Subscription; 3],
    form: Option<FormKind>,
}

impl PairEditor {
    pub fn new(
        request: usize,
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
                if matches!(event, InputEvent::Change) && this.pair_editor(request, kind).bulk {
                    this.pairs_changed(request, kind, window, cx);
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
            request,
            kind,
            _raw_subscription: raw_subscription,
        };
        editor.rows = data
            .iter()
            .map(|row| {
                editor.row(
                    &row.key,
                    &row.value,
                    &row.description,
                    row.enabled,
                    window,
                    cx,
                )
            })
            .collect();
        editor
    }

    /// Linhas como estão na tela, incluindo as desativadas; `None` se a edição em lote
    /// for inválida.
    pub fn snapshot(&self, cx: &App) -> Option<Vec<Row>> {
        let description = |index: usize| {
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
                })
                .collect();
            keep_origins(&self.origins(cx), &mut rows, true);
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
                ..Row::default()
            })
            .collect()
    }

    fn mark_typed(&mut self, input: EntityId) {
        if let Some(row) = self
            .rows
            .iter_mut()
            .find(|row| [row.key.entity_id(), row.value.entity_id()].contains(&input))
        {
            row.from_table = true;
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
        let (request, kind) = (self.request, self.kind);
        let subscriptions = [&key, &value, &description].map(|state| {
            cx.subscribe_in(
                state,
                window,
                move |this, input, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.pair_editor_mut(request, kind)
                            .mark_typed(input.entity_id());
                        this.pairs_changed(request, kind, window, cx);
                    }
                    InputEvent::Focus | InputEvent::Blur => cx.notify(),
                    _ => {}
                },
            )
        });
        let form = (kind == PairKind::FormData).then(|| {
            let select = choice(&FIELD_TYPES, 0, window, cx);
            let row = key.entity_id();
            let subscription =
                cx.subscribe(&select, move |this, _, event: &SelectEvent<Choice>, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some(form) = this.pair_editor_mut(request, kind).form_row(row)
                    {
                        form.file_mode = *label == "Arquivo";
                        this.touch(request, cx);
                    }
                });
            FormKind {
                select,
                file_mode: false,
                path: None,
                _subscription: subscription,
            }
        });
        PairRow {
            key,
            value,
            description,
            enabled,
            from_table: false,
            masked,
            revealed: false,
            _subscriptions: subscriptions,
            form,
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
        let mut origins: Vec<Row> = query_pairs(url)
            .map(|(key, value)| Row {
                key: key.to_owned(),
                value: value.to_owned(),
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
        let format = |key: &str, value: &str| {
            if value.is_empty() {
                key.to_owned()
            } else {
                format!("{key}={value}")
            }
        };
        if self.bulk {
            let text = self.raw.read(cx).value();
            return Some(
                parse(&text, '=')?
                    .into_iter()
                    .filter(|(_, _, enabled)| *enabled)
                    .map(|(key, value, _)| format(key, value))
                    .collect::<Vec<_>>()
                    .join("&"),
            );
        }
        Some(
            self.rows
                .iter()
                .filter(|row| row.enabled)
                .filter_map(|row| {
                    let key = row.key.read(cx).value();
                    (!key.is_empty()).then(|| format(&key, &row.value.read(cx).value()))
                })
                .collect::<Vec<_>>()
                .join("&"),
        )
    }

    fn form_row(&mut self, row: EntityId) -> Option<&mut FormKind> {
        self.rows
            .iter_mut()
            .find(|p| p.key.entity_id() == row)?
            .form
            .as_mut()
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
                let prefix = if row.enabled { "" } else { "# " };
                Some(format!("{prefix}{key}{}{value}", self.separator))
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
        let (request, kind) = (self.request, self.kind);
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
                                this.pair_editor_mut(request, kind).toggle_mode(window, cx);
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
                        .when(kind == PairKind::FormData, |head| {
                            head.child(fixed_cell(110., true).child("Tipo"))
                        })
                        .child(header_cell("Valor", 1.))
                        .child(header_cell("Descrição", 1.2))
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
                                        this.pair_editor_mut(request, kind).rows[i].enabled =
                                            *enabled;
                                        this.pairs_changed(request, kind, window, cx);
                                    })),
                            ),
                        )
                        .child(input_cell(&row.key, 1., true, window, cx))
                        .when_some(row.form.as_ref(), |line, form| {
                            line.child(
                                fixed_cell(110., true).child(
                                    Select::new(&form.select)
                                        .appearance(false)
                                        .w_full()
                                        .accessibility_label("Tipo do campo"),
                                ),
                            )
                        })
                        .child(
                            if let Some(form) = row.form.as_ref().filter(|form| form.file_mode) {
                                let row_id = row.key.entity_id();
                                flexible_cell(1.).child(
                                    action("pick-file")
                                        .min_w_0()
                                        .gap_2()
                                        .text_color(rgb(if form.path.is_some() {
                                            TEXT
                                        } else {
                                            ACCENT_TEXT
                                        }))
                                        .child(
                                            Icon::new(IconName::Paperclip)
                                                .size(px(14.))
                                                .flex_none(),
                                        )
                                        .child(
                                            div().min_w_0().truncate().child(
                                                form.path
                                                    .as_deref()
                                                    .map(file_name)
                                                    .unwrap_or_else(|| "Selecionar arquivo".into()),
                                            ),
                                        )
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            pick_file(cx, move |this, path, cx| {
                                                if let Some(form) = this
                                                    .pair_editor_mut(request, kind)
                                                    .form_row(row_id)
                                                {
                                                    form.path = Some(path);
                                                    this.touch(request, cx);
                                                }
                                            });
                                        })),
                                )
                            } else {
                                input_cell(&row.value, 1., true, window, cx).when(
                                    row.masked || row.revealed,
                                    |cell| {
                                        cell.child(
                                            action("show-header")
                                                .flex_none()
                                                .px_1()
                                                .text_size(px(12.))
                                                .text_color(rgb(ACCENT_TEXT))
                                                .child(if row.revealed {
                                                    "Ocultar"
                                                } else {
                                                    "Mostrar"
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let editor =
                                                        this.pair_editor_mut(request, kind);
                                                    editor.rows[i].revealed =
                                                        !editor.rows[i].revealed;
                                                    cx.notify();
                                                })),
                                        )
                                    },
                                )
                            },
                        )
                        .child(input_cell(&row.description, 1.2, false, window, cx))
                        .child(
                            fixed_cell(40., true).child(
                                action("remove")
                                    .size(px(28.))
                                    .child("×")
                                    .accessibility_label("Remover")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.pair_editor_mut(request, kind).rows.remove(i);
                                        this.pairs_changed(request, kind, window, cx);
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
                    let editor = this.pair_editor_mut(request, kind);
                    let row = editor.row("", "", "", true, window, cx);
                    editor.rows.push(row);
                    this.pairs_changed(request, kind, window, cx);
                })),
        )
    }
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

pub fn parse(text: &str, separator: char) -> Option<Vec<(&str, &str, bool)>> {
    text.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let disabled = line.strip_prefix("# ");
            let (key, value) = disabled.unwrap_or(line).split_once(separator)?;
            let key = key.trim();
            (!key.is_empty()).then_some((key, value.trim_start(), disabled.is_none()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn bulk_edit_keeps_disabled_rows_and_values_with_separators() {
        assert_eq!(
            parse("ordem=data=asc\n# limite=20\n", '='),
            Some(vec![("ordem", "data=asc", true), ("limite", "20", false)])
        );
        assert!(parse("linha inválida", '=').is_none());
        assert!(parse(":sem chave", ':').is_none());
    }
}
