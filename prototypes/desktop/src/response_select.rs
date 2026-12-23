//! Seleção com o mouse no corpo da resposta.
//!
//! Cada linha do corpo é um elemento próprio, com o seu handle na seleção da janela. Assim, uma
//! seleção que atravessa linhas vira a fatia exata do corpo: as quebras e as linhas em branco
//! reais ficam, e a linha que a tela só divide pela largura não ganha quebra.

use std::{cell::RefCell, collections::BTreeMap, ops::Range, rc::Rc, sync::Arc};

use gpui_kit::base::{
    SelectableText, TextSelectionHandle, TextSelectionRegistration, TextSelectionRun, Theme,
};
use gpui_kit::{prelude::*, *};

use crate::{
    demo::Exchange,
    response::ResponseView,
    response_model::{FilteredBody, Mark, TextRow, row_highlights},
    response_view::shown_text,
    theme::*,
};

const MATCH_BG: u32 = 0x5c4a1e;

/// Intervalos, em bytes do corpo, da parte selecionada de cada linha pintada neste quadro,
/// pelo índice da linha. Uma linha que não está na seleção não tem entrada.
pub type BodySelection = Rc<RefCell<BTreeMap<usize, Range<usize>>>>;

/// O que as linhas de uma resposta compartilham: o corpo, a seleção e o foco da janela.
pub struct BodyContext {
    exchange: Arc<Exchange>,
    /// O trecho escolhido pelo filtro, quando há um: as linhas são dele, não do corpo inteiro.
    filtered: Option<Arc<FilteredBody>>,
    view: ResponseView,
    /// Identifica a resposta nos ids das linhas: uma resposta nova não herda a seleção.
    serial: u64,
    selection: BodySelection,
    /// Foco da janela. Quando a seleção começa no corpo, ele tira o foco de qualquer campo.
    focus: FocusHandle,
}

impl BodyContext {
    pub fn new(
        exchange: Arc<Exchange>,
        filtered: Option<Arc<FilteredBody>>,
        view: ResponseView,
        serial: u64,
        selection: BodySelection,
        focus: FocusHandle,
    ) -> Self {
        Self {
            exchange,
            filtered,
            view,
            serial,
            selection,
            focus,
        }
    }

    fn row_id(&self, index: usize) -> ElementId {
        let name = if self.view == ResponseView::Original {
            "corpo-original"
        } else {
            "corpo-formatado"
        };
        text_id(name, self.serial, index)
    }
}

/// Id estável de um texto selecionável: único entre respostas, modos e posições.
pub fn text_id(name: &'static str, serial: u64, index: usize) -> ElementId {
    ElementId::NamedInteger(name.into(), (serial << 32) | (index as u64))
}

/// Texto de Cabeçalhos ou Detalhes que o mouse pode selecionar. `order` é a posição na cópia.
pub fn selectable(
    name: &'static str,
    serial: u64,
    order: usize,
    text: impl Into<SharedString>,
) -> SelectableText {
    SelectableText::new(text_id(name, serial, order), text).document_order(order as u64)
}

/// O intervalo, em bytes do corpo, da parte selecionada de uma linha que começa em `row_start`.
/// Seleção vazia não entra.
pub fn absolute_range(row_start: usize, local: Option<Range<usize>>) -> Option<Range<usize>> {
    local
        .filter(|local| !local.is_empty())
        .map(|local| row_start + local.start..row_start + local.end)
}

/// O texto copiado: da primeira ao último byte selecionados, com as quebras reais do corpo.
pub fn copied_text(text: &str, selected: &BTreeMap<usize, Range<usize>>) -> String {
    let start = selected.values().map(|range| range.start).min();
    let end = selected.values().map(|range| range.end).max();
    match (start, end) {
        (Some(start), Some(end)) => text.get(start..end).unwrap_or_default().to_owned(),
        _ => String::new(),
    }
}

/// A cópia que a linha `index` entrega à janela. Só a primeira linha com seleção devolve o
/// texto; as outras devolvem vazio, que a janela descarta.
pub fn copy_of_row(index: usize, text: &str, selected: &BTreeMap<usize, Range<usize>>) -> String {
    if selected.keys().next() == Some(&index) {
        copied_text(text, selected)
    } else {
        String::new()
    }
}

/// Destaques de uma linha, relativos a ela: cores da sintaxe e ocorrências da busca.
pub fn line_highlights(
    row: &Range<usize>,
    colors: &[(Range<usize>, u32)],
    matches: &[Range<usize>],
    current: usize,
) -> Vec<(Range<usize>, HighlightStyle)> {
    row_highlights(row, colors, matches, current)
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
        .collect()
}

