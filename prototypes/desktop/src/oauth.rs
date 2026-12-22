//! Tela de OAuth 2: configura, obtém, renova, cancela e esquece. Ocupa o lugar das abas.

use std::{
    collections::HashSet,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use gpui_kit::{
    component::{
        input::{InputEvent, InputState},
        select::{Select, SelectEvent},
    },
    prelude::*,
    *,
};
use myhttp_oauth::{CancellationToken, ClientAuth, OAuthError};
use myhttp_secrets::{SecretError, SecretRef, SecretValue};

use crate::{
    Choice, ChoiceState, RequestTab, Workbench, action,
    auth::labeled,
    choice, control,
    oauth_flow::{self, SecretChange},
    store::{FlowKind, Profile, shared_vault},
    theme::*,
};

const FLOWS: [(&str, FlowKind); 2] = [
    ("Authorization Code com PKCE", FlowKind::AuthorizationCode),
    ("Client Credentials", FlowKind::ClientCredentials),
];
const CLIENT_AUTHS: [(&str, ClientAuth); 2] = [
    ("Cabeçalho Basic", ClientAuth::Basic),
    ("Corpo do pedido", ClientAuth::Post),
];
const SIMULATION: &str = "O modo simulação não usa rede nem cofre para o OAuth. Troque para \"Modo: HTTP real\" na barra superior.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Operation {
    Save,
    RemoveSecret,
    Obtain,
    Renew,
    Forget,
}

#[derive(Default)]
pub struct OAuthPanel {
    pub visible: bool,
    form: Option<ProfileForm>,
    running: Option<Running>,
    /// Resultado da última ação; `true` é erro.
    message: Option<(bool, String)>,
    /// Redesenha quando o token vence.
    expiry: Option<Task<()>>,
    /// Configurações cujo token, recusado pelo cofre, está na memória desta execução.
    in_memory: HashSet<String>,
}

