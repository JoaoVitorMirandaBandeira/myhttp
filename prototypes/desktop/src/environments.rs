use std::{collections::HashMap, ops::Range, sync::LazyLock};

use gpui_kit::{
    component::{
        button::Button,
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
        popover::Popover,
    },
    prelude::*,
    *,
};
use regex::Regex;

use crate::{
    Icon, IconName, Section, TabKey, Workbench, action, dot,
    pairs::*,
    store::{self, EnvForm},
    theme::*,
};

pub struct Environment {
    pub name: Entity<InputState>,
    variables: Vec<Variable>,
    /// Posição no arquivo; ausente até o primeiro salvamento.
    pub slot: Option<usize>,
    /// Descartado sem nunca ter sido salvo. Continua na lista porque o índice o identifica.
    pub removed: bool,
    _subscription: Subscription,
}

struct Variable {
    key: Entity<InputState>,
    value: Entity<InputState>,
    enabled: bool,
    secret: bool,
    /// Gravação no cofre em andamento; o botão fica desligado até terminar.
    saving: bool,
    /// Por que a última gravação desta variável no cofre não trocou o valor.
    vault_error: Option<store::SaveError>,
    _subscriptions: [Subscription; 2],
}

fn input(
    value: &str,
    placeholder: &'static str,
    masked: bool,
    window: &mut Window,
    cx: &mut Context<Workbench>,
) -> Entity<InputState> {
    cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(value.to_owned())
            .placeholder(placeholder)
            .masked(masked)
    })
}

fn watch(state: &Entity<InputState>, cx: &mut Context<Workbench>) -> Subscription {
    cx.subscribe(state, |this, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            this.close_warning.edited();
        }
        if matches!(
            event,
            InputEvent::Change | InputEvent::Focus | InputEvent::Blur
        ) {
            cx.notify();
        }
    })
}

/// Como `watch`, e ainda esquece o aviso da última gravação quando o valor muda à mão: o aviso
/// deixa de valer para o texto que está na tela.
fn watch_value(value: &Entity<InputState>, cx: &mut Context<Workbench>) -> Subscription {
    let entity = value.clone();
    cx.subscribe(value, move |this, _, event: &InputEvent, cx| {
        if matches!(event, InputEvent::Change) {
            for variable in this
                .environments
                .iter_mut()
                .flat_map(|env| env.variables.iter_mut())
            {
                if variable.value == entity {
                    variable.vault_error = None;
                }
            }
        }
        if matches!(
            event,
            InputEvent::Change | InputEvent::Focus | InputEvent::Blur
        ) {
            cx.notify();
        }
    })
}

impl Variable {
    fn new(
        key: &str,
        value: &str,
        secret: bool,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let key = input(key, "nome", false, window, cx);
        let value = input(value, "valor", secret, window, cx);
        let subscriptions = [watch(&key, cx), watch_value(&value, cx)];
        Self {
            key,
            value,
            enabled: true,
            secret,
            saving: false,
            vault_error: None,
            _subscriptions: subscriptions,
        }
    }
}

impl Environment {
    pub fn new(
        form: &EnvForm,
        slot: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let name = input(&form.name, "Nome do ambiente", false, window, cx);
        let subscription = watch(&name, cx);
        Self {
            name,
            variables: form
                .variables
                .iter()
                .map(|variable| {
                    let mut row =
                        Variable::new(&variable.name, &variable.value, variable.secret, window, cx);
                    row.enabled = variable.enabled;
                    row
                })
                .collect(),
            slot,
            removed: false,
            _subscription: subscription,
        }
    }

    pub fn form(&self, cx: &App) -> EnvForm {
        EnvForm {
            name: self.name.read(cx).value().to_string(),
            variables: self
                .variables
                .iter()
                .map(|variable| store::Variable {
                    name: variable.key.read(cx).value().to_string(),
                    value: variable.value.read(cx).value().to_string(),
                    enabled: variable.enabled,
                    secret: variable.secret,
                })
                .collect(),
        }
    }

