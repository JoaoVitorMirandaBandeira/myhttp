//! Tela "Rede": proxy, certificados e cookies do workspace.

use std::sync::Arc;

use gpui_kit::{
    assets::IconName,
    component::{
        Icon,
        checkbox::Checkbox,
        input::{Input, InputEvent, InputState},
    },
    prelude::*,
    *,
};

use crate::{
    TabKey, Workbench, action,
    body::pick_file,
    dot,
    network::{Network, Settings},
    pairs::{fixed_cell, flexible_cell, header_cell, table, table_header, table_row},
    theme::*,
};

pub struct NetworkPanel {
    pub state: Arc<Network>,
    proxy: Entity<InputState>,
    no_proxy: Entity<InputState>,
    /// Caminhos escolhidos pelo seletor, na ordem de `CertificateFile::ALL`.
    files: [String; 3],
    /// Por que a última tentativa de salvar falhou.
    error: Option<String>,
    _subscriptions: [Subscription; 2],
}

#[derive(Clone, Copy)]
enum CertificateFile {
    Ca,
    Certificate,
    Key,
}

impl CertificateFile {
    const ALL: [Self; 3] = [Self::Ca, Self::Certificate, Self::Key];

    fn title(self) -> &'static str {
        match self {
            Self::Ca => "CA adicional",
            Self::Certificate => "Certificado do cliente",
            Self::Key => "Chave do cliente",
        }
    }
}

impl NetworkPanel {
    pub fn new(state: Arc<Network>, window: &mut Window, cx: &mut Context<Workbench>) -> Self {
        let settings = state.settings();
        let proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("http://host:porta (vazio: sem proxy)")
                .default_value(settings.proxy)
        });
        let no_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("localhost, .interno, 10.0.0.1")
                .default_value(settings.no_proxy)
        });
        let subscriptions = [&proxy, &no_proxy].map(|input| {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.network.error = None;
                    cx.notify();
                }
            })
        });
        Self {
            state,
            proxy,
            no_proxy,
            files: [settings.ca, settings.certificate, settings.key],
            error: None,
            _subscriptions: subscriptions,
        }
    }

    fn form(&self, cx: &App) -> Settings {
        let [ca, certificate, key] = self.files.clone();
        Settings {
            proxy: self.proxy.read(cx).value().to_string(),
            no_proxy: self.no_proxy.read(cx).value().to_string(),
            ca,
            certificate,
            key,
        }
        .trimmed()
    }
}

impl Workbench {
    pub fn network_dirty(&self, cx: &App) -> bool {
        self.network.form(cx) != self.network.state.settings()
    }

    pub fn save_network(&mut self, cx: &mut Context<Self>) {
        self.network.error = self.network.state.save(self.network.form(cx)).err();
        cx.notify();
    }

    fn choose_certificate(&mut self, file: CertificateFile, cx: &mut Context<Self>) {
        pick_file(cx, move |this, path, cx| {
            match path.into_os_string().into_string() {
                Ok(path) => {
                    this.network.files[file as usize] = path;
                    this.network.error = None;
                }
                Err(_) => {
                    this.network.error =
                        Some("O caminho do arquivo não é um texto UTF-8.".to_owned());
                }
            }
            cx.notify();
        });
    }

    pub fn network_list(&self, cx: &Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .child(
                action("open-network")
                    .accessibility_label("Abrir proxy, certificados e cookies")
                    .justify_start()
                    .gap(px(10.))
                    .px(px(10.))
                    .py_2()
                    .when(self.active == Some(TabKey::Network), |row| {
                        row.bg(rgb(BG_SELECTED))
                    })
                    .text_color(rgb(TEXT))
                    .child(dot(8., ACCENT))
                    .child(div().flex_1().min_w_0().child("Proxy e cookies"))
                    .on_click(
                        cx.listener(|this, _, _, cx| this.open_tab(TabKey::Network, cx)),
                    ),
            )
            .child(
                div()
                    .mt_3()
                    .mx(px(10.))
                    .text_size(px(12.))
                    .line_height(px(18.))
                    .text_color(rgb(TEXT_MUTED))
                    .child(
                        "Vale para todos os envios deste workspace no modo HTTP real. Fica só neste computador, fora do arquivo do workspace.",
                    ),
            )
    }