/// Uma linha de texto do corpo, com o número dela na margem quando houver.
pub fn text_line(
    index: usize,
    row: &TextRow,
    json: bool,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    wrap: bool,
    context: &Rc<BodyContext>,
) -> Div {
    let line = shown_text(&context.exchange, context.filtered.as_deref(), context.view)
        [row.range.clone()]
    .to_owned();
    let body_row = BodyRow::new(
        context.clone(),
        index,
        row.range.start,
        SharedString::from(line),
        highlights,
    );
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
                .child(body_row),
        )
}

/// Uma linha do corpo: o texto estilizado, visto pela seleção da janela como um texto próprio.
pub struct BodyRow {
    id: ElementId,
    index: usize,
    /// Onde a linha começa no corpo, para os intervalos ficarem absolutos.
    start: usize,
    text: SharedString,
    styled: StyledText,
    context: Rc<BodyContext>,
}

impl BodyRow {
    fn new(
        context: Rc<BodyContext>,
        index: usize,
        start: usize,
        text: SharedString,
        highlights: Vec<(Range<usize>, HighlightStyle)>,
    ) -> Self {
        Self {
            id: context.row_id(index),
            index,
            start,
            styled: StyledText::new(text.clone()).with_highlights(highlights),
            text,
            context,
        }
    }
}

/// O handle da linha e a assinatura que repinta a janela quando a seleção muda. Fica no estado
/// do elemento, então os dois são criados uma vez e vivem enquanto a linha existir.
struct OwnedSelection {
    handle: TextSelectionHandle,
    _refresh: Subscription,
}

impl Element for BodyRow {
    type RequestLayoutState = TextSelectionHandle;
    type PrepaintState = Hitbox;

    fn id(&self) -> Option<ElementId> {
        Some(self.id.clone())
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let index = self.index;
        let text = self.text.clone();
        let context = self.context.clone();
        let handle = window.with_element_state(
            global_id.expect("a linha do corpo tem id estável"),
            |retained: Option<OwnedSelection>, window| {
                let retained = retained.unwrap_or_else(|| {
                    let handle = TextSelectionHandle::new(text, cx);
                    let copy = context.clone();
                    handle.copy_with(
                        move |_| {
                            let text =
                                shown_text(&copy.exchange, copy.filtered.as_deref(), copy.view);
                            copy_of_row(index, text, &copy.selection.borrow())
                        },
                        cx,
                    );
                    let focus = context.focus.clone();
                    handle.focus_with(move |window, cx| focus.focus(window, cx), cx);
                    let refresh = handle.refresh_window_on_change(window, cx);
                    OwnedSelection {
                        handle,
                        _refresh: refresh,
                    }
                });
                (retained.handle.clone(), retained)
            },
        );
        let (layout_id, ()) = self
            .styled
            .request_layout(global_id, inspector_id, window, cx);
        (layout_id, handle)
    }

    fn prepaint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        handle: &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        self.styled
            .prepaint(global_id, inspector_id, bounds, &mut (), window, cx);
        let hitbox = window.insert_hitbox(bounds, HitboxBehavior::Normal);
        let registration = TextSelectionRegistration::new(hitbox.clone(), bounds)
            .with_document_order(self.index as u64)
            .with_text_bounds(vec![bounds])
            .with_rendered_element(handle, window, cx);
        handle.register(registration, window, cx);
        hitbox
    }

    fn paint(
        &mut self,
        global_id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        handle: &mut Self::RequestLayoutState,
        _hitbox: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let layout = self.styled.layout().clone();
        let projection = handle.update_runs(
            &[
                TextSelectionRun::new(self.text.clone(), layout.clone(), bounds)
                    .with_document_order(self.index as u64),
            ],
            cx,
        );
        let local = projection.ranges().iter().flatten().next().cloned();
        // Esta linha só entra na cópia com a parte dela; a entrada antiga sai se a seleção saiu.
        {
            let mut selected = self.context.selection.borrow_mut();
            match absolute_range(self.start, local.clone()) {
                Some(range) => {
                    selected.insert(self.index, range);
                }
                None => {
                    selected.remove(&self.index);
                }
            }
        }
        if let Some(range) = local {
            let color = Theme::global(cx).tokens.colors.selection;
            paint_selection(&layout, range, color, window);
        }
        self.styled.paint(
            global_id,
            inspector_id,
            bounds,
            &mut (),
            &mut (),
            window,
            cx,
        );
    }
}

