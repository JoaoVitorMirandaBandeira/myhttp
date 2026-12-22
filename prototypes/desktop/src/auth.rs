//! Campos de autenticação, iguais na requisição e na aba de coleção ou pasta.

use gpui_kit::{
    component::{
        IndexPath,
        input::{Input, InputEvent, InputState},
        select::{Select, SelectEvent},
    },
    prelude::*,
    *,
};
use myhttp_core::AuthType;

use crate::{
    Choice, ChoiceState, TabKey, Workbench, action, choice, field,
    store::{AUTH_KINDS, AuthFields, auth_label, uses_name},
    theme::*,
};

pub struct AuthInputs {
    pub kind: AuthType,
    select: ChoiceState,
    token: Entity<InputState>,
    name: Entity<InputState>,
    value: Entity<InputState>,
    /// Token, senha e chave visíveis.
    shown: bool,
    _subscriptions: Vec<Subscription>,
}

fn input(
    value: &str,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(value.to_owned())
            .masked(masked)
    })
}

impl AuthInputs {
    pub fn new(
        target: TabKey,
        kind: AuthType,
        fields: &AuthFields,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let selected = AUTH_KINDS
            .iter()
            .position(|item| *item == kind)
            .unwrap_or_default();
        let select = choice(&AUTH_KINDS.map(auth_label), selected, window, cx);
        let token = input(&fields.token, true, window, cx);
        let name = input(&fields.name, false, window, cx);
        let value = input(&fields.value, true, window, cx);
        let mut subscriptions =
            vec![
                cx.subscribe(&select, move |this, _, event: &SelectEvent<Choice>, cx| {
                    if let SelectEvent::Confirm(Some(label)) = event
                        && let Some(kind) = AUTH_KINDS
                            .into_iter()
                            .find(|kind| auth_label(*kind) == *label)
                        && let Some(inputs) = this.auth_inputs_mut(target)
                    {
                        inputs.kind = kind;
                        this.auth_changed(target, cx);
                    }
                }),
            ];
        for state in [&token, &name, &value] {
            subscriptions.push(cx.subscribe(state, move |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.auth_changed(target, cx);
                }
            }));
        }
        Self {
            kind,
            select,
            token,
            name,
            value,
            shown: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn fields(&self, cx: &App) -> AuthFields {
        AuthFields {
            token: self.token.read(cx).value().to_string(),
            name: self.name.read(cx).value().to_string(),
            value: self.value.read(cx).value().to_string(),
        }
    }

    /// Passa a usar Bearer com o token dado.
    pub fn use_bearer(&mut self, token: &str, window: &mut Window, cx: &mut App) {
        self.kind = AuthType::Bearer;
        let row = AUTH_KINDS
            .iter()
            .position(|kind| *kind == AuthType::Bearer)
            .unwrap_or_default();
        self.select.update(cx, |select, cx| {
            select.set_selected_index(Some(IndexPath::default().row(row)), window, cx);
        });
        self.token.update(cx, |input, cx| {
            input.set_value(token.to_owned(), window, cx);
        });
    }

    pub fn set(&self, fields: &AuthFields, window: &mut Window, cx: &mut App) {
        for (state, value) in [
            (&self.token, &fields.token),
            (&self.name, &fields.name),
            (&self.value, &fields.value),
        ] {
            state.update(cx, |input, cx| input.set_value(value.clone(), window, cx));
        }
    }
}

pub fn labeled(label: &'static str, state: &Entity<InputState>) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .text_color(rgb(TEXT_MUTED))
        .child(label)
        .child(
            field().px_2().bg(rgb(BG_RAISED)).child(
                Input::new(state)
                    .appearance(false)
                    .font_family(MONO)
                    .aria_label(label),
            ),
        )
}

impl Workbench {
    fn auth_inputs_mut(&mut self, target: TabKey) -> Option<&mut AuthInputs> {
        match target {
            TabKey::Request(id) => Some(&mut self.drafts[id].auth),
            TabKey::Scope(id) => Some(&mut self.scopes[id].auth),
            TabKey::Environment(_) | TabKey::Network => None,
        }
    }

    fn auth_changed(&mut self, target: TabKey, cx: &mut Context<Self>) {
        if let TabKey::Request(id) = target {
            self.touch(id, cx);
        } else {
            self.close_warning.edited();
            cx.notify();
        }
    }

    /// Seletor do tipo e os campos que ele usa.
    pub fn auth_editor(&self, target: TabKey, inputs: &AuthInputs, cx: &Context<Self>) -> Div {
        let kind = inputs.kind;
        let shown = inputs.shown;
        let value_label = match kind {
            AuthType::Basic => "Senha",
            _ => "Valor",
        };
        let name_label = match kind {
            AuthType::Basic => "Usuário",
            AuthType::ApiQuery => "Nome do parâmetro",
            _ => "Nome do cabeçalho",
        };
        div()
            .flex()
            .gap_4()
            .max_w(px(760.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .w(px(200.))
                    .flex_none()
                    .text_color(rgb(TEXT_MUTED))
                    .child("Tipo")
                    .child(
                        Select::new(&inputs.select)
                            .w_full()
                            .h(px(34.))
                            .accessibility_label("Tipo de autenticação")
                            .bg(rgb(BG_RAISED)),
                    ),
            )
            .when(kind == AuthType::Bearer, |row| {
                row.child(labeled("Token", &inputs.token))
            })
            .when(uses_name(kind), |row| {
                row.child(labeled(name_label, &inputs.name))
                    .child(labeled(value_label, &inputs.value))
            })
            .when(kind == AuthType::Bearer || uses_name(kind), |row| {
                row.child(
                    action("show-auth-secret")
                        .h(px(34.))
                        .px_2()
                        .mt(px(22.))
                        .flex_none()
                        .text_color(rgb(ACCENT_TEXT))
                        .child(if shown { "Ocultar" } else { "Mostrar" })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let Some(inputs) = this.auth_inputs_mut(target) else {
                                return;
                            };
                            inputs.shown = !shown;
                            for state in [inputs.token.clone(), inputs.value.clone()] {
                                state.update(cx, |input, cx| input.set_masked(shown, window, cx));
                            }
                            cx.notify();
                        })),
                )
            })
    }
}