    pub fn network_editor(&self, cx: &Context<Self>) -> Stateful<Div> {
        let dirty = self.network_dirty(cx);
        let note = |text: &'static str| {
            div()
                .max_w(px(720.))
                .line_height(px(20.))
                .text_color(rgb(TEXT_MUTED))
                .child(text)
        };
        let heading = |text: &'static str| div().font_weight(FontWeight::SEMIBOLD).child(text);
        let mut errors: Vec<String> = self
            .network
            .error
            .clone()
            .into_iter()
            .chain(self.network.state.error())
            .collect();
        // Salvar com o arquivo bloqueado devolve o mesmo aviso que já está na tela.
        errors.dedup();
        div()
            .id("network-editor")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_6()
            .py_5()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(18.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Rede"),
                            )
                            .child(div().flex_1())
                            .child(
                                action("save-network")
                                    .accessibility_label(if dirty { "Salvar" } else { "Salvo" })
                                    .h(px(30.))
                                    .px(px(14.))
                                    .gap(px(6.))
                                    .flex_none()
                                    .border_1()
                                    .border_color(rgb(BORDER_STRONG))
                                    .text_color(rgb(if dirty { TEXT } else { TEXT_MUTED }))
                                    .child(Icon::new(IconName::Save).size(px(14.)))
                                    .child(if dirty { "Salvar" } else { "Salvo" })
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.save_network(cx)),
                                    ),
                            ),
                    )
                    .children(errors.into_iter().enumerate().map(|(index, error)| {
                        div()
                            .id(("network-error", index))
                            .role(Role::Status)
                            .aria_label(error.clone())
                            .px_3()
                            .py_2()
                            .rounded(px(8.))
                            .bg(rgb(DANGER_BANNER_BG))
                            .border_1()
                            .border_color(rgb(DANGER_BANNER_BORDER))
                            .text_color(rgb(DANGER_BANNER_TEXT))
                            .child(format!("Erro: {error}"))
                    }))
                    .child(heading("Proxy HTTP"))
                    .child(network_input("Endereço", &self.network.proxy))
                    .child(network_input("Sem proxy para", &self.network.no_proxy))
                    .child(note(
                        "Usuário e senha na URL são recusados. Variáveis como HTTP_PROXY não são lidas.",
                    ))
                    .child(heading("Certificados"))
                    .children(
                        CertificateFile::ALL
                            .into_iter()
                            .map(|file| self.certificate_row(file, cx)),
                    )
                    .child(note(
                        "Arquivos PEM ou DER, com a chave sem senha. Só os caminhos são guardados.",
                    ))
                    .child(self.cookie_section(cx)),
            )
    }

    fn certificate_row(&self, file: CertificateFile, cx: &Context<Self>) -> Div {
        let index = file as usize;
        let path = &self.network.files[index];
        let button = |id, label: &'static str| {
            action((id, index))
                .accessibility_label(format!("{label}: {}", file.title()))
                .h(px(28.))
                .px_3()
                .flex_none()
                .border_1()
                .border_color(rgb(BORDER_STRONG))
                .text_color(rgb(TEXT))
                .child(label)
        };
        div()
            .flex()
            .items_center()
            .gap_3()
            .max_w(px(720.))
            .child(div().w(px(170.)).flex_none().child(file.title()))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(MONO)
                    .text_color(rgb(if path.is_empty() {
                        TEXT_SUBTLE
                    } else {
                        TEXT_SECONDARY
                    }))
                    .child(if path.is_empty() {
                        "Nenhum".to_owned()
                    } else {
                        path.clone()
                    }),
            )
            .child(
                button("choose-certificate", "Escolher…")
                    .on_click(cx.listener(move |this, _, _, cx| this.choose_certificate(file, cx))),
            )
            .when(!path.is_empty(), |row| {
                row.child(button("clear-certificate", "Remover").on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.network.files[index].clear();
                        this.network.error = None;
                        cx.notify();
                    },
                )))
            })
    }

    /// As ações sobre cookies valem na hora, sem o botão de salvar.
    fn cookie_section(&self, cx: &Context<Self>) -> Div {
        let network = &self.network.state;
        let enabled = network.cookies_enabled();
        let cookies = network.cookies();
        let empty = cookies.is_empty();
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Cookies"))
                    .child(
                        Checkbox::new("cookies-enabled")
                            .accessibility_label("Usar cookies")
                            .checked(enabled)
                            .on_change(cx.listener(|this, checked, _, cx| {
                                this.network.state.set_cookies_enabled(*checked);
                                cx.notify();
                            })),
                    )
                    .child(div().child("Usar cookies"))
                    .child(div().flex_1())
                    .when(!empty, |line| {
                        line.child(
                            action("clear-cookies")
                                .h(px(28.))
                                .px_3()
                                .border_1()
                                .border_color(rgb(BORDER_STRONG))
                                .text_color(rgb(DANGER))
                                .child("Apagar todos")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.network.state.clear_cookies();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(rgb(TEXT_MUTED))
                    .child(if enabled {
                        "Cookies de sessão somem ao fechar o myhttp."
                    } else {
                        "Desativados: nada é enviado nem guardado; os cookies abaixo continuam aqui."
                    }),
            )
            .when(empty, |section| {
                section.child(
                    div()
                        .text_color(rgb(TEXT_MUTED))
                        .child("Nenhum cookie guardado."),
                )
            })
            .when(!empty, |section| {
                section.child(
                    table()
                        .child(
                            table_header()
                                .child(header_cell("Domínio", 1.))
                                .child(header_cell("Caminho", 0.7))
                                .child(header_cell("Nome", 1.))
                                .child(header_cell("Valor", 1.2))
                                .child(header_cell("Expira", 0.9))
                                .child(fixed_cell(40., true)),
                        )
                        .children(cookies.into_iter().enumerate().map(|(index, cookie)| {
                            let preview = network.cookie_preview(&cookie);
                            let expires = cookie.expires.map_or_else(
                                || "sessão".to_owned(),
                                |at| {
                                    chrono::DateTime::<chrono::Local>::from(at)
                                        .format("%d/%m/%Y %H:%M")
                                        .to_string()
                                },
                            );
                            let cell = |text: String, weight| {
                                flexible_cell(weight)
                                    .child(div().min_w_0().truncate().child(text))
                            };
                            table_row(("cookie", index), enabled)
                                .font_family(MONO)
                                .text_size(px(12.))
                                .child(cell(cookie.domain.clone(), 1.))
                                .child(cell(cookie.path.clone(), 0.7))
                                .child(cell(cookie.name.clone(), 1.))
                                .child(cell(preview, 1.2))
                                .child(cell(expires, 0.9))
                                .child(
                                    fixed_cell(40., true).child(
                                        action(("remove-cookie", index))
                                            .size(px(28.))
                                            .child("×")
                                            .accessibility_label(format!(
                                                "Apagar cookie {} de {}",
                                                cookie.name, cookie.domain
                                            ))
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.network.state.remove_cookie(&cookie);
                                                cx.notify();
                                            })),
                                    ),
                                )
                        })),
                )
            })
    }
}

fn network_input(label: &'static str, input: &Entity<InputState>) -> Div {
    div()
        .flex()
        .items_center()
        .gap_3()
        .max_w(px(720.))
        .child(div().w(px(170.)).flex_none().child(label))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .rounded_md()
                .border_1()
                .border_color(rgb(BORDER_STRONG))
                .bg(rgb(BG_FIELD))
                .px_2()
                .child(
                    Input::new(input)
                        .appearance(false)
                        .font_family(MONO)
                        .aria_label(label),
                ),
        )
}