    pub fn label(&self, cx: &App) -> SharedString {
        self.name.read(cx).value()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum EnvironmentPopup {
    Menu,
    Peek,
}

pub struct Resolution {
    pub text: String,
    pub missing: Vec<String>,
    pub references: Vec<(Range<usize>, bool)>,
}

/// Aviso de variável sem valor quando a requisição tem script de antes: o script pode defini-la,
/// então o texto é neutro, e não um erro. Sem script, o aviso de erro fica em `main.rs`.
pub fn pending_message(missing: &[String]) -> String {
    let names = missing.join(", ");
    if missing.len() == 1 {
        format!("{names} ainda não tem valor: o script pode defini-la.")
    } else {
        format!("{names} ainda não têm valor: o script pode defini-las.")
    }
}

/// Só para destacar referências na tela, sobre os valores que o núcleo já resolveu.
pub fn resolve(text: &str, vars: &HashMap<SharedString, SharedString>) -> Resolution {
    static REFERENCE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"\{\{\s*([^{}"\r\n]+?)\s*\}\}"#).unwrap());
    let mut result = Resolution {
        text: String::new(),
        missing: Vec::new(),
        references: Vec::new(),
    };
    let mut end = 0;
    for capture in REFERENCE.captures_iter(text) {
        let whole = capture.get(0).unwrap();
        let key = capture[1].trim();
        let value = vars.get(&SharedString::new(key));
        result.text.push_str(&text[end..whole.start()]);
        result.references.push((whole.range(), value.is_some()));
        if let Some(value) = value {
            result.text.push_str(value);
        } else {
            result.text.push_str(whole.as_str());
            let reference = format!("{{{{{key}}}}}");
            if !result.missing.contains(&reference) {
                result.missing.push(reference);
            }
        }
        end = whole.end();
    }
    result.text.push_str(&text[end..]);
    result
}

impl Workbench {
    pub fn environment_name(&self, cx: &App) -> SharedString {
        self.active_environment.map_or_else(
            || "Sem ambiente".into(),
            |id| self.environments[id].label(cx),
        )
    }

    /// Se o script de antes da requisição pode definir variáveis: ele tem texto e há um ambiente
    /// ativo, onde ele grava. Sem ambiente, a falta de valor continua sendo erro.
    pub fn script_may_define(&self, request: usize, cx: &App) -> bool {
        self.active_environment.is_some()
            && !self.drafts[request]
                .script_before
                .read(cx)
                .value()
                .is_empty()
    }

