use gpui_kit::{
    component::input::{Input, InputState, Textarea, TextareaState},
    *,
};

use crate::{BORDER, BG_FIELD, BG_ROW_HOVER, TEXT_MUTED, TEXT, Workbench, control, field};

pub struct PairEditor {
    raw: Entity<TextareaState>,
    rows: Vec<PairRow>,
    separator: char,
    bulk: bool,
    invalid_bulk: bool,
}

struct PairRow {
    key: Entity<InputState>,
    value: Entity<InputState>,
    enabled: bool,
}

impl PairRow {
    fn new(
        key: &str,
        value: &str,
        enabled: bool,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        Self {
            key: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Chave")
                    .default_value(key.to_owned())
            }),
            value: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("Valor")
                    .default_value(value.to_owned())
            }),
            enabled,
        }
    }
}

impl PairEditor {
    pub fn new(
        separator: char,
        data: &str,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let raw = cx.new(|cx| TextareaState::new(window, cx).rows(4));
        let rows = parse(data, separator)
            .expect("fixtures usam pares válidos")
            .into_iter()
            .map(|(key, value, enabled)| PairRow::new(key, value, enabled, window, cx))
            .collect();
        Self {
            raw,
            rows,
            separator,
            bulk: false,
            invalid_bulk: false,
        }
    }

    fn serialize_rows(&self, include_disabled: bool, cx: &App) -> String {
        self.rows
            .iter()
            .filter(|row| include_disabled || row.enabled)
            .filter_map(|row| {
                let key = row.key.read(cx).value();
                let value = row.value.read(cx).value();
                if key.trim().is_empty() && value.is_empty() {
                    return None;
                }
                let prefix = if row.enabled { "" } else { "# " };
                Some(format!(
                    "{prefix}{}{sep}{}",
                    key.trim(),
                    value,
                    sep = self.separator
                ))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn send_values(&self, cx: &App) -> String {
        if self.bulk {
            self.raw
                .read(cx)
                .value()
                .lines()
                .filter(|line| !line.starts_with("# "))
                .collect::<Vec<_>>()
                .join("\n")
        } else {
            self.serialize_rows(false, cx)
        }
    }

    fn toggle_mode(&mut self, window: &mut Window, cx: &mut Context<Workbench>) {
        if self.bulk {
            let raw = self.raw.read(cx).value();
            let Some(rows) = parse(&raw, self.separator) else {
                self.invalid_bulk = true;
                return;
            };
            self.rows = rows
                .into_iter()
                .map(|(key, value, enabled)| PairRow::new(key, value, enabled, window, cx))
                .collect();
            self.invalid_bulk = false;
        } else {
            let text = self.serialize_rows(true, cx);
            self.raw
                .update(cx, |state, cx| state.set_value(text, window, cx));
        }
        self.bulk = !self.bulk;
    }

    pub fn render(&self, title: &'static str, cx: &Context<Workbench>) -> Div {
        let bar = div()
            .flex()
            .items_center()
            .justify_between()
            .pb_2()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .child(
                control(
                    "bulk-edit",
                    if self.bulk {
                        "Ver tabela"
                    } else {
                        "Edição em lote"
                    },
                    false,
                )
                .h(px(26.))
                .text_xs()
                .on_click(cx.listener(|this, _, window, cx| {
                    this.pair_editor_mut().toggle_mode(window, cx);
                    cx.notify();
                })),
            );

        if self.bulk {
            return div()
                .child(bar)
                .child(
                    field().child(
                        Textarea::new(&self.raw)
                            .appearance(false)
                            .font_family("monospace"),
                    ),
                )
                .child(div().mt_2().text_xs().text_color(rgb(TEXT_MUTED)).child(
                    if self.invalid_bulk {
                        "Corrija as linhas sem chave ou separador antes de voltar à tabela."
                    } else if self.separator == '=' {
                        "Use nome=valor. Prefixe com # e espaço para desativar."
                    } else {
                        "Use Nome: valor. Prefixe com # e espaço para desativar."
                    },
                ));
        }
        let cell = || {
            div()
                .flex_1()
                .min_w_0()
                .px_2()
                .border_l_1()
                .border_color(rgb(BORDER))
        };
        let table = field()
            .rounded(px(4.))
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(29.))
                    .bg(rgb(BG_FIELD))
                    .text_xs()
                    .text_color(rgb(TEXT_MUTED))
                    .child(div().w(px(42.)).flex_none())
                    .child(cell().child("Chave"))
                    .child(cell().child("Valor"))
                    .child(div().w(px(34.)).flex_none()),
            )
            .children(self.rows.iter().enumerate().map(|(index, row)| {
                div()
                    .flex()
                    .items_center()
                    .min_h(px(33.))
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .child(
                        div().w(px(42.)).flex_none().flex().justify_center().child(
                            gpui_kit::base::Button::new(("enabled", index))
                                .accessibility_label(if row.enabled {
                                    "Desativar linha"
                                } else {
                                    "Ativar linha"
                                })
                                .size(px(17.))
                                .rounded(px(4.))
                                .border_1()
                                .border_color(rgb(BORDER))
                                .text_xs()
                                .text_color(rgb(TEXT))
                                .cursor_pointer()
                                .hover(|style| style.bg(rgb(BG_ROW_HOVER)))
                                .child(if row.enabled { "✓" } else { "" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let row = &mut this.pair_editor_mut().rows[index];
                                    row.enabled = !row.enabled;
                                    cx.notify();
                                })),
                        ),
                    )
                    .child(cell().child(Input::new(&row.key).appearance(false)))
                    .child(cell().child(Input::new(&row.value).appearance(false)))
                    .child(
                        control(("drop-row", index), "×", false)
                            .accessibility_label("Remover linha")
                            .w(px(30.))
                            .h(px(26.))
                            .px_0()
                            .border_color(rgb(BG_FIELD))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.pair_editor_mut().rows.remove(index);
                                cx.notify();
                            })),
                    )
            }));
        div().child(bar).child(table).child(
            control("add-row", "+ Adicionar linha", false)
                .mt_2()
                .h(px(25.))
                .text_xs()
                .on_click(cx.listener(|this, _, window, cx| {
                    let row = PairRow::new("", "", true, window, cx);
                    this.pair_editor_mut().rows.push(row);
                    cx.notify();
                })),
        )
    }
}

fn parse(text: &str, separator: char) -> Option<Vec<(&str, &str, bool)>> {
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