struct ProfileForm {
    /// Como está no arquivo, ou uma configuração nova.
    profile: Profile,
    saved: bool,
    flow: FlowKind,
    client_auth: ClientAuth,
    flow_select: ChoiceState,
    auth_select: ChoiceState,
    name: Entity<InputState>,
    authorization_url: Entity<InputState>,
    token_url: Entity<InputState>,
    client_id: Entity<InputState>,
    secret: Entity<InputState>,
    scope: Entity<InputState>,
    port: Entity<InputState>,
    path: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

struct Running {
    operation: Operation,
    cancel: CancellationToken,
    /// Endereço a abrir enquanto o retorno local espera.
    url: Option<String>,
    _task: Task<()>,
}

impl Drop for Running {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ProfileForm {
    fn new(
        profile: Profile,
        saved: bool,
        window: &mut Window,
        cx: &mut Context<Workbench>,
    ) -> Self {
        let mut input = |value: &str, placeholder: &'static str, masked: bool| {
            cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(value.to_owned())
                    .placeholder(placeholder)
                    .masked(masked)
            })
        };
        let name = input(&profile.name, "Nome", false);
        let authorization_url = input(&profile.authorization_url, "https://…/authorize", false);
        let token_url = input(&profile.token_url, "https://…/token", false);
        let client_id = input(&profile.client_id, "client_id", false);
        let secret = input(
            "",
            if profile.client_secret.is_some() {
                "guardado no cofre"
            } else {
                "vazio para cliente público"
            },
            true,
        );
        let scope = input(&profile.scope, "separados por espaço", false);
        let port = input(&profile.port.to_string(), "0", false);
        let path = input(&profile.path, "/callback", false);
        let index = |found: Option<usize>| found.unwrap_or_default();
        let flow_select = choice(
            &FLOWS.map(|(label, _)| label),
            index(FLOWS.iter().position(|(_, flow)| *flow == profile.flow)),
            window,
            cx,
        );
        let auth_select = choice(
            &CLIENT_AUTHS.map(|(label, _)| label),
            index(
                CLIENT_AUTHS
                    .iter()
                    .position(|(_, auth)| *auth == profile.client_auth),
            ),
            window,
            cx,
        );
        let mut subscriptions = vec![
            cx.subscribe(&flow_select, |this, _, event: &SelectEvent<Choice>, cx| {
                if let SelectEvent::Confirm(Some(chosen)) = event
                    && let Some(form) = &mut this.oauth.form
                    && let Some((_, flow)) = FLOWS.iter().find(|(label, _)| label == chosen)
                {
                    form.flow = *flow;
                    cx.notify();
                }
            }),
            cx.subscribe(&auth_select, |this, _, event: &SelectEvent<Choice>, cx| {
                if let SelectEvent::Confirm(Some(chosen)) = event
                    && let Some(form) = &mut this.oauth.form
                    && let Some((_, auth)) = CLIENT_AUTHS.iter().find(|(label, _)| label == chosen)
                {
                    form.client_auth = *auth;
                    cx.notify();
                }
            }),
        ];
        // O endereço de retorno mostrado muda junto.
        for state in [&port, &path] {
            subscriptions.push(cx.subscribe(state, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }));
        }
        Self {
            flow: profile.flow,
            client_auth: profile.client_auth,
            profile,
            saved,
            flow_select,
            auth_select,
            name,
            authorization_url,
            token_url,
            client_id,
            secret,
            scope,
            port,
            path,
            _subscriptions: subscriptions,
        }
    }

    /// O que está na tela. Cofre e tokens vêm de `commit`, a partir do que está salvo.
    fn draft(&self, cx: &App) -> Result<Profile, String> {
        let text = |state: &Entity<InputState>| state.read(cx).value().trim().to_owned();
        let name = text(&self.name);
        if name.is_empty() {
            return Err("Informe um nome para a configuração.".to_owned());
        }
        let port = text(&self.port);
        let port = if port.is_empty() {
            0
        } else {
            port.parse()
                .map_err(|_| "A porta vai de 0 a 65535.".to_owned())?
        };
        let path = text(&self.path);
        Ok(Profile {
            name,
            flow: self.flow,
            authorization_url: text(&self.authorization_url),
            token_url: text(&self.token_url),
            client_id: text(&self.client_id),
            client_auth: self.client_auth,
            scope: text(&self.scope),
            port,
            path: if path.is_empty() {
                "/callback".to_owned()
            } else {
                path
            },
            ..self.profile.clone()
        })
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs())
}

fn text_of(error: SecretError) -> String {
    error.to_string()
}

/// O que um botão pediu, como a tela estava no clique.
struct Order {
    operation: Operation,
    /// Como está no arquivo.
    previous: Option<Profile>,
    draft: Profile,
    secret: SecretChange,
    live: bool,
    cancel: CancellationToken,
}

