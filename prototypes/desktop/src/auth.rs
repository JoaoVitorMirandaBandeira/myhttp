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
    Choice, ChoiceState, TabKey, Workbench, action, choice, completion, field,
    store::{
        AUTH_KINDS, AuthFields, SaveError, auth_label, can_save, from_session, from_vault,
        replace_saved, save_literal, save_session, shared_keyring, uses_name,
    },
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
    /// Gravação no cofre em andamento; o botão fica desligado até terminar.
    saving: bool,
    /// Por que a última gravação no cofre não trocou o campo.
    vault_error: Option<SaveError>,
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
            subscriptions.push(
                cx.subscribe(
                    state,
                    move |this, input, event: &InputEvent, cx| match event {
                        InputEvent::Change => {
                            this.auth_changed(target, cx);
                            this.completion_auth_changed(target, &input, cx);
                        }
                        InputEvent::Blur => this.completion_blurred(&input, cx),
                        _ => {}
                    },
                ),
            );
        }
        Self {
            kind,
            select,
            token,
            name,
            value,
            shown: false,
            saving: false,
            vault_error: None,
            _subscriptions: subscriptions,
        }
    }

    /// O campo secreto do tipo atual: o token no Bearer, e a senha ou a chave nos tipos com
    /// nome. Herdar e Sem autenticação não têm um.
    fn secret(&self) -> Option<&Entity<InputState>> {
        match self.kind {
            AuthType::Bearer => Some(&self.token),
            kind if uses_name(kind) => Some(&self.value),
            _ => None,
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
    labeled_input(
        label,
        Input::new(state)
            .appearance(false)
            .font_family(MONO)
            .aria_label(label),
    )
}

fn completion_labeled(
    label: &'static str,
    state: &Entity<InputState>,
    source: Option<completion::CompletionSource>,
    cx: &Context<Workbench>,
) -> Div {
    labeled_input(
        label,
        completion::input_with_completion(
            state,
            source,
            cx,
            Input::new(state)
                .appearance(false)
                .font_family(MONO)
                .aria_label(label),
        ),
    )
}

fn labeled_input(label: &'static str, input: impl IntoElement) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(6.))
        .text_color(rgb(TEXT_MUTED))
        .child(label)
        .child(field().px_2().bg(rgb(BG_RAISED)).child(input))
}

impl Workbench {
    fn auth_inputs_mut(&mut self, target: TabKey) -> Option<&mut AuthInputs> {
        match target {
            TabKey::Request(id) => Some(&mut self.drafts[id].auth),
            TabKey::Scope(id) => Some(&mut self.scopes[id].auth),
            TabKey::Environment(_) | TabKey::Network | TabKey::Run => None,
        }
    }

    fn auth_changed(&mut self, target: TabKey, cx: &mut Context<Self>) {
        if let Some(inputs) = self.auth_inputs_mut(target) {
            inputs.vault_error = None;
        }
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
        let fields = div()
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
                row.child(completion_labeled(
                    "Token",
                    &inputs.token,
                    completion::auth_source(target),
                    cx,
                ))
            })
            .when(uses_name(kind), |row| {
                row.child(completion_labeled(
                    name_label,
                    &inputs.name,
                    completion::auth_source(target),
                    cx,
                ))
                .child(completion_labeled(
                    value_label,
                    &inputs.value,
                    completion::auth_source(target),
                    cx,
                ))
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
            });
        let mut column = div()
            .flex()
            .flex_col()
            .gap_2()
            .max_w(px(760.))
            .child(fields);
        if let Some(line) = self.vault_line(target, inputs, cx) {
            column = column.child(line);
        }
        column
    }

    /// Linha abaixo dos campos com o botão que guarda o campo secreto no cofre, o aviso de que
    /// ele já é do cofre ou o erro da última gravação. Ausente quando não há nada a mostrar.
    fn vault_line(&self, target: TabKey, inputs: &AuthInputs, cx: &Context<Self>) -> Option<Div> {
        let value = inputs.secret()?.read(cx).value();
        let show = from_vault(&value) || can_save(&value) || inputs.vault_error.is_some();
        if !show {
            return None;
        }
        let saving = inputs.saving;
        let mut line = div()
            .flex()
            .flex_col()
            .gap_1()
            .text_size(px(12.))
            .line_height(px(18.))
            .text_color(rgb(TEXT_MUTED));
        if from_session(&value) {
            line = line.child("só nesta sessão");
        } else if from_vault(&value) {
            line = line.child("do cofre");
        } else if can_save(&value) {
            line = line.child(
                action("save-auth-secret")
                    .self_start()
                    .h(px(30.))
                    .px_2()
                    .border_1()
                    .border_color(rgb(BORDER_STRONG))
                    .text_color(rgb(if saving { TEXT_MUTED } else { TEXT }))
                    .child(if saving {
                        "Guardando…"
                    } else {
                        "Guardar no cofre"
                    })
                    .when(!saving, |button| {
                        button.on_click(cx.listener(move |this, _, window, cx| {
                            this.auth_save_to_vault(target, window, cx)
                        }))
                    }),
            );
        }
        if let Some(error) = &inputs.vault_error {
            let mut row = div()
                .flex()
                .items_center()
                .gap_2()
                .text_color(rgb(DANGER))
                .child(div().flex_1().min_w_0().child(error.message.clone()));
            if error.session && can_save(&value) {
                row = row.child(
                    action("use-auth-session")
                        .flex_none()
                        .h(px(30.))
                        .px_2()
                        .border_1()
                        .border_color(rgb(BORDER_STRONG))
                        .text_color(rgb(TEXT))
                        .child("Usar só nesta sessão")
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.auth_use_session(target, window, cx)
                        })),
                );
            }
            line = line.child(row);
        }
        Some(line)
    }

    /// Manda o campo secreto ao cofre fora da thread da tela. Só depois disso ele vira referência.
    fn auth_save_to_vault(&mut self, target: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = self.auth_inputs_mut(target) else {
            return;
        };
        if inputs.saving {
            return;
        }
        let Some(field) = inputs.secret().cloned() else {
            return;
        };
        let sent = field.read(cx).value().to_string();
        if !can_save(&sent) {
            return;
        }
        inputs.saving = true;
        inputs.vault_error = None;
        cx.notify();
        let to_store = sent.clone();
        cx.spawn_in(window, async move |view, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move {
                    let keyring = shared_keyring().map_err(|error| SaveError {
                        message: error.to_string(),
                        session: false,
                    })?;
                    save_literal(&*keyring, &to_store, AUTH_LABEL)
                })
                .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.auth_vault_done(target, field, sent, saved, window, cx);
            });
        })
        .detach();
    }

    /// Guarda o campo só nesta sessão, quando o cofre está bloqueado ou indisponível. É síncrono:
    /// não há I/O, então o campo não muda no meio do caminho.
    fn auth_use_session(&mut self, target: TabKey, window: &mut Window, cx: &mut Context<Self>) {
        let Some(inputs) = self.auth_inputs_mut(target) else {
            return;
        };
        if inputs.saving {
            return;
        }
        let Some(field) = inputs.secret().cloned() else {
            return;
        };
        let sent = field.read(cx).value().to_string();
        if !can_save(&sent) {
            return;
        }
        let saved = save_session(&sent);
        self.auth_vault_done(target, field, sent, saved, window, cx);
    }

    /// Troca o campo pela referência, se ele ainda tem o valor enviado; senão mantém o que está.
    /// Se a aba foi recriada enquanto gravava, o campo já não é dela e nada muda.
    fn auth_vault_done(
        &mut self,
        target: TabKey,
        field: Entity<InputState>,
        sent: String,
        saved: Result<String, SaveError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inputs) = self.auth_inputs_mut(target) else {
            return;
        };
        match vault_done([&inputs.token, &inputs.value], inputs.secret(), &field) {
            VaultDone::Ignore => return,
            VaultDone::ClearSaving => {
                // O tipo mudou durante a gravação: o botão não pode ficar preso em "Guardando…".
                inputs.saving = false;
                cx.notify();
                return;
            }
            VaultDone::Apply => {}
        }
        inputs.saving = false;
        let current = field.read(cx).value().to_string();
        match replace_saved(&current, &sent, saved) {
            Ok(reference) => {
                inputs.vault_error = None;
                field.update(cx, |input, cx| input.set_value(reference, window, cx));
                self.auth_changed(target, cx);
            }
            Err(error) => inputs.vault_error = Some(error),
        }
        cx.notify();
    }
}