fn paint_selection(layout: &TextLayout, range: Range<usize>, color: Hsla, window: &mut Window) {
    let (Some(start), Some(end)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return;
    };
    for bounds in selection_quad_bounds(start, end, layout.bounds(), layout.line_height()) {
        window.paint_quad(PaintQuad {
            bounds,
            background: color.into(),
            corner_radii: Corners::default(),
            border_widths: Edges::default(),
            border_color: transparent_black(),
            border_style: BorderStyle::default(),
        });
    }
}

/// Retângulos que cobrem a seleção entre dois pontos de texto, como o `SelectableText` faz.
fn selection_quad_bounds(
    start: Point<Pixels>,
    end: Point<Pixels>,
    bounds: Bounds<Pixels>,
    line_height: Pixels,
) -> Vec<Bounds<Pixels>> {
    if start.y == end.y {
        return vec![Bounds::from_corners(
            start,
            Point::new(end.x, end.y + line_height),
        )];
    }

    let mut quads = vec![Bounds::from_corners(
        start,
        Point::new(bounds.right(), start.y + line_height),
    )];
    if end.y > start.y + line_height {
        quads.push(Bounds::from_corners(
            Point::new(bounds.left(), start.y + line_height),
            Point::new(bounds.right(), end.y),
        ));
    }
    quads.push(Bounds::from_corners(
        Point::new(bounds.left(), end.y),
        Point::new(end.x, end.y + line_height),
    ));
    quads
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{absolute_range, copied_text, copy_of_row, text_id};
    use crate::response_model::{MAX_ROW_BYTES, TextRow, text_rows};

    /// Seleciona `local` da linha `row` e devolve a entrada que o `paint` guardaria.
    fn select(
        selected: &mut BTreeMap<usize, std::ops::Range<usize>>,
        rows: &[TextRow],
        row: usize,
        local: std::ops::Range<usize>,
    ) {
        match absolute_range(rows[row].range.start, Some(local)) {
            Some(range) => {
                selected.insert(row, range);
            }
            None => {
                selected.remove(&row);
            }
        }
    }

    #[test]
    fn copia_atravessa_linhas_e_mantem_quebras_e_linha_em_branco() {
        let text = "{\r\n  \"a\": 1,\n\n  \"b\": 2\n}";
        let rows = text_rows(text);
        assert_eq!(rows.len(), 5);
        let mut selected = BTreeMap::new();
        let first = &rows[1];
        select(&mut selected, &rows, 1, 2..first.range.len());
        select(&mut selected, &rows, 3, 0..5);

        let expected = "\"a\": 1,\n\n  \"b\"";
        assert_eq!(copied_text(text, &selected), expected);
        assert_eq!(copy_of_row(1, text, &selected), expected);
        assert_eq!(copy_of_row(3, text, &selected), "");
    }

    #[test]
    fn linha_longa_dividida_copia_sem_quebra_extra() {
        let text = format!("x{}\ny", "é".repeat(MAX_ROW_BYTES));
        let rows = text_rows(&text);
        assert_eq!(rows[1].number, None);
        let mut selected = BTreeMap::new();
        let last = rows.len() - 2;
        select(&mut selected, &rows, 0, 3..rows[0].range.len());
        for row in 1..=last {
            select(&mut selected, &rows, row, 0..rows[row].range.len());
        }

        let copied = copied_text(&text, &selected);
        assert!(!copied.contains('\n'));
        assert_eq!(copied, &text[3..rows[last].range.end]);
    }

    #[test]
    fn selecao_dentro_de_uma_linha_e_vazio_sem_selecao() {
        let text = "{\"token\": \"abc\"}";
        let rows = text_rows(text);
        let mut selected = BTreeMap::new();
        select(&mut selected, &rows, 0, 11..14);
        assert_eq!(copied_text(text, &selected), "abc");

        assert_eq!(copied_text(text, &BTreeMap::new()), "");
        assert_eq!(copy_of_row(0, text, &BTreeMap::new()), "");
        assert_eq!(absolute_range(4, Some(2..2)), None);
        assert_eq!(absolute_range(4, None), None);
    }

    #[test]
    fn ids_de_respostas_e_modos_diferentes_nao_se_repetem() {
        assert_ne!(
            text_id("corpo-formatado", 1, 0),
            text_id("corpo-formatado", 2, 0)
        );
        assert_ne!(
            text_id("corpo-formatado", 1, 0),
            text_id("corpo-original", 1, 0)
        );
        assert_ne!(
            text_id("corpo-formatado", 1, 0),
            text_id("corpo-formatado", 1, 1)
        );
    }
}
