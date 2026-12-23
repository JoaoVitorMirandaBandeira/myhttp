//! Corpo e detalhes de uma resposta: busca, árvore JSON, hexadecimal e exportação.

use std::{
    collections::BTreeSet,
    ops::Range,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
};

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::{base::ToggleGroup, prelude::*, *};
use myhttp_transport::inspect::{HexRow, search_text};

use crate::{
    Icon, IconName, Workbench, action,
    body::size_label,
    demo::Exchange,
    response::{ResponseState, ResponseView},
    response_model::{
        FilteredBody, JsonDoc, MAX_HEX_BYTES, MAX_MATCHES, MAX_TREE_ROWS, Picked, Prepared,
        ROWS_PER_BLOCK, TextRow, Tree, pick, repeated_headers, row_of, tree_rows,
    },
    response_select::{BodyContext, BodySelection, line_highlights, selectable, text_line},
    response_stream::StreamBody,
    theme::*,
};

/// Largura aproximada de um caractere monoespaçado, em relação ao tamanho da fonte.
const CHAR_WIDTH: f32 = 0.6;

/// Uma resposta nova recebe um número novo: os ids dos textos selecionáveis não se repetem.
static NEXT_SERIAL: AtomicU64 = AtomicU64::new(0);

/// Um número que ainda não foi dado a nenhuma resposta ou envio.
pub(crate) fn next_serial() -> u64 {
    NEXT_SERIAL.fetch_add(1, Ordering::Relaxed)
}

/// Uma árvore JSON, com o que está recolhido. A resposta inteira e o trecho escolhido pelo filtro
/// têm cada um a sua.
pub struct TreeView {
    json: Arc<JsonDoc>,
    /// Caminho da raiz: `$` na resposta inteira, ou o do trecho. Os caminhos copiados saem dele.
    base: String,
    collapsed: BTreeSet<String>,
    tree: Tree,
    /// Substituir a tarefa descarta o recálculo anterior.
    task: Option<Task<()>>,
}

impl TreeView {
    fn new(json: Arc<JsonDoc>, base: String, tree: Tree) -> Self {
        Self {
            json,
            base,
            collapsed: BTreeSet::new(),
            tree,
            task: None,
        }
    }
}

/// O estado de inspeção de uma resposta recebida. Some junto com ela.
pub struct Inspection {
    data: Prepared,
    /// A árvore da resposta inteira: só existe para JSON válido de até 512 KiB.
    tree: Option<TreeView>,
    wrap: bool,
    block: usize,
    /// Cabeçalhos enviados que estão com o valor real à mostra nesta aba.
    revealed_headers: BTreeSet<usize>,
    search: Option<Search>,
    /// Filtro por caminho: só existe para JSON válido e some junto com a resposta.
    filter: Option<PathFilter>,
    scroll: ScrollHandle,
    save_notice: Option<Result<String, String>>,
    /// Identifica esta resposta nos ids dos textos selecionáveis.
    pub(crate) serial: u64,
    /// Intervalos selecionados das linhas do corpo pintadas no último quadro.
    pub(crate) selection: BodySelection,
    /// Resposta `text/event-stream`: o corpo é a lista de eventos, no lugar do texto.
    pub(crate) stream: Option<StreamBody>,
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

/// O campo do filtro por caminho e o trecho que ele escolheu.
struct PathFilter {
    input: Entity<InputState>,
    /// Trecho do último caminho que alcançou um valor. Sem trecho, a resposta aparece inteira.
    shown: Option<Arc<FilteredBody>>,
    /// A árvore do trecho, junto com `shown`: a Árvore mostra o trecho quando há um.
    tree: Option<TreeView>,
    /// Aviso do último caminho que não alcançou nenhum valor.
    problem: Option<String>,
    /// Substituir a tarefa descarta o resultado da escolha anterior.
    task: Option<Task<()>>,
    _subscription: Subscription,
}

impl Inspection {
    /// A resposta de GraphQL trouxe `errors` com status 200. Calculado quando a resposta chega.
    pub fn graphql_errors(&self) -> bool {
        self.data.graphql_errors
    }