    pub fn new_environment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.environments.len();
        let form = store::env_form(&store::new_environment());
        self.environments
            .push(Environment::new(&form, None, window, cx));
        self.close_warning.edited();
        self.section = Section::Environments;
        self.open_tab(TabKey::Environment(id), cx);
    }

    pub fn environment_list(&self, cx: &Context<Self>) -> Div {
        div().flex().flex_col()
            .children(self.environments.iter().enumerate().filter(|(_, env)| !env.removed).map(|(id, env)| {
                let active = self.active_environment == Some(id);
                action(("open-environment", id)).accessibility_label(env.label(cx)).justify_start().gap(px(10.)).px(px(10.)).py_2()
                    .when(self.active == Some(TabKey::Environment(id)), |row| row.bg(rgb(BG_SELECTED)))
                    .text_color(rgb(TEXT))
                    .child(dot(8., if active { SUCCESS } else { BORDER_STRONG }))
                    .child(div().flex_1().min_w_0().truncate().child(env.label(cx)))
                    .child(div().text_size(px(11.)).text_color(rgb(TEXT_MUTED))
                        .child(if active { "ativo".to_owned() } else { format!("{} variáveis", env.variables.len()) }))
                    .on_click(cx.listener(move |this, _, _, cx| this.open_tab(TabKey::Environment(id), cx)))
            }))
            .child(div().mt_3().mx(px(10.)).text_size(px(12.)).line_height(px(18.)).text_color(rgb(TEXT_MUTED))
                .child("O ambiente ativo resolve as variáveis {{nome}}. Variáveis da requisição têm prioridade; as de pasta e coleção valem quando ele não as define."))
    }

    pub fn environment_controls(&self, cx: &Context<Self>) -> Div {
        let active = self.active_environment;
        let menu = Popover::new("environment-menu")
            .anchor(Anchor::TopRight)
            .arrow(false)
            .appearance(false)
            .open(self.environment_popup == Some(EnvironmentPopup::Menu))
            .on_open_change(
                cx.listener(|this, open, _, cx| this.set_popup(EnvironmentPopup::Menu, *open, cx)),
            )
            .trigger(
                Button::new("environment-select")
                    .accessibility_label(format!("Ambiente ativo: {}", self.environment_name(cx)))
                    .h(px(28.))
                    .min_w(px(150.))
                    .max_w(px(220.))
                    .px(px(10.))
                    .gap_2()
                    .rounded(px(6.))
                    .bg(rgb(BG_INPUT))
                    .border_1()
                    .border_color(rgb(BORDER_INPUT))
                    .child(dot(
                        8.,
                        if active.is_some() {
                            SUCCESS
                        } else {
                            TEXT_SUBTLE
                        },
                    ))
                    .child(div().flex_1().truncate().child(self.environment_name(cx)))
                    .child(Icon::new(IconName::ChevronDown).size(px(12.))),
            )
            .child(
                popup_surface(220.)
                    .p(px(6.))
                    .children(
                        std::iter::once((None, "Sem ambiente".into()))
                            .chain(
                                self.environments
                                    .iter()
                                    .enumerate()
                                    .filter(|(_, env)| !env.removed)
                                    .map(|(id, env)| (Some(id), env.label(cx))),
                            )
                            .enumerate()
                            .map(|(i, (id, name))| {
                                action(("pick-env", i))
                                    .w_full()
                                    .justify_start()
                                    .gap_2()
                                    .p_2()
                                    .text_color(rgb(TEXT))
                                    .child(
                                        div()
                                            .w(px(14.))
                                            .text_color(rgb(ACCENT))
                                            .child(if id == active { "✓" } else { "" }),
                                    )
                                    .child(div().min_w_0().truncate().child(name))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.choose_environment(id);
                                        this.environment_popup = None;
                                        cx.notify();
                                    }))
                            }),
                    )
                    .child(div().my(px(6.)).h(px(1.)).bg(rgb(BORDER_STRONG)))
                    .child(
                        action("manage-environments")
                            .w_full()
                            .justify_start()
                            .p_2()
                            .text_color(rgb(ACCENT_TEXT))
                            .child("Gerenciar ambientes")
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.section = Section::Environments;
                                this.environment_popup = None;
                                if let Some(id) = this.active_environment {
                                    this.open_tab(TabKey::Environment(id), cx);
                                }
                                cx.notify();
                            })),
                    ),
            );
        let variables: Vec<_> = active
            .into_iter()
            .flat_map(|id| self.environments[id].variables.iter())
            .filter(|v| v.enabled && !v.key.read(cx).value().is_empty())
            .collect();
        let peek = Popover::new("environment-peek")
            .anchor(Anchor::TopRight)
            .arrow(false)
            .appearance(false)
            .open(self.environment_popup == Some(EnvironmentPopup::Peek))
            .on_open_change(
                cx.listener(|this, open, _, cx| this.set_popup(EnvironmentPopup::Peek, *open, cx)),
            )
            .trigger(
                Button::new("peek-variables")
                    .size(px(28.))
                    .p_0()
                    .border_0()
                    .bg(gpui_kit::transparent_black())
                    .accessibility_label("Ver variáveis do ambiente")
                    .child(Icon::new(IconName::Eye).size(px(16.))),
            )
            .child(
                popup_surface(340.)
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .px_3()
                            .py(px(10.))
                            .border_b_1()
                            .border_color(rgb(BORDER_STRONG))
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.environment_name(cx)),
                            )
                            .when_some(active, |line, id| {
                                line.child(
                                    action("edit-env")
                                        .text_color(rgb(ACCENT_TEXT))
                                        .child("Editar")
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.open_tab(TabKey::Environment(id), cx)
                                        })),
                                )
                            }),
                    )
                    .when(variables.is_empty(), |popup| {
                        popup.child(div().p_3().text_color(rgb(TEXT_MUTED)).child(
                            if active.is_some() {
                                "Este ambiente não tem variáveis ativas."
                            } else {
                                "Nenhum ambiente ativo. As variáveis não serão resolvidas."
                            },
                        ))
                    })
                    .children(variables.into_iter().map(|v| {
                        let value = v.value.read(cx).value();
                        let secret = v.secret || store::sensitive_name(&v.key.read(cx).value());
                        div()
                            .flex()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_t_1()
                            .border_color(rgb(BORDER))
                            .font_family(MONO)
                            .child(
                                div()
                                    .w(px(120.))
                                    .flex_none()
                                    .truncate()
                                    .text_color(rgb(ACCENT_TEXT))
                                    .child(v.key.read(cx).value()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(rgb(TEXT_SECONDARY))
                                    .child(if store::from_vault(&value) {
                                        store::FROM_VAULT.into()
                                    } else if secret {
                                        "••••••••".into()
                                    } else if value.is_empty() {
                                        "(vazio)".into()
                                    } else {
                                        value
                                    }),
                            )
                    })),
            );
        div()
            .flex()
            .items_center()
            .flex_none()
            .gap_1()
            .px_3()
            .border_l_1()
            .border_color(rgb(BORDER))
            .child(menu)
            .child(peek)
    }

    fn set_popup(&mut self, popup: EnvironmentPopup, open: bool, cx: &mut Context<Self>) {
        if open {
            self.environment_popup = Some(popup);
        } else if self.environment_popup == Some(popup) {
            self.environment_popup = None;
        }
        cx.notify();
    }

    pub fn environment_editor(
        &self,
        id: usize,
        window: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let env = &self.environments[id];
        let active = self.active_environment == Some(id);
        let dirty = self.environment_dirty(id, cx);
        let invalid_variable = env.variables.iter().find_map(|variable| {
            let name = variable.key.read(cx).value().to_string();
            if name.is_empty() {
                None
            } else {
                store::variable_name_error(&name)
            }
        });
        let save_label = crate::save_label(dirty);
        div().id("environment-editor").flex_1().min_h_0().overflow_y_scroll().px_6().py_5()
            .child(div().flex().flex_col().gap_4()
                .child(div().flex().items_center().gap_3()
                    .child(div().w(px(320.)).min_w_0().child(Input::new(&env.name).appearance(false)
                        .text_size(px(18.)).font_weight(FontWeight::SEMIBOLD).aria_label("Nome do ambiente")))
                    .when(active, |line| line.child(div().rounded_full().px(px(10.)).py(px(3.))
                        .text_size(px(12.)).font_weight(FontWeight::MEDIUM).bg(rgb(SUCCESS_BG))
                        .text_color(rgb(SUCCESS)).child("Ambiente ativo")))
                    .when(!active, |line| line.child(action("use-environment").h(px(30.)).px(px(14.))
                        .border_1().border_color(rgb(BORDER_STRONG)).text_color(rgb(TEXT))
                        .child("Usar este ambiente").on_click(cx.listener(move |this, _, _, cx| {
                            this.choose_environment(Some(id));
                            cx.notify();
                        }))))
                    .child(div().flex_1())
                    .child(action("save-environment").accessibility_label(save_label)
                        .h(px(30.)).px(px(14.)).gap(px(6.)).flex_none().border_1().border_color(rgb(BORDER_STRONG))
                        .text_color(rgb(if dirty { TEXT } else { TEXT_MUTED }))
                        .child(Icon::new(IconName::Save).size(px(14.)))
                        .child(save_label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_environment(id, cx);
                        }))))
                .child(div().max_w(px(720.)).line_height(px(20.)).text_color(rgb(TEXT_MUTED))
                    .child("Use {{variável}} em qualquer campo da requisição. Variáveis desativadas são ignoradas; valores secretos aparecem mascarados e não vão para o histórico."))
                .children(env.variables.iter().filter_map(|v| {
                    let error = v.vault_error.as_ref()?;
                    let name = v.key.read(cx).value();
                    let name = if name.is_empty() { "(sem nome)" } else { name.as_ref() };
                    let line = div().max_w(px(720.)).flex().items_center().gap_2().text_color(rgb(DANGER))
                        .child(div().flex_1().min_w_0().child(format!("{name}: {}", error.message)));
                    let offer = error.session && store::can_save(&v.value.read(cx).value());
                    let entity = v.value.clone();
                    Some(line.when(offer, |line| line.child(action(("use-variable-session", v.value.entity_id()))
                        .flex_none().px_1().py(px(3.)).border_1().border_color(rgb(BORDER_STRONG)).text_color(rgb(TEXT))
                        .child("Usar só nesta sessão").on_click(cx.listener(move |this, _, window, cx| {
                            this.env_use_session(id, entity.clone(), window, cx)
                        })))))
                }))
                .child(table().child(table_header().child(fixed_cell(40., false))
                    .child(header_cell("Variável", 1.)).child(header_cell("Valor", 1.4))
                    .child(fixed_cell(150., true).child("Secreto")).child(fixed_cell(40., true)))
                    .children(env.variables.iter().enumerate().map(|(i, v)| {
                        table_row(("variable", v.key.entity_id()), v.enabled)
                            .child(fixed_cell(40., false).child(Checkbox::new("enabled").accessibility_label("Ativar variável")
                                .checked(v.enabled).on_change(cx.listener(move |this, checked, _, cx| {
                                    this.environments[id].variables[i].enabled = *checked;
                                    this.close_warning.edited();
                                    cx.notify();
                                }))))
                            .child(input_cell(&v.key, 1., true, window, cx))
                            .child(input_cell(&v.value, 1.4, true, window, cx))
                            .child(fixed_cell(150., true).child(div().flex().flex_col().items_center().gap_1()
                                .child(Checkbox::new("secret").accessibility_label("Valor secreto")
                                .checked(v.secret).on_change(cx.listener(move |this, checked, window, cx| {
                                    let variable = &mut this.environments[id].variables[i];
                                    variable.secret = *checked;
                                    variable.value.update(cx, |s, cx| s.set_masked(*checked, window, cx));
                                    this.close_warning.edited();
                                    cx.notify();
                                })))
                                .when(v.secret, |column| column.child(vault_control(id, v, cx)))))
                            .child(fixed_cell(40., true).child(action("remove").size(px(28.)).child("×")
                                .accessibility_label("Remover variável").on_click(cx.listener(move |this, _, _, cx| {
                                    this.environments[id].variables.remove(i);
                                    this.close_warning.edited();
                                    cx.notify();
                                }))))
                    })))
                .when_some(invalid_variable, |editor, notice| {
                    editor.child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(DANGER))
                            .child(notice),
                    )
                })
                .child(action("add-variable").self_start().text_color(rgb(ACCENT_TEXT)).child("+ Adicionar variável")
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.environments[id].variables.push(Variable::new("", "", false, window, cx));
                        cx.notify();
                    }))))
    }

    /// Manda o valor de uma variável secreta ao cofre fora da thread da tela. Só depois disso
    /// o campo vira referência.
    fn env_save_to_vault(
        &mut self,
        id: usize,
        value: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sent = value.read(cx).value().to_string();
        let Some(env) = self.environments.get_mut(id) else {
            return;
        };
        let Some(variable) = env.variables.iter_mut().find(|v| v.value == value) else {
            return;
        };
        if variable.saving || !store::can_save(&sent) {
            return;
        }
        variable.saving = true;
        variable.vault_error = None;
        let label = format!("myhttp · variável {}", variable.key.read(cx).value());
        let to_store = sent.clone();
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let saved = cx
                .background_executor()
                .spawn(async move {
                    let keyring = store::shared_keyring().map_err(|error| store::SaveError {
                        message: error.to_string(),
                        session: false,
                    })?;
                    store::save_literal(&*keyring, &to_store, &label)
                })
                .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.env_vault_done(id, value, sent, saved, window, cx);
            });
        })
        .detach();
    }

    /// Guarda o valor da variável só nesta sessão, quando o cofre está bloqueado ou indisponível.
    /// Síncrono, como no bloco de autenticação: não há I/O para o campo mudar no meio.
    fn env_use_session(
        &mut self,
        id: usize,
        value: Entity<InputState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let sent = value.read(cx).value().to_string();
        let Some(env) = self.environments.get_mut(id) else {
            return;
        };
        let Some(variable) = env.variables.iter_mut().find(|v| v.value == value) else {
            return;
        };
        if variable.saving || !store::can_save(&sent) {
            return;
        }
        let saved = store::save_session(&sent);
        self.env_vault_done(id, value, sent, saved, window, cx);
    }

    /// Troca o valor pela referência, se a variável ainda tem o valor enviado; senão mantém o que está.
    fn env_vault_done(
        &mut self,
        id: usize,
        value: Entity<InputState>,
        sent: String,
        saved: Result<String, store::SaveError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = value.read(cx).value().to_string();
        let Some(env) = self.environments.get_mut(id) else {
            return;
        };
        // Sem a variável não há onde mostrar o aviso; o valor fica no cofre sem uso.
        let Some(variable) = env.variables.iter_mut().find(|v| v.value == value) else {
            return;
        };
        variable.saving = false;
        match store::replace_saved(&current, &sent, saved) {
            Ok(reference) => {
                variable.vault_error = None;
                value.update(cx, |input, cx| input.set_value(reference, window, cx));
            }
            Err(message) => variable.vault_error = Some(message),
        }
        cx.notify();
    }

    /// Mostra no editor o que um script gravou no ambiente. Troca o valor da linha ativa de mesmo
    /// nome, cria uma linha ou tira a linha. As outras linhas, com as edições pendentes, ficam.
    pub fn show_script_env(
        &mut self,
        id: usize,
        changes: &[store::EnvChange],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        for (name, value) in changes {
            let Some(env) = self.environments.get_mut(id) else {
                return;
            };
            let active = env.variables.iter().position(|variable| {
                variable.enabled && &*variable.key.read(cx).value() == name.as_str()
            });
            match (value, active) {
                (Some(value), Some(at)) => {
                    let variable = &mut env.variables[at];
                    variable.vault_error = None;
                    let input = variable.value.clone();
                    input.update(cx, |input, cx| input.set_value(value.clone(), window, cx));
                }
                (Some(value), None) => {
                    // Mesma regra de `apply_env_changes`: referência do cofre nasce secreta.
                    let secret = store::from_vault(value);
                    let row = Variable::new(name, value, secret, window, cx);
                    env.variables.push(row);
                }
                (None, Some(at)) => {
                    env.variables.remove(at);
                }
                (None, None) => {}
            }
        }
        cx.notify();
    }
}

