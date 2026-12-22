//! Corpo e detalhes de uma resposta: busca, árvore JSON, hexadecimal e exportação.

use std::{
    collections::BTreeSet,
    ops::Range,
    sync::{Arc, LazyLock},
};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{base::ToggleGroup, prelude::*, *};
use myhttp_transport::inspect::{HexRow, search_text};
use regex::Regex;
use serde_json::Value;

use crate::{
    Icon, IconName, Workbench, action,
    body::size_label,
    demo::Exchange,
    response::{ResponseState, ResponseView},
    response_model::{
        MAX_HEX_BYTES, MAX_MATCHES, MAX_TREE_ROWS, Mark, Prepared, ROWS_PER_BLOCK, TextRow,
        repeated_headers, row_highlights, row_of, tree_rows,
    },
    theme::*,
};

const MATCH_BG: u32 = 0x5c4a1e;
/// Largura aproximada de um caractere monoespaçado, em relação ao tamanho da fonte.
const CHAR_WIDTH: f32 = 0.6;

/// O estado de inspeção de uma resposta recebida. Some junto com ela.
pub struct Inspection {
    data: Prepared,
    json: Option<Arc<Value>>,
    wrap: bool,
    block: usize,
    collapsed: BTreeSet<String>,
    /// Cabeçalhos enviados que estão com o valor real à mostra nesta aba.
    revealed_headers: BTreeSet<usize>,
    tree_task: Option<Task<()>>,
    search: Option<Search>,
    scroll: ScrollHandle,
    save_notice: Option<Result<String, String>>,
}

struct Search {
    input: Entity<InputState>,
    matches: Vec<Range<usize>>,
    clipped: bool,
    current: usize,
    /// Substituir a tarefa descarta o resultado da busca anterior.
    task: Option<Task<()>>,
    _subscription: Subscription,
}

impl Inspection {
    pub fn new(mut data: Prepared) -> Self {
        Self {
            json: data.json.take().map(Arc::new),
            data,
            wrap: true,
            block: 0,
            collapsed: BTreeSet::new(),
            revealed_headers: BTreeSet::new(),
            tree_task: None,
            search: None,
            scroll: ScrollHandle::new(),
            save_notice: None,
        }
    }

    fn header_revealed(&self, index: usize) -> bool {
        self.revealed_headers.contains(&index)
    }

    fn toggle_header(&mut self, index: usize) {
        if !self.revealed_headers.remove(&index) {
            self.revealed_headers.insert(index);
        }
    }

    fn rows(&self, view: ResponseView) -> &[TextRow] {
        if view == ResponseView::Original {
            &self.data.original_rows
        } else {
            &self.data.formatted_rows
        }
    }

    /// Leva a rolagem até a ocorrência atual.
    fn reveal(&mut self, text: &str, view: ResponseView) {
        // A árvore usa a mesma rolagem, mas a busca é sobre o texto.
        if view == ResponseView::Tree {
            return;
        }
        let Some(search) = &self.search else {
            return;
        };
        let Some(found) = search.matches.get(search.current) else {
            return;
        };
        let start = found.start;
        let rows = self.rows(view);
        if rows.is_empty() {
            return;
        }
        let row = row_of(rows, start);
        let row_start = rows[row].range.start;
        self.block = row / ROWS_PER_BLOCK;
        let row = row % ROWS_PER_BLOCK;
        if self.wrap {
            self.scroll.scroll_to_item(row);
        } else {
            // Sem quebra, todas as linhas têm a mesma altura.
            let column = text[row_start..start].chars().count().saturating_sub(10);
            self.scroll.set_offset(point(
                px(-(column as f32) * CODE_SIZE * CHAR_WIDTH),
                px(-(row.saturating_sub(2) as f32) * CODE_LINE),
            ));
        }
    }
}

fn shown_text(exchange: &Exchange, view: ResponseView) -> &str {
    if view == ResponseView::Original {
        &exchange.original
    } else {
        &exchange.formatted
    }
}