    pub fn new(mut data: Prepared) -> Self {
        let tree = data.json.take().map(|doc| {
            TreeView::new(
                Arc::new(doc),
                "$".to_owned(),
                std::mem::take(&mut data.tree),
            )
        });
        Self {
            tree,
            data,
            wrap: true,
            block: 0,
            revealed_headers: BTreeSet::new(),
            search: None,
            filter: None,
            scroll: ScrollHandle::new(),
            save_notice: None,
            serial: next_serial(),
            selection: Rc::default(),
            stream: None,
        }
    }

    /// A inspeção de um stream: `data` é a resposta montada com o texto guardado.
    pub fn streamed(data: Prepared, stream: StreamBody) -> Self {
        Self {
            stream: Some(stream),
            ..Self::new(data)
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

    /// O trecho escolhido pelo filtro, se há um.
    fn filtered(&self) -> Option<&Arc<FilteredBody>> {
        self.filter.as_ref()?.shown.as_ref()
    }

    /// A árvore que a aba mostra: a do trecho, se há um, ou a da resposta inteira.
    fn active_tree(&self) -> Option<&TreeView> {
        self.filter
            .as_ref()
            .and_then(|filter| filter.tree.as_ref())
            .or(self.tree.as_ref())
    }

    /// Se a árvore na tela é a do trecho.
    fn tree_is_filtered(&self) -> bool {
        self.filter
            .as_ref()
            .is_some_and(|filter| filter.tree.is_some())
    }

    fn tree_mut(&mut self, filtered: bool) -> Option<&mut TreeView> {
        if filtered {
            self.filter.as_mut()?.tree.as_mut()
        } else {
            self.tree.as_mut()
        }
    }

    /// As linhas do que a aba mostra: o trecho escolhido, ou o corpo inteiro.
    fn rows(&self, view: ResponseView) -> &[TextRow] {
        match (view == ResponseView::Original, self.filtered()) {
            (true, Some(body)) => &body.original_rows,
            (false, Some(body)) => &body.formatted_rows,
            (true, None) => &self.data.original_rows,
            (false, None) => &self.data.formatted_rows,
        }
    }

    fn colors(&self, view: ResponseView) -> &[Vec<(Range<usize>, u32)>] {
        match (view == ResponseView::Original, self.filtered()) {
            (true, Some(body)) => &body.original_colors,
            (false, Some(body)) => &body.formatted_colors,
            (true, None) => &self.data.original_colors,
            (false, None) => &self.data.formatted_colors,
        }
    }

    /// Depois de trocar o texto mostrado, a resposta começa do início e os textos ganham ids novos:
    /// as linhas antigas guardam a cópia do texto anterior.
    fn reset_body(&mut self) {
        self.serial = next_serial();
        self.block = 0;
        self.scroll.set_offset(point(px(0.), px(0.)));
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

/// O texto que a aba mostra: o trecho escolhido pelo filtro, ou o corpo inteiro. A Árvore copia o
/// Formatado, e também é o do trecho quando há um.
pub(crate) fn shown_text<'a>(
    exchange: &'a Exchange,
    filtered: Option<&'a FilteredBody>,
    view: ResponseView,
) -> &'a str {
    match (view == ResponseView::Original, filtered) {
        (true, Some(body)) => &body.original,
        (false, Some(body)) => &body.formatted,
        (true, None) => &exchange.original,
        (false, None) => &exchange.formatted,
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
        let filtered = inspection.filtered().cloned();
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
                .spawn(async move {
                    search_text(
                        shown_text(&exchange, filtered.as_deref(), view),
                        &query,
                        MAX_MATCHES,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some((exchange, view, inspection)) = this.inspected(id) {
                    let exchange = exchange.clone();
                    let filtered = inspection.filtered().cloned();
                    if let Some(search) = &mut inspection.search {
                        search.matches = found.ranges;
                        search.clipped = found.clipped;
                        search.task = None;
                        let text = shown_text(&exchange, filtered.as_deref(), view);
                        inspection.reveal(text, view);
                        cx.notify();
                    }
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
        let filtered = inspection.filtered().cloned();
        inspection.reveal(shown_text(&exchange, filtered.as_deref(), view), view);
        cx.notify();
    }

    fn open_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.current_request() else {
            return;
        };
        // Com o filtro aberto, só volta o foco a ele.
        if let Some((_, _, inspection)) = self.inspected(id)
            && let Some(filter) = &inspection.filter
        {
            filter.input.read(cx).focus_handle(cx).focus(window, cx);
            return;
        }
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Caminho, como $.itens[0].id"));
        let subscription = cx.subscribe(&input, move |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                this.run_filter(id, cx);
            }
        });
        let Some((_, _, inspection)) = self.inspected(id) else {
            return;
        };
        inspection.filter = Some(PathFilter {
            input: input.clone(),
            shown: None,
            tree: None,
            problem: None,
            task: None,
            _subscription: subscription,
        });
        window.on_next_frame(move |window, cx| {
            input.read(cx).focus_handle(cx).focus(window, cx);
        });
        cx.notify();
    }

    /// Aplica o que o campo diz: um caminho escolhe o trecho, e campo vazio mostra a resposta inteira.
    /// A escolha é feita em segundo plano, para um JSON grande não travar a janela.
    fn run_filter(&mut self, id: usize, cx: &mut Context<Self>) {
        let Some((exchange, _, inspection)) = self.inspected(id) else {
            return;
        };
        let exchange = exchange.clone();
        let Some(filter) = &mut inspection.filter else {
            return;
        };
        let query = filter.input.read(cx).value().to_string();
        if query.trim().is_empty() {
            self.set_filter_result(id, None, None, cx);
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let found = cx
                .background_executor()
                .spawn(async move { pick(&exchange.original, &query) })
                .await;
            let _ = this.update(cx, |this, cx| match found {
                Ok(picked) => this.set_filter_result(id, Some(picked), None, cx),
                Err(message) => this.set_filter_result(id, None, Some(message), cx),
            });
        });
        if let Some((_, _, inspection)) = self.inspected(id)
            && let Some(filter) = &mut inspection.filter
        {
            filter.task = Some(task);
        }
        cx.notify();
    }

    /// Mostra o trecho escolhido (ou a resposta inteira, se None) e, com ele, o aviso de `problem`.
    /// A árvore é refeita do trecho: a de antes, com o que estava recolhido, sai junto.
    fn set_filter_result(
        &mut self,
        id: usize,
        picked: Option<Picked>,
        problem: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        if let Some((_, _, inspection)) = self.inspected(id)
            && let Some(filter) = &mut inspection.filter
        {
            // Um caminho que ainda não alcança valor, sem trecho antes nem depois, não mexe na tela.
            changed = match (&filter.shown, &picked) {
                (None, None) => false,
                (Some(shown), Some(picked)) => !shown.same_as(&picked.body),
                _ => true,
            };
            if changed {
                match picked {
                    Some(picked) => {
                        let base = picked.body.path.clone();
                        filter.shown = Some(Arc::new(picked.body));
                        filter.tree = Some(TreeView::new(picked.json, base, picked.tree));
                    }
                    None => {
                        filter.shown = None;
                        filter.tree = None;
                    }
                }
            }
            filter.problem = problem;
            filter.task = None;
            if changed {
                inspection.reset_body();
            }
        }
        if changed {
            // Os intervalos da busca apontavam para o texto anterior.
            self.run_search(id, cx);
        }
        cx.notify();
    }

    /// Fecha o campo e volta à resposta inteira.
    fn close_filter(&mut self, id: usize, cx: &mut Context<Self>) {
        if let Some((_, _, inspection)) = self.inspected(id) {
            inspection.filter = None;
            inspection.reset_body();
        }
        self.run_search(id, cx);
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
        // A árvore que está na tela: a do trecho, se há um. O recálculo volta para ela, não para a outra.
        let filtered = inspection.tree_is_filtered();
        let Some(tree) = inspection.tree_mut(filtered) else {
            return;
        };
        if !tree.collapsed.remove(&pointer) {
            tree.collapsed.insert(pointer);
        }
        let json = tree.json.clone();
        let base = tree.base.clone();
        let collapsed = tree.collapsed.clone();
        let task = cx.spawn(async move |this, cx| {
            let rows = cx
                .background_executor()
                .spawn(async move { tree_rows(&json, &collapsed, &base) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if let Some((_, _, inspection)) = this.inspected(id)
                    && let Some(tree) = inspection.tree_mut(filtered)
                {
                    tree.tree = rows;
                    cx.notify();
                }
            });
        });
        if let Some((_, _, inspection)) = self.inspected(id)
            && let Some(tree) = inspection.tree_mut(filtered)
        {
            tree.task = Some(task);
        }
        cx.notify();
    }

    /// Grava o corpo inteiro, como foi recebido, no arquivo escolhido.
    pub(crate) fn save_response(&mut self, cx: &mut Context<Self>) {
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
        if let Some(stream) = &inspection.stream {
            return self.stream_panel(stream, id, true, false, save_notice_line(inspection), cx);
        }
        let view = self.drafts[id].response_view;
        let filtered = inspection.filtered().cloned();
        let body_empty = exchange.body_len() == 0;
        let textual = !body_empty && !exchange.is_binary;
        let tree = textual && view == ResponseView::Tree;
        let text_view = textual && !tree;

        let modes = [
            (ResponseView::Pretty, "Formatado"),
            (ResponseView::Original, "Original"),
            (ResponseView::Tree, "Árvore"),
        ];
        let controls = div()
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
                                    let filtered = inspection.filtered().cloned();
                                    let text = shown_text(&exchange, filtered.as_deref(), view);
                                    inspection.reveal(text, view);
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        text_button("search-body", "Buscar").on_click(
                            cx.listener(|this, _, window, cx| this.open_search(window, cx)),
                        ),
                    )
            })
            // O filtro só existe para JSON válido de até 512 KiB, na Árvore e no texto.
            .when(textual && inspection.tree.is_some(), |controls| {
                controls.child(
                    text_button("filter-body", "Filtrar")
                        .on_click(cx.listener(|this, _, window, cx| this.open_filter(window, cx))),
                )
            })
            .child(
                action("copy-body")
                    .size(px(28.))
                    .accessibility_label("Copiar corpo")
                    .child(Icon::new(IconName::Copy).size(px(14.)))
                    .disabled(exchange.is_binary)
                    .on_click({
                        let exchange = exchange.clone();
                        let filtered = filtered.clone();
                        move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                shown_text(&exchange, filtered.as_deref(), view).to_owned(),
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
        let content = if body_empty {
            content.child(note("Resposta sem corpo."))
        } else if exchange.is_binary {
            content.children(inspection.data.hex.rows.iter().map(hex_line))
        } else if tree {
            match inspection.active_tree() {
                None => content.child(note(
                    "Árvore indisponível: só para corpo JSON válido de até 512 KiB.",
                )),
                Some(active) => {
                    content.children(active.tree.rows.iter().enumerate().map(|(i, row)| {
                        let pointer = row.pointer.clone();
                        let closed = active.collapsed.contains(&row.pointer);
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
                            // Só entra quando a chave tem como ser escrita no filtro.
                            .when_some(row.path.clone(), |line, path| {
                                line.child(
                                    action(("json-path", i))
                                        .size(px(18.))
                                        .flex_none()
                                        .accessibility_label(format!(
                                            "Copiar caminho de {}",
                                            row.label
                                        ))
                                        .child(Icon::new(IconName::Copy).size(px(12.)))
                                        .on_click(move |_, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                path.clone(),
                                            ))
                                        }),
                                )
                            })
                    }))
                }
            }
        } else {
            let json = exchange.is_json && view == ResponseView::Pretty;
            let (matches, current) = inspection.search.as_ref().map_or((&[][..], 0), |search| {
                (search.matches.as_slice(), search.current)
            });
            let colors = inspection.colors(view);
            let context = Rc::new(BodyContext::new(
                exchange.clone(),
                filtered.clone(),
                view,
                inspection.serial,
                inspection.selection.clone(),
                self.focus.clone(),
            ));
            content.children(
                rows.iter()
                    .enumerate()
                    .skip(block * ROWS_PER_BLOCK)
                    .take(ROWS_PER_BLOCK)
                    .map(|(index, row)| {
                        let row_colors = colors
                            .get(index)
                            .map_or(&[][..], |colors| colors.as_slice());
                        let highlights = line_highlights(&row.range, row_colors, matches, current);
                        text_line(index, row, json, highlights, wrap, &context)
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
        if textual && let Some(filter) = &inspection.filter {
            panel = panel.child(filter_bar(id, filter, cx));
        }
        // Em JSON, só o Formatado é cortado: o Original e a árvore partem do texto inteiro.
        // Com trecho escolhido, o corte que vale é o do trecho.
        let clipped = filtered
            .as_ref()
            .map_or(exchange.clipped, |body| body.clipped);
        if clipped && !exchange.is_binary && (!exchange.is_json || view == ResponseView::Pretty) {
            panel = panel.child(warning(if filtered.is_some() {
                "Formatado parcial: o trecho tem mais de 2.000 linhas. Use Original para vê-lo inteiro."
            } else if exchange.is_json {
                "Formatado parcial: a busca cobre só este trecho. Use Original para o texto inteiro."
            } else {
                "Prévia parcial: a busca cobre só a prévia. Salve o corpo para ver todos os bytes."
            }));
        }
        // Corpo grande demais para a Árvore e o filtro: a prévia não tem como ser analisada.
        if textual
            && inspection.tree.is_none()
            && exchange.clipped
            && exchange.original.trim_start().starts_with(['{', '['])
        {
            panel = panel.child(warning(
                "Filtro por caminho indisponível: só para corpo JSON válido de até 512 KiB.",
            ));
        }
        if exchange.is_binary && inspection.data.hex.clipped {
            panel = panel.child(warning(format!(
                "Hexadecimal cortado nos primeiros {MAX_HEX_BYTES} de {} bytes.",
                exchange.body_len()
            )));
        }
        if tree
            && inspection
                .active_tree()
                .is_some_and(|active| active.tree.clipped)
        {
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
        if let Some(notice) = save_notice_line(inspection) {
            panel = panel.child(notice);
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
        // Cada texto selecionável tem id próprio nesta resposta e a posição dele na cópia.
        let serial = inspection.serial;
        let mut order = 0;
        let mut select = |text: String| {
            order += 1;
            selectable("detalhe", serial, order, text)
        };
        let mut lines = vec![
            heading("Resposta"),
            field("Status", select(exchange.status_text.to_string())),
            field(
                "Tamanho do corpo",
                select(format!("{} ({size} bytes)", size_label(size as u64))),
            ),
            field("Versão HTTP", select(exchange.http_version.to_owned())),
        ];
        // Do histórico, o primeiro byte não foi guardado: não aparece, para não parecer medido.
        if !data.from_history {
            lines.push(field(
                "Primeiro byte",
                select(format!("{} ms", exchange.transport.ttfb.as_millis())),
            ));
        }
        lines.push(field(
            "Tempo total",
            select(format!("{} ms", exchange.duration_ms)),
        ));
        if let Some(url) = &data.final_url {
            lines.push(field("URL final", select(url.to_owned())));
        }

        lines.push(heading("Redirecionamentos"));
        if data.redirects.is_empty() {
            lines.push(note("Nenhum redirecionamento seguido."));
        } else {
            lines.extend(
                data.redirects
                    .iter()
                    .map(|hop| div().child(select(hop.to_owned()))),
            );
        }

        lines.push(heading("Cabeçalhos repetidos"));
        let repeated = repeated_headers(&exchange.headers);
        if repeated.is_empty() {
            lines.push(note("Nenhum."));
        }
        for (name, values) in repeated {
            lines.push(field(&name, select(format!("{} valores", values.len()))));
            lines.extend(
                values
                    .into_iter()
                    .map(|value| div().pl_4().child(select(value.to_owned()))),
            );
        }

        let sent = &data.sent;
        lines.push(heading("Requisição enviada"));
        lines.push(note(if data.from_history {
            "Do histórico: método e URL foram guardados. Cabeçalhos e corpo enviados não são guardados, e não aparecem aqui."
        } else {
            "Segredos mascarados e JSON reformatado. É a requisição preparada: o que o transporte acrescenta no envio (Host, Content-Length, cookies, proxy) não aparece."
        }));
        lines.push(div().child(select(format!("{} {}", sent.method, sent.url))));
        if !data.from_history {
            lines.push(
                div().children(
                    sent.headers
                        .iter()
                        .enumerate()
                        .map(|(index, (name, value))| {
                            let Some(actual) = sent.revealable_header(index) else {
                                return field(name, select(value.to_owned())).into_any_element();
                            };
                            let revealed = inspection.header_revealed(index);
                            let shown = if revealed { actual } else { value.as_str() };
                            let label = if revealed {
                                format!("Ocultar {name}")
                            } else {
                                format!("Mostrar {name}")
                            };
                            // O botão continua não selecionável: o clique revela ou esconde o valor.
                            action(("sent-header", index))
                                .accessibility_label(label)
                                .justify_start()
                                .w_full()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .child(field(name, shown.to_owned()).w_full()),
                                )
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
        }
        match &sent.body {
            _ if data.from_history => {
                lines.push(heading("Corpo enviado"));
                lines.push(note("Não guardado no histórico."));
            }
            Some(body) => {
                lines.push(heading("Corpo enviado"));
                if sent.body_clipped {
                    lines.push(note("Corpo enviado cortado nos primeiros 64 KiB."));
                }
                lines.push(div().child(select(body.to_owned())));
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

fn field(name: &str, value: impl IntoElement) -> Div {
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
                .child(value),
        )
}

fn note(text: &'static str) -> Div {
    div()
        .py_1()
        .font_family("sans-serif")
        .text_color(rgb(TEXT_MUTED))
        .child(text)
}

/// O aviso do último salvamento do corpo, se há um. Serve à aba comum e ao stream.
pub(crate) fn save_notice_line(inspection: &Inspection) -> Option<Stateful<Div>> {
    let outcome = inspection.save_notice.as_ref()?;
    let (message, color) = match outcome {
        Ok(message) => (message, SUCCESS),
        Err(message) => (message, DANGER),
    };
    Some(
        div()
            .id("save-notice")
            .role(Role::Status)
            .aria_label(message.clone())
            .px_5()
            .pb_1()
            .text_size(px(11.))
            .text_color(rgb(color))
            .child(message.clone()),
    )
}

pub(crate) fn warning(text: impl Into<SharedString>) -> Div {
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

pub(crate) fn text_button(id: &'static str, label: &'static str) -> gpui_kit::base::Button {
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

/// Campo do caminho e o que ele diz: o trecho mostrado, o aviso ou a escolha em andamento.
fn filter_bar(id: usize, filter: &PathFilter, cx: &Context<Workbench>) -> Div {
    let (message, color) = if filter.task.is_some() {
        ("Filtrando…".to_owned(), TEXT_MUTED)
    } else if let Some(problem) = &filter.problem {
        (problem.clone(), DANGER)
    } else if let Some(body) = &filter.shown {
        (format!("Mostrando só {}.", body.path), TEXT_MUTED)
    } else {
        (
            "Digite um caminho, como $.itens[0].id.".to_owned(),
            TEXT_MUTED,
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
                    Input::new(&filter.input)
                        .appearance(false)
                        .aria_label("Caminho no corpo"),
                ),
        )
        .child(
            div()
                .id("filter-status")
                .role(Role::Status)
                .aria_label(message.clone())
                // Um caminho longo fica cortado na tela; o aviso completo continua no nome acessível.
                .max_w(relative(0.5))
                .min_w_0()
                .truncate()
                .text_size(px(12.))
                .text_color(rgb(color))
                .child(message),
        )
        .child(
            text_button("close-filter", "×")
                .accessibility_label("Fechar filtro")
                .on_click(cx.listener(move |this, _, _, cx| this.close_filter(id, cx))),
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
            original_colors: Vec::new(),
            formatted_colors: Vec::new(),
            json: None,
            tree: Default::default(),
            hex: hex_preview(&[], 0),
            sent,
            final_url: None,
            redirects: Vec::new(),
            graphql_errors: false,
            from_history: false,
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