/// Rótulo do item no cofre do sistema. Não traz o valor.
const AUTH_LABEL: &str = "myhttp · autenticação";

/// O que fazer quando a gravação no cofre termina.
#[derive(Debug, PartialEq)]
enum VaultDone {
    /// O campo não é mais da aba (ela foi recriada enquanto gravava): nada muda.
    Ignore,
    /// O campo ainda é da aba, mas não é mais o secreto (o tipo mudou): só solta o botão.
    ClearSaving,
    /// O campo ainda é o secreto da aba: troca o valor pela referência.
    Apply,
}

/// Decide a conclusão. `fields` são o token e o valor da aba, os dois campos que vão ao cofre,
/// e `secret` o campo secreto do tipo atual.
fn vault_done<T: PartialEq>(fields: [&T; 2], secret: Option<&T>, field: &T) -> VaultDone {
    if !fields.contains(&field) {
        VaultDone::Ignore
    } else if secret != Some(field) {
        VaultDone::ClearSaving
    } else {
        VaultDone::Apply
    }
}

#[cfg(test)]
mod tests {
    use super::{VaultDone, vault_done};

    // Campos simulados: o token é 1 e o valor é 3, os dois que podem ir ao cofre.
    const FIELDS: [&u8; 2] = [&1, &3];

    #[test]
    fn applies_to_the_secret_field_of_the_tab() {
        assert_eq!(vault_done(FIELDS, Some(&3), &3), VaultDone::Apply);
        assert_eq!(vault_done(FIELDS, Some(&1), &1), VaultDone::Apply);
    }

    #[test]
    fn ignores_field_of_recreated_tab() {
        // Descartar recria os campos: o pedido antigo aponta para um campo que não é mais da aba.
        assert_eq!(vault_done(FIELDS, Some(&3), &9), VaultDone::Ignore);
    }

    #[test]
    fn only_clears_saving_when_auth_type_changed() {
        assert_eq!(vault_done(FIELDS, Some(&1), &3), VaultDone::ClearSaving);
        assert_eq!(vault_done(FIELDS, None, &3), VaultDone::ClearSaving);
    }
}