impl Workbench {
    /// A resposta completa de uma aba, para alterar o estado de inspeção.
    fn inspected(&mut self, id: usize) -> Option<(&Arc<Exchange>, ResponseView, &mut Inspection)> {
        let draft = &mut self.drafts[id];
        let view = draft.response_view;
        match &mut draft.response {
            ResponseState::Complete(exchange, inspection) => Some((exchange, view, inspection)),
            _ => None,
        }
    }

    fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.current_request() else {
            return;
        };
        // Com a busca já aberta, só volta o foco a ela.
        if let Some((_, _, inspection)) = self.inspected(id)
            && let Some(search) = &inspection.search
        {
            search.input.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Buscar no corpo"));
        let subscription =
            cx.subscribe(&input, move |this, _, event: &InputEvent, cx| match event {
                InputEvent::Change => this.run_search(id, cx),
                InputEvent::PressEnter { .. } => this.step_match(id, true, cx),
                _ => {}
            });
        let Some((_, _, inspection)) = self.inspected(id) else {
            return;
        };
        inspection.search = Some(Search {
            input: input.clone(),
            matches: Vec::new(),
            clipped: false,
            current: 0,
            task: None,
            _subscription: subscription,
        });
        window.on_next_frame(move |window, cx| {
            input.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    fn run_search(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some((exchange, view, inspection)) = self.inspected(id) else {
            return;
        };
        let Some(search) = &mut inspection.search else {
            return;
        };
        // Os intervalos antigos não valem para o texto ou a consulta novos.
        search.matches.clear();
        search.clipped = false;
        search.current = 0;
        let query = search.input.read(cx).value();
        let exchange = exchange.clone();
        search.task = Some(cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { search_text(shown_text(&exchange, view), &query, MAX_MATCHES) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some((exchange, view, inspection)) = this.inspected(id)
                    && let Some(search) = &mut inspection.search
                {
                    search.matches = found.ranges;
                    search.clipped = found.clipped;
                    search.task = None;
                    let exchange = exchange.clone();
                    inspection.reveal(shown_text(&exchange, view), view);
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn step_match(&mut self, id: usize, forward: bool, cx: &mut Context<Self>) {
        let Some((exchange, view, inspection)) = self.inspected(id) else {
            return;
        };
        let Some(search) = &mut inspection.search else {
            return;
        };
        let count = search.matches.len();
        if count == 0 {
            return;
        }
        search.current = (search.current + if forward { 1 } else { count - 1 }) % count;
        let exchange = exchange.clone();
        inspection.reveal(shown_text(&exchange, view), view);
        cx.notify();
    }

    fn set_response_view(&mut self, view: ResponseView, cx: &mut Context<Self>) {
        let Some(id) = self.current_request() else {
            return;
        };
        self.drafts[id].response_view = view;
        if let Some((_, _, inspection)) = self.inspected(id) {
            inspection.block = 0;
            inspection.scroll.set_offset(point(px(0.), px(0.)));
        }
        self.run_search(id, cx);
        cx.notify();
    }

    fn toggle_node(&mut self, id: usize, pointer: String, cx: &mut Context<Self>) {
        let Some((_, _, inspection)) = self.inspected(id) else {
            return;
        };
        let Some(json) = inspection.json.clone() else {
            return;
        };
        if !inspection.collapsed.remove(&pointer) {
            inspection.collapsed.insert(pointer);
        }
        let collapsed = inspection.collapsed.clone();
        inspection.tree_task = Some(cx.spawn(async move |this, cx| {
            let tree = cx
                .background_executor()
                .spawn(async move { tree_rows(&json, &collapsed) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some((_, _, inspection)) = this.inspected(id) {
                    inspection.data.tree = tree;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    /// Grava o corpo inteiro, como foi recebido, no arquivo escolhido.
    fn save_response(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.current_request() else {
            return;
        };
        let Some((exchange, _, inspection)) = self.inspected(id) else {
            return;
        };
        inspection.save_notice = None;
        let exchange = exchange.clone();
        cx.notify();
        let name = if exchange.is_json {
            "resposta.json"
        } else if exchange.is_binary {
            "resposta.bin"
        } else {
            "resposta.txt"
        };
        let directory = std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."));
        let receiver = cx.prompt_for_new_path(&directory, Some(name));
        cx.spawn(async move |this, cx| {
            let outcome = match receiver.await {
                Ok(Ok(Some(path))) => {
                    let body = exchange.clone();
                    cx.background_executor()
                        .spawn(async move {
                            std::fs::write(&path, body.body())
                                .map(|()| format!("Corpo salvo em {}", path.display()))
                                .map_err(|error| {
                                    format!("Não foi possível salvar o corpo: {error}")
                                })
                        })
                        .await
                }
                Ok(Ok(None)) => return,
                Ok(Err(error)) => Err(format!("Não foi possível escolher o arquivo: {error}")),
                Err(_) => Err("O seletor de arquivo foi fechado sem resposta.".to_owned()),
            };
            let _ = this.update(cx, |this, cx| {
                // O aviso só vale para a resposta que foi salva.
                if let Some((current, _, inspection)) = this.inspected(id)
                    && Arc::ptr_eq(current, &exchange)
                {
                    inspection.save_notice = Some(outcome);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn response_body(
        &self,
        exchange: &Arc<Exchange>,
        inspection: &Inspection,
        cx: &Context<Self>,
    ) -> Div {
        let id = self.current_request().expect("aba de requisição");
        let view = self.drafts[id].response_view;
        let body_empty = exchange.body_len() == 0;
        let textual = !body_empty && !exchange.is_binary;
        let tree = textual && view == ResponseView::Tree;
        let text_view = textual && !tree;

        let modes = [
            (ResponseView::Pretty, "Formatado"),
            (ResponseView::Original, "Original"),
            (ResponseView::Tree, "Árvore"),
        ];
        let controls =
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .flex_none()
                .gap_2()
                .py_2()
                .px_5()
                .when(textual, |controls| {
                    controls.child(
                        ToggleGroup::new("body-view")
                            .flex()
                            .bg(rgb(BG_INPUT))
                            .rounded(px(6.))
                            .p(px(2.))
                            .children(modes.into_iter().enumerate().map(|(i, (mode, label))| {
                                action(("body-view-mode", i))
                                    .rounded(px(4.))
                                    .px(px(10.))
                                    .py_1()
                                    .text_size(px(12.))
                                    .when(view == mode, |btn| {
                                        btn.bg(rgb(BG_SEGMENT_ON)).text_color(rgb(TEXT))
                                    })
                                    .child(label)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.set_response_view(mode, cx)
                                    }))
                            })),
                    )
                })
                .child(
                    div()
                        .px_2()
                        .text_size(px(11.))
                        .font_family(MONO)
                        .text_color(rgb(TEXT_MUTED))
                        .child(if body_empty {
                            "—"
                        } else if exchange.is_binary {
                            "Binário"
                        } else if exchange.is_json {
                            "JSON"
                        } else {
                            "Texto"
                        }),
                )
                .child(div().flex_1())
                .when(text_view, |controls| {
                    controls
                        .child(
                            text_button("wrap-body", "Quebrar linhas")
                                .accessibility_label(if inspection.wrap {
                                    "Desligar quebra de linha"
                                } else {
                                    "Ligar quebra de linha"
                                })
                                .when(inspection.wrap, |button| {
                                    button.bg(rgb(BG_SEGMENT_ON)).text_color(rgb(TEXT))
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some((exchange, view, inspection)) = this.inspected(id) {
                                        inspection.wrap = !inspection.wrap;
                                        inspection.scroll.set_offset(point(px(0.), px(0.)));
                                        let exchange = exchange.clone();
                                        inspection.reveal(shown_text(&exchange, view), view);
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(text_button("search-body", "Buscar").on_click(
                            cx.listener(|this, _, window, cx| this.open_search(window, cx)),
                        ))
                })
                .child(
                    action("copy-body")
                        .size(px(28.))
                        .accessibility_label("Copiar corpo")
                        .child(Icon::new(IconName::Copy).size(px(14.)))
                        .disabled(exchange.is_binary)
                        .on_click({
                            let exchange = exchange.clone();
                            move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    shown_text(&exchange, view).to_owned(),
                                ))
                            }
                        }),
                )
                .child(
                    text_button("save-body", "Salvar corpo…")
                        .accessibility_label("Salvar corpo")
                        .on_click(cx.listener(|this, _, _, cx| this.save_response(cx))),
                );

        let rows = inspection.rows(view);
        let blocks = rows.len().div_ceil(ROWS_PER_BLOCK).max(1);
        let block = inspection.block.min(blocks - 1);
        let wrap = inspection.wrap || !text_view;

        let mut content = div()
            .id("received-body")
            .flex()
            .flex_col()
            .items_start()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .track_scroll(&inspection.scroll)
            .px_5()
            .pb_4()
            .font_family(MONO)
            .text_size(px(CODE_SIZE))
            .line_height(px(CODE_LINE));
        // A árvore e o hexadecimal rolam nos dois sentidos.
        content = if text_view && wrap {
            content.overflow_y_scroll()
        } else {
            content.overflow_scroll()
        };
        let content =
            if body_empty {
                content.child(note("Resposta sem corpo."))
            } else if exchange.is_binary {
                content.children(inspection.data.hex.rows.iter().map(hex_line))
            } else if tree {
                if inspection.json.is_none() {
                    content.child(note(
                        "Árvore indisponível: só para corpo JSON válido de até 512 KiB.",
                    ))
                } else {
                    content.children(inspection.data.tree.rows.iter().enumerate().map(
                        |(i, row)| {
                            let pointer = row.pointer.clone();
                            let closed = inspection.collapsed.contains(&row.pointer);
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_2()
                                .pl(px(row.depth as f32 * 14.))
                                .whitespace_nowrap()
                                .child(if row.child_count > 0 {
                                    action(("json-node", i))
                                        .size(px(18.))
                                        .flex_none()
                                        .accessibility_label(format!(
                                            "{} {}",
                                            if closed { "Expandir" } else { "Recolher" },
                                            row.label
                                        ))
                                        .child(if closed { "▸" } else { "▾" })
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.toggle_node(id, pointer.clone(), cx)
                                        }))
                                        .into_any_element()
                                } else {
                                    div().w(px(18.)).flex_none().into_any_element()
                                })
                                .child(div().text_color(rgb(ACCENT_TEXT)).child(row.label.clone()))
                                .child(
                                    div()
                                        .text_color(rgb(TEXT_SECONDARY))
                                        .child(row.summary.clone()),
                                )
                                .when(row.child_count > 0, |line| {
                                    line.child(
                                        div()
                                            .text_color(rgb(TEXT_SUBTLE))
                                            .child(format!("({})", row.child_count)),
                                    )
                                })
                        },
                    ))
                }
            } else {
                let text = shown_text(exchange, view);
                let json = exchange.is_json && view == ResponseView::Pretty;
                let (matches, current) =
                    inspection.search.as_ref().map_or((&[][..], 0), |search| {
                        (search.matches.as_slice(), search.current)
                    });
                content.children(
                    rows.iter()
                        .skip(block * ROWS_PER_BLOCK)
                        .take(ROWS_PER_BLOCK)
                        .map(|row| {
                            text_line(text, row, json, exchange.is_json, wrap, matches, current)
                        }),
                )
            };

        let mut panel = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .child(controls);
        if text_view && let Some(search) = &inspection.search {
            panel = panel.child(search_bar(id, search, cx));
        }
        // Em JSON, só o Formatado é cortado: o Original e a árvore partem do texto inteiro.
        if exchange.clipped
            && !exchange.is_binary
            && (!exchange.is_json || view == ResponseView::Pretty)
        {
            panel = panel.child(warning(if exchange.is_json {
                "Formatado parcial: a busca cobre só este trecho. Use Original para o texto inteiro."
            } else {
                "Prévia parcial: a busca cobre só a prévia. Salve o corpo para ver todos os bytes."
            }));
        }
        if exchange.is_binary && inspection.data.hex.clipped {
            panel = panel.child(warning(format!(
                "Hexadecimal cortado nos primeiros {MAX_HEX_BYTES} de {} bytes.",
                exchange.body_len()
            )));
        }
        if tree && inspection.data.tree.clipped {
            panel = panel.child(warning(format!(
                "Árvore cortada em até {MAX_TREE_ROWS} linhas. Recolha nós para ver os demais."
            )));
        }
        if text_view && blocks > 1 {
            panel = panel.child(
                warning(format!(
                    "Bloco {} de {blocks}, com até {ROWS_PER_BLOCK} linhas.",
                    block + 1
                ))
                .child(block_button(
                    id,
                    "previous-block",
                    "Bloco anterior",
                    block.checked_sub(1),
                    cx,
                ))
                .child(block_button(
                    id,
                    "next-block",
                    "Próximo bloco",
                    (block + 1 < blocks).then_some(block + 1),
                    cx,
                )),
            );
        }
        if let Some(outcome) = &inspection.save_notice {
            let (message, color) = match outcome {
                Ok(message) => (message, SUCCESS),
                Err(message) => (message, DANGER),
            };
            panel = panel.child(
                div()
                    .id("save-notice")
                    .role(Role::Status)
                    .aria_label(message.clone())
                    .px_5()
                    .pb_1()
                    .text_size(px(11.))
                    .text_color(rgb(color))
                    .child(message.clone()),
            );
        }
        panel.child(content)
    }

    /// A troca: o que se sabe da resposta e a requisição enviada, já mascarada.
    pub fn response_details(
        &self,
        exchange: &Exchange,
        inspection: &Inspection,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let data = &inspection.data;
        let size = exchange.body_len();
        let mut lines = vec![
            heading("Resposta"),
            field("Status", &exchange.status_text),
            field(
                "Tamanho do corpo",
                &format!("{} ({size} bytes)", size_label(size as u64)),
            ),
            field("Versão HTTP", exchange.http_version.unwrap_or("Simulado")),
        ];
        match &exchange.transport {
            Some(transport) => {
                lines.push(field(
                    "Primeiro byte",
                    &format!("{} ms", transport.ttfb.as_millis()),
                ));
                lines.push(field(
                    "Tempo total",
                    &format!("{} ms", exchange.duration_ms),
                ));
            }
            None => lines.push(field(
                "Tempo total",
                &format!("{} ms (simulado)", exchange.duration_ms),
            )),
        }
        if let Some(url) = &data.final_url {
            lines.push(field("URL final", url));
        }

        lines.push(heading("Redirecionamentos"));
        if exchange.transport.is_none() {
            lines.push(note("Indisponíveis na simulação."));
        } else if data.redirects.is_empty() {
            lines.push(note("Nenhum redirecionamento seguido."));
        } else {
            lines.extend(data.redirects.iter().map(|hop| div().child(hop.clone())));
        }

        lines.push(heading("Cabeçalhos repetidos"));
        let repeated = repeated_headers(&exchange.headers);
        if repeated.is_empty() {
            lines.push(note("Nenhum."));
        }
        for (name, values) in repeated {
            lines.push(field(&name, &format!("{} valores", values.len())));
            lines.extend(
                values
                    .into_iter()
                    .map(|value| div().pl_4().child(value.to_owned())),
            );
        }

        let sent = &data.sent;
        lines.push(heading("Requisição enviada"));
        lines.push(note(
            "Segredos mascarados e JSON reformatado. É a requisição preparada: o que o transporte acrescenta no envio (Host, Content-Length, cookies, proxy) não aparece.",
        ));
        lines.push(div().child(format!("{} {}", sent.method, sent.url)));
        lines.push(
            div().children(
                sent.headers
                    .iter()
                    .enumerate()
                    .map(|(index, (name, value))| {
                        let Some(actual) = sent.revealable_header(index) else {
                            return field(name, value).into_any_element();
                        };
                        let revealed = inspection.header_revealed(index);
                        let shown = if revealed { actual } else { value.as_str() };
                        let label = if revealed {
                            format!("Ocultar {name}")
                        } else {
                            format!("Mostrar {name}")
                        };
                        action(("sent-header", index))
                            .accessibility_label(label)
                            .justify_start()
                            .w_full()
                            .child(div().flex_1().min_w_0().child(field(name, shown).w_full()))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(id) = this.current_request() else {
                                    return;
                                };
                                if let Some((_, _, inspection)) = this.inspected(id) {
                                    inspection.toggle_header(index);
                                    cx.notify();
                                }
                            }))
                            .into_any_element()
                    }),
            ),
        );
        match &sent.body {
            Some(body) => {
                lines.push(heading("Corpo enviado"));
                if sent.body_clipped {
                    lines.push(note("Corpo enviado cortado nos primeiros 64 KiB."));
                }
                lines.push(div().child(body.clone()));
            }
            None => lines.push(note("Sem corpo.")),
        }

        div()
            .id("response-details")
            .flex_1()
            .min_h_0()
            .min_w_0()
            .overflow_y_scroll()
            .px_5()
            .py_3()
            .font_family(MONO)
            .text_size(px(CODE_SIZE))
            .children(lines)
    }
}

fn heading(title: &'static str) -> Div {
    div()
        .pt_3()
        .pb_1()
        .font_family("sans-serif")
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(TEXT))
        .child(title)
}

fn field(name: &str, value: &str) -> Div {
    div()
        .flex()
        .gap_3()
        .py(px(2.))
        .child(
            div()
                .w(px(160.))
                .max_w(relative(0.4))
                .flex_none()
                .text_color(rgb(ACCENT_TEXT))
                .child(name.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_color(rgb(TEXT_SECONDARY))
                .child(value.to_owned()),
        )
}

fn note(text: &'static str) -> Div {
    div()
        .py_1()
        .font_family("sans-serif")
        .text_color(rgb(TEXT_MUTED))
        .child(text)
}

fn warning(text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_2()
        .flex_none()
        .px_5()
        .pb_1()
        .text_size(px(11.))
        .text_color(rgb(WARNING))
        .child(text.into())
}

fn text_button(id: &'static str, label: &'static str) -> gpui_kit::base::Button {
    action(id)
        .accessibility_label(label)
        .h(px(28.))
        .px_2()
        .flex_none()
        .text_size(px(12.))
        .child(label)
}

fn block_button(
    id: usize,
    element: &'static str,
    label: &'static str,
    target: Option<usize>,
    cx: &Context<Workbench>,
) -> gpui_kit::base::Button {
    text_button(element, label)
        .disabled(target.is_none())
        .on_click(cx.listener(move |this, _, _, cx| {
            if let Some(target) = target
                && let Some((_, _, inspection)) = this.inspected(id)
            {
                inspection.block = target;
                inspection.scroll.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }
        }))
}

fn search_bar(id: usize, search: &Search, cx: &Context<Workbench>) -> Div {
    let count = search.matches.len();
    let position = if search.task.is_some() {
        "Buscando…".to_owned()
    } else if count == 0 {
        "0 ocorrências".to_owned()
    } else {
        format!(
            "{} de {count}{}",
            search.current + 1,
            if search.clipped { "+ (limite)" } else { "" }
        )
    };
    div()
        .flex()
        .items_center()
        .flex_none()
        .gap_2()
        .px_5()
        .pb_2()
        .child(
            div()
                .flex_1()
                .min_w_0()
                .rounded(px(6.))
                .bg(rgb(BG_INPUT))
                .border_1()
                .border_color(rgb(BORDER_INPUT))
                .child(
                    Input::new(&search.input)
                        .appearance(false)
                        .aria_label("Buscar no corpo"),
                ),
        )
        .child(
            div()
                .id("search-count")
                .role(Role::Status)
                .aria_label(position.clone())
                .flex_none()
                .text_size(px(12.))
                .text_color(rgb(TEXT_MUTED))
                .child(position),
        )
        .child(
            text_button("previous-match", "↑")
                .accessibility_label("Ocorrência anterior")
                .disabled(count == 0)
                .on_click(cx.listener(move |this, _, _, cx| this.step_match(id, false, cx))),
        )
        .child(
            text_button("next-match", "↓")
                .accessibility_label("Próxima ocorrência")
                .disabled(count == 0)
                .on_click(cx.listener(move |this, _, _, cx| this.step_match(id, true, cx))),
        )
        .child(
            text_button("close-search", "×")
                .accessibility_label("Fechar busca")
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some((_, _, inspection)) = this.inspected(id) {
                        inspection.search = None;
                        cx.notify();
                    }
                })),
        )
}

fn hex_line(row: &HexRow) -> Div {
    div()
        .flex_none()
        .whitespace_nowrap()
        .text_color(rgb(TEXT_SECONDARY))
        .child(format!(
            "{:08x}  {:<47}  {}",
            row.offset, row.hex, row.ascii
        ))
}

fn text_line(
    text: &str,
    row: &TextRow,
    json: bool,
    colored_json: bool,
    wrap: bool,
    matches: &[Range<usize>],
    current: usize,
) -> Div {
    let line = &text[row.range.clone()];
    let colors = if colored_json {
        json_colors(line)
    } else {
        Vec::new()
    };
    let highlights: Vec<(Range<usize>, HighlightStyle)> =
        row_highlights(&row.range, &colors, matches, current)
            .into_iter()
            .map(|(range, color, mark)| {
                let (color, background) = match mark {
                    Mark::None => (color, None),
                    Mark::Match => (color, Some(MATCH_BG)),
                    Mark::Current => (Some(ON_ACCENT), Some(ACCENT)),
                };
                (
                    range,
                    HighlightStyle {
                        color: color.map(|color| rgb(color).into()),
                        background_color: background.map(|color| rgb(color).into()),
                        ..Default::default()
                    },
                )
            })
            .collect();
    let content = StyledText::new(line.to_owned()).with_highlights(highlights);
    div()
        .flex()
        .flex_none()
        .min_h(px(CODE_LINE))
        .text_color(rgb(TEXT_SECONDARY))
        .when(wrap, |line| line.w_full())
        .when(!wrap, |line| line.h(px(CODE_LINE)).whitespace_nowrap())
        .when(json, |line| {
            line.child(
                div()
                    .w(px(40.))
                    .flex_none()
                    .text_color(rgb(TEXT_SUBTLE))
                    .children(row.number.map(|number| number.to_string())),
            )
        })
        .child(
            div()
                .when(wrap, |cell| cell.flex_1().min_w_0())
                .when(!wrap, |cell| cell.flex_none())
                .child(content),
        )
}

fn json_colors(line: &str) -> Vec<(Range<usize>, u32)> {
    static TOKENS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"("(?:[^"\\]|\\.)*")(\s*:)?|(-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?)|\b(true|false|null)\b"#).unwrap()
    });
    TOKENS
        .captures_iter(line)
        .map(|capture| {
            if let Some(string) = capture.get(1) {
                (
                    string.range(),
                    if capture.get(2).is_some() {
                        ACCENT_TEXT
                    } else {
                        SUCCESS
                    },
                )
            } else if let Some(number) = capture.get(3) {
                (number.range(), WARNING)
            } else {
                (capture.get(4).unwrap().range(), DANGER)
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::Inspection;
    use crate::{
        redaction::{Redactor, SentRequest},
        response_model::Prepared,
        store::MASK,
    };
    use myhttp_core::PreparedRequest;
    use myhttp_transport::inspect::hex_preview;

    fn inspection() -> Inspection {
        let request = PreparedRequest {
            method: http::Method::GET,
            url: "http://localhost/".parse().expect("URL"),
            headers: vec![(
                http::header::AUTHORIZATION,
                http::HeaderValue::from_static("Bearer segredo"),
            )],
            body: None,
        };
        let sent = SentRequest::new(&request, &Redactor::new(&[], &[]));
        assert_eq!(sent.headers[0].1, format!("Bearer {MASK}"));
        Inspection::new(Prepared {
            original_rows: Vec::new(),
            formatted_rows: Vec::new(),
            json: None,
            tree: Default::default(),
            hex: hex_preview(&[], 0),
            sent,
            final_url: None,
            redirects: Vec::new(),
        })
    }

    #[test]
    fn cabecalho_mascarado_revela_esconde_e_volta_mascarado_no_proximo_envio() {
        let mut current = inspection();
        assert!(!current.header_revealed(0));
        current.toggle_header(0);
        assert!(current.header_revealed(0));
        current.toggle_header(0);
        assert!(!current.header_revealed(0));
        current.toggle_header(0);
        assert!(current.header_revealed(0));

        // Um novo envio cria outra inspeção, sempre mascarada.
        assert!(!inspection().header_revealed(0));
    }
}
