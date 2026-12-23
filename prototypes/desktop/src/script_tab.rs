//! Aba Scripts da requisição: um editor para cada fase, a escolha entre as duas e o aviso de
//! quais têm texto. O que o texto faz está em `store/scripts.rs`; o resultado, em `response.rs`.

use gpui_kit::{
    component::{
        input::{EditorState, InputEvent},
        radio::Radio,
    },
    prelude::*,
    *,
};

use crate::{
    Draft, Workbench,
    body::{code_editor, code_field},
    completion::CompletionSource,
    store::{Phase, is_blank_script},
    theme::*,
};

/// Exemplos de uma linha, que aparecem no editor vazio.
pub const BEFORE_HINT: &str = "// Exemplo: env.token = \"abc\";";
pub const AFTER_HINT: &str = "// Exemplo: teste(\"status 200\", res.status === 200);";

/// Editor de um script: JavaScript, com números de linha e indentação de 4 espaços.
pub fn editor(
    value: &str,
    hint: &str,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<EditorState> {
    code_editor(value, hint, "javascript", true, window, cx)
}

/// As mudanças de cada editor marcam a aba como alterada, atualizam as sugestões e chegam ao
/// rascunho e ao salvamento pelo texto do editor.
pub fn subscribe(
    id: usize,
    before: &Entity<EditorState>,
    after: &Entity<EditorState>,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Vec<Subscription> {
    [(before, false), (after, true)]
        .into_iter()
        .map(|(editor, after_phase)| {
            cx.subscribe_in(
                editor,
                window,
                move |this, editor, event: &InputEvent, window, cx| match event {
                    InputEvent::Change => {
                        this.touch(id, cx);
                        this.completion_script_changed(id, after_phase, editor, cx);
                        this.completion_refresh_anchor_after_paint(editor, window, cx);
                    }
                    InputEvent::Blur => this.completion_editor_blurred(editor, cx),
                    _ => {}
                },
            )
        })
        .collect()
}

fn phase_title(phase: Phase) -> &'static str {
    match phase {
        Phase::Before => "Antes de enviar",
        Phase::After => "Depois da resposta",
    }
}

impl Draft {
    /// O editor de uma fase.
    pub fn script_editor(&self, phase: Phase) -> &Entity<EditorState> {
        match phase {
            Phase::Before => &self.script_before,
            Phase::After => &self.script_after,
        }
    }

    /// Quantas fases têm texto. A aba Scripts mostra o número, e o rascunho e o salvamento
    /// usam o mesmo texto.
    pub fn script_count(&self, cx: &App) -> usize {
        [Phase::Before, Phase::After]
            .into_iter()
            .filter(|&phase| !is_blank_script(&self.script_editor(phase).read(cx).value()))
            .count()
    }
}

impl Workbench {
    /// A aba Scripts: a escolha entre as fases, e o editor da escolhida. O editor ocupa a altura
    /// que sobra no painel, como o corpo raw.
    pub fn scripts_editor(&self, request: usize, cx: &Context<Self>) -> Div {
        let draft = &self.drafts[request];
        let shown = draft.script_phase;
        let choices = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .items_center()
            .gap_x(px(18.))
            .gap_y(px(4.))
            .mb_3()
            .children([Phase::Before, Phase::After].into_iter().enumerate().map(
                |(index, phase)| {
                    let checked = shown == phase;
                    let filled = !is_blank_script(&draft.script_editor(phase).read(cx).value());
                    let title = phase_title(phase);
                    let label = if filled {
                        format!("{title} (com script)")
                    } else {
                        title.to_owned()
                    };
                    Radio::new(("script-phase", index))
                        .label(label)
                        .checked(checked)
                        .text_color(rgb(if checked { TEXT } else { TEXT_MUTED }))
                        .on_change(cx.listener(move |this, _, _, cx| {
                            this.drafts[request].script_phase = phase;
                            cx.notify();
                        }))
                },
            ));
        let label = match shown {
            Phase::Before => "Script antes de enviar",
            Phase::After => "Script depois da resposta",
        };
        div()
            .flex()
            .flex_col()
            .flex_grow(1.)
            .flex_shrink_0()
            .child(choices)
            .child(code_field(
                label,
                draft.script_editor(shown),
                false,
                true,
                Some(CompletionSource::Script {
                    request,
                    after: shown == Phase::After,
                }),
                cx,
            ))
    }
}