/// Um pedido do começo ao fim: o cofre em segundo plano, a rede no runtime do OAuth e o
/// arquivo aqui. Devolve o que dizer na tela.
async fn run(
    view: &WeakEntity<Workbench>,
    cx: &mut AsyncWindowContext,
    order: Order,
) -> Result<String, String> {
    let Order {
        operation,
        previous,
        draft,
        secret,
        live,
        cancel,
    } = order;
    let closed = |_| "A janela foi fechada.".to_owned();
    if operation == Operation::Forget {
        let profile = previous.ok_or("Não há tokens para esquecer.")?;
        let cleared = cx
            .background_executor()
            .spawn(async move { oauth_flow::forget(&profile, &*shared_vault().map_err(text_of)?) })
            .await?;
        view.update(cx, |this, cx| this.oauth_persist(cleared, cx))
            .map_err(closed)??;
        return Ok("Tokens apagados do cofre. O provedor não foi avisado.".to_owned());
    }
    let profile = cx
        .background_executor()
        .spawn(async move {
            let vault = live.then(shared_vault).transpose().map_err(text_of)?;
            oauth_flow::commit(previous.as_ref(), draft, secret, vault.as_deref())
        })
        .await?;
    view.update_in(cx, |this, window, cx| {
        this.oauth_persist(profile.clone(), cx)?;
        if let Some(form) = &this.oauth.form {
            form.secret
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        Ok::<_, String>(())
    })
    .map_err(closed)??;
    match operation {
        Operation::Save => return Ok("Configuração salva.".to_owned()),
        Operation::RemoveSecret => return Ok("Segredo do cliente removido.".to_owned()),
        _ => {}
    }

    let opened = profile.clone();
    let session = cx
        .background_executor()
        .spawn(async move {
            let vault = shared_vault().map_err(text_of)?;
            oauth_flow::open(&opened, vault, oauth_flow::system_clock())
        })
        .await?;
    if cancel.is_cancelled() {
        return Err(OAuthError::Cancelled.to_string());
    }
    let runtime = oauth_flow::runtime()?;
    let interrupted = "A operação OAuth foi interrompida.";
    let browser = operation == Operation::Obtain && profile.flow == FlowKind::AuthorizationCode;
    let finished = if browser {
        let (session, pending) = runtime
            .spawn(oauth_flow::begin(
                session,
                profile.port,
                profile.path.clone(),
            ))
            .await
            .map_err(|_| interrupted)?
            .map_err(|error| error.to_string())?;
        let url = pending.authorization_url().to_string();
        let receiver = runtime.spawn(oauth_flow::finish(session, pending, cancel));
        view.update(cx, |this, cx| {
            if let Some(running) = &mut this.oauth.running
                && !running.cancel.is_cancelled()
            {
                running.url = Some(url);
                cx.notify();
            }
        })
        .map_err(closed)?;
        receiver.await
    } else {
        runtime.spawn(oauth_flow::renew(session, cancel)).await
    }
    .map_err(|_| interrupted)?;

    let profile = Profile {
        metadata: finished.metadata,
        ..profile
    };
    // Uma referência de sessão só vale se o valor ainda está na memória.
    let held = match profile.metadata.access_token.clone() {
        Some(reference @ SecretRef::Session { .. }) => {
            cx.background_executor()
                .spawn(async move {
                    shared_vault().is_ok_and(|vault| vault.resolve(&reference).is_ok())
                })
                .await
        }
        _ => false,
    };
    view.update(cx, |this, cx| {
        if held {
            this.oauth.in_memory.insert(profile.id.clone());
        }
        this.oauth_persist(profile, cx)
    })
    .map_err(closed)??;
    match finished.error {
        None => Ok("Token obtido e guardado.".to_owned()),
        Some(OAuthError::Cancelled) if !browser => Err(
            "Espera cancelada. Se o pedido já tinha sido enviado, o resultado dele foi guardado."
                .to_owned(),
        ),
        Some(error) => Err(error.to_string()),
    }
}

impl Workbench {
    /// Entrada da tela, na aba de autorização da requisição.
    pub fn oauth_entry(&self, cx: &Context<Self>) -> Div {
        div().flex().child(
            control("open-oauth", "OAuth 2…", false)
                .h(px(30.))
                .on_click(cx.listener(|this, _, window, cx| this.open_oauth(window, cx))),
        )
    }

    fn open_oauth(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.oauth.visible = true;
        if self.oauth.form.is_none() {
            let first = self.store.oauth_profiles().unwrap_or_default();
            self.oauth_edit(first.into_iter().next(), window, cx);
        }
        self.oauth_watch_expiry(cx);
        self.focus.focus(window, cx);
        cx.notify();
    }

    /// Mostra uma configuração salva, ou uma nova. Com uma operação em curso, não troca.
    fn oauth_edit(
        &mut self,
        profile: Option<Profile>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.oauth.running.is_some() {
            return;
        }
        let saved = profile.is_some();
        let profile = profile.unwrap_or_else(Profile::new);
        self.oauth.form = Some(ProfileForm::new(profile, saved, window, cx));
        self.oauth.message = None;
        self.oauth_watch_expiry(cx);
        cx.notify();
    }

    fn oauth_persist(&mut self, profile: Profile, cx: &mut Context<Self>) -> Result<(), String> {
        self.store.save_oauth_profile(&profile)?;
        if let Some(form) = &mut self.oauth.form
            && form.profile.id == profile.id
        {
            form.profile = profile;
            form.saved = true;
        }
        cx.notify();
        Ok(())
    }

    fn oauth_start(&mut self, operation: Operation, window: &mut Window, cx: &mut Context<Self>) {
        if self.oauth.running.is_some() {
            return;
        }
        let Some(form) = &self.oauth.form else {
            return;
        };
        let live = self.live_http;
        let network = matches!(
            operation,
            Operation::Obtain | Operation::Renew | Operation::Forget
        );
        let draft = if network && !live {
            Err(SIMULATION.to_owned())
        } else if operation == Operation::Forget {
            Ok(form.profile.clone())
        } else {
            form.draft(cx)
        };
        let draft = match draft {
            Ok(draft) => draft,
            Err(error) => {
                self.oauth.message = Some((true, error));
                cx.notify();
                return;
            }
        };
        let previous = form.saved.then(|| form.profile.clone());
        let typed = form.secret.read(cx).value();
        let secret = if operation == Operation::RemoveSecret {
            SecretChange::Remove
        } else if typed.is_empty() {
            SecretChange::Keep
        } else {
            SecretChange::Set(SecretValue::new(typed.to_string()))
        };
        let cancel = CancellationToken::new();
        let order = Order {
            operation,
            previous,
            draft,
            secret,
            live,
            cancel: cancel.clone(),
        };
        let task = cx.spawn_in(window, async move |view, cx| {
            let result = run(&view, cx, order).await;
            let _ = view.update(cx, |this, cx| {
                this.oauth.message = Some(match result {
                    Ok(text) => (false, text),
                    Err(text) => (true, text),
                });
                this.oauth.running = None;
                this.oauth_watch_expiry(cx);
                cx.notify();
            });
        });
        self.oauth.message = None;
        self.oauth.running = Some(Running {
            operation,
            cancel,
            url: None,
            _task: task,
        });
        cx.notify();
    }

    /// Fecha o retorno local; a tarefa segue só para guardar o que já tiver sido enviado.
    fn oauth_cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(running) = &mut self.oauth.running {
            running.cancel.cancel();
            running.url = None;
            cx.notify();
        }
    }

    fn oauth_watch_expiry(&mut self, cx: &mut Context<Self>) {
        let now = unix_now();
        self.oauth.expiry = self
            .oauth
            .form
            .as_ref()
            .and_then(|form| form.profile.metadata.expires_at)
            .filter(|at| *at > now)
            .map(|at| {
                cx.spawn(async move |view, cx| {
                    cx.background_executor()
                        // Uma validade absurda do provedor estouraria o relógio do timer.
                        .timer(Duration::from_secs((at - now).min(86_400)))
                        .await;
                    // Rearma: acima de um dia, o vencimento ainda não chegou.
                    let _ = view.update(cx, |this, cx| {
                        this.oauth_watch_expiry(cx);
                        cx.notify();
                    });
                })
            });
    }

    fn oauth_use(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(id), Some(form)) = (self.current_request(), &self.oauth.form) else {
            return;
        };
        let reference = form.profile.token_reference();
        let draft = &mut self.drafts[id];
        draft.auth.use_bearer(&reference, window, cx);
        draft.request_tab = RequestTab::Auth;
        self.oauth.visible = false;
        self.touch(id, cx);
    }

    pub fn oauth_screen(&self, cx: &Context<Self>) -> Stateful<Div> {
        let screen = div()
            .id("oauth-screen")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5();
        let Some(form) = &self.oauth.form else {
            return screen;
        };
        let busy = self.oauth.running.is_some();
        let profiles = self.store.oauth_profiles();
        let list = div()
            .flex()
            .flex_wrap()
            .gap_2()
            .children(
                profiles
                    .iter()
                    .flatten()
                    .enumerate()
                    .map(|(index, profile)| {
                        let selected = profile.id == form.profile.id;
                        let profile = profile.clone();
                        control(("oauth-profile", index), profile.name.clone(), false)
                            .h(px(30.))
                            .when(selected, |button| button.border_color(rgb(ACCENT)))
                            .disabled(busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.oauth_edit(Some(profile.clone()), window, cx);
                            }))
                    }),
            )
            .child(
                control("oauth-new", "+ Nova configuração", false)
                    .h(px(30.))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.oauth_edit(None, window, cx);
                    })),
            );
        let content = div()
            .flex()
            .flex_col()
            .gap_4()
            .max_w(px(760.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(18.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("OAuth 2"),
                    )
                    .child(
                        control("oauth-back", "Voltar (Esc)", false)
                            .h(px(30.))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.oauth.visible = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(list)
            .when_some(profiles.err(), |content, error| {
                content.child(div().text_color(rgb(DANGER)).child(error))
            })
            .child(self.oauth_fields(form, cx))
            .child(self.oauth_actions(form, cx))
            .child(self.oauth_status(form))
            .child(self.oauth_usage(form, cx));
        screen.child(content)
    }

    fn oauth_fields(&self, form: &ProfileForm, cx: &Context<Self>) -> Div {
        let code = form.flow == FlowKind::AuthorizationCode;
        let row = || div().flex().gap_4();
        let select = |label: &'static str, state: &ChoiceState| {
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(6.))
                .text_color(rgb(TEXT_MUTED))
                .child(label)
                .child(
                    Select::new(state)
                        .w_full()
                        .h(px(34.))
                        .accessibility_label(label)
                        .bg(rgb(BG_RAISED)),
                )
        };
        let port = form.port.read(cx).value();
        let port = match port.trim() {
            "" | "0" => "<porta livre>",
            port => port,
        };
        let redirect = format!(
            "Endereço de retorno a cadastrar no provedor: http://127.0.0.1:{port}{}",
            form.path.read(cx).value()
        );
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                row()
                    .child(labeled("Nome", &form.name))
                    .child(select("Fluxo", &form.flow_select)),
            )
            .when(code, |fields| {
                fields.child(row().child(labeled("URL de autorização", &form.authorization_url)))
            })
            .child(row().child(labeled("URL do token", &form.token_url)))
            .child(
                row()
                    .child(labeled("Client ID", &form.client_id))
                    .child(labeled("Segredo do cliente", &form.secret)),
            )
            .when(form.profile.client_secret.is_some(), |fields| {
                fields.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .text_size(px(12.))
                        .text_color(rgb(TEXT_MUTED))
                        .child("Há um segredo guardado. Deixe o campo vazio para mantê-lo.")
                        .child(
                            action("oauth-remove-secret")
                                .px_2()
                                .text_color(rgb(ACCENT_TEXT))
                                .child("Remover segredo")
                                .disabled(self.oauth.running.is_some())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.oauth_start(Operation::RemoveSecret, window, cx);
                                })),
                        ),
                )
            })
            .child(
                row()
                    .child(select("Envio do segredo", &form.auth_select))
                    .child(labeled("Escopos", &form.scope)),
            )
            .when(code, |fields| {
                fields
                    .child(
                        row()
                            .child(labeled("Porta de retorno (0 = livre)", &form.port))
                            .child(labeled("Caminho de retorno", &form.path)),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(rgb(TEXT_MUTED))
                            .child(redirect),
                    )
            })
    }

    fn oauth_actions(&self, form: &ProfileForm, cx: &Context<Self>) -> Div {
        let running = self.oauth.running.as_ref();
        let busy = running.is_some();
        let tokens = form.saved && form.profile.has_tokens();
        let forgettable = tokens || form.profile.metadata.last_failure.is_some();
        let button = |id, label, primary, enabled: bool, operation| {
            control(id, label, primary)
                .h(px(32.))
                .disabled(!enabled)
                .when(!enabled, |button| button.opacity(0.5))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.oauth_start(operation, window, cx);
                }))
        };
        let cancellable = running.is_some_and(|running| {
            matches!(running.operation, Operation::Obtain | Operation::Renew)
                && !running.cancel.is_cancelled()
        });
        let live = self.live_http;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(button(
                        "oauth-save",
                        "Salvar configuração",
                        false,
                        !busy,
                        Operation::Save,
                    ))
                    .child(button(
                        "oauth-obtain",
                        "Obter token",
                        true,
                        !busy && live,
                        Operation::Obtain,
                    ))
                    .child(button(
                        "oauth-renew",
                        "Renovar",
                        false,
                        !busy && live && tokens,
                        Operation::Renew,
                    ))
                    .child(
                        control("oauth-cancel", "Cancelar", false)
                            .h(px(32.))
                            .disabled(!cancellable)
                            .when(!cancellable, |button| button.opacity(0.5))
                            .on_click(cx.listener(|this, _, _, cx| this.oauth_cancel(cx))),
                    )
                    .child(button(
                        "oauth-forget",
                        "Esquecer tokens",
                        false,
                        !busy && live && form.saved && forgettable,
                        Operation::Forget,
                    )),
            )
            .when(!live, |actions| {
                actions.child(div().text_color(rgb(WARNING)).child(SIMULATION))
            })
            .when_some(
                running.and_then(|running| running.url.clone()),
                |actions, url| {
                    let copied = url.clone();
                    actions.child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                control("oauth-browser", "Abrir navegador", true)
                                    .h(px(32.))
                                    .on_click(move |_, _, cx| cx.open_url(&url)),
                            )
                            .child(
                                control("oauth-copy-url", "Copiar endereço", false)
                                    .h(px(32.))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copied.clone(),
                                        ));
                                    }),
                            ),
                    )
                },
            )
    }

    /// Estado, validade e resultado da última ação, sempre em texto.
    fn oauth_status(&self, form: &ProfileForm) -> Stateful<Div> {
        let lines = match &self.oauth.running {
            Some(running) if running.cancel.is_cancelled() => {
                vec!["Cancelando. Um pedido de renovação já enviado termina antes.".to_owned()]
            }
            Some(running) if running.url.is_some() => {
                vec!["Aguardando o retorno. Abra o navegador e conclua a autorização.".to_owned()]
            }
            Some(running) => vec![
                match running.operation {
                    Operation::Obtain => "Estado: pedindo o token…",
                    Operation::Renew => "Estado: renovando…",
                    Operation::Forget => "Apagando os tokens…",
                    Operation::Save | Operation::RemoveSecret => "Salvando…",
                }
                .to_owned(),
            ],
            None => oauth_flow::diagnosis(
                &form.profile.metadata,
                unix_now(),
                self.oauth.in_memory.contains(&form.profile.id),
            ),
        };
        let message = self.oauth.message.clone();
        let label = lines
            .iter()
            .cloned()
            .chain(message.iter().map(|(_, text)| text.clone()))
            .collect::<Vec<_>>()
            .join(" ");
        div()
            .id("oauth-status")
            .role(Role::Status)
            .aria_label(label)
            .flex()
            .flex_col()
            .gap_1()
            .children(lines.into_iter().map(|line| div().child(line)))
            .when_some(message, |status, (error, text)| {
                status.child(
                    div()
                        .text_color(rgb(if error { DANGER } else { SUCCESS }))
                        .child(text),
                )
            })
    }

    fn oauth_usage(&self, form: &ProfileForm, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .items_start()
            .gap_2()
            .when(form.saved, |usage| {
                usage
                    .child(div().text_color(rgb(TEXT_MUTED)).child(format!(
                        "As requisições usam o token como Bearer pela referência {}. O envio não \
                         renova sozinho.",
                        form.profile.token_reference()
                    )))
                    .when(self.current_request().is_some(), |usage| {
                        usage.child(
                            control("oauth-use", "Usar na requisição atual", false)
                                .h(px(30.))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.oauth_use(window, cx);
                                })),
                        )
                    })
            })
    }
}