/// Botão que guarda o valor da variável no cofre, ou o aviso de que ele já é do cofre.
fn vault_control(id: usize, variable: &Variable, cx: &Context<Workbench>) -> Div {
    let value = variable.value.read(cx).value();
    let column = div()
        .flex()
        .flex_col()
        .text_size(px(12.))
        .text_color(rgb(TEXT_MUTED));
    if store::from_session(&value) {
        column.child("só nesta sessão")
    } else if store::from_vault(&value) {
        column.child("do cofre")
    } else if store::can_save(&value) {
        let saving = variable.saving;
        let entity = variable.value.clone();
        column.child(
            action(("save-variable", variable.value.entity_id()))
                .px_1()
                .py(px(3.))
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
                        this.env_save_to_vault(id, entity.clone(), window, cx)
                    }))
                }),
        )
    } else {
        column
    }
}

fn popup_surface(width: f32) -> Div {
    div()
        .w(px(width))
        .rounded(px(8.))
        .overflow_hidden()
        .bg(rgb(BG_RAISED))
        .border_1()
        .border_color(rgb(BORDER_STRONG))
        .shadow(vec![BoxShadow {
            color: Hsla::from(rgb(POPOVER_SHADOW)).opacity(0.45),
            offset: point(px(0.), px(12.)),
            blur_radius: px(32.),
            spread_radius: px(0.),
            inset: false,
        }])
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::{pending_message, resolve};

    #[test]
    fn quotes_are_not_part_of_variable_names() {
        let text = r#"["{{", "}}"]"#;
        let resolution = resolve(text, &HashMap::new());
        assert_eq!(resolution.text, text);
        assert!(resolution.missing.is_empty(), "{:?}", resolution.missing);
        assert!(resolution.references.is_empty());
    }

    #[test]
    fn keeps_names_with_spaces_hyphens_dots_and_accents() {
        for name in ["nome do cliente", "x-api-key", "api.url", "usuário"] {
            let vars = HashMap::from([(name.into(), "ok".into())]);
            let resolution = resolve(&format!("{{{{ {name} }}}}"), &vars);
            assert_eq!(resolution.text, "ok", "{name}");
            assert!(resolution.missing.is_empty(), "{name}");
        }
    }

    #[test]
    fn aviso_de_script_de_antes_e_neutro_no_singular_e_no_plural() {
        assert_eq!(
            pending_message(&["{{agora}}".to_owned()]),
            "{{agora}} ainda não tem valor: o script pode defini-la."
        );
        assert_eq!(
            pending_message(&["{{a}}".to_owned(), "{{b}}".to_owned()]),
            "{{a}}, {{b}} ainda não têm valor: o script pode defini-las."
        );
    }
}
