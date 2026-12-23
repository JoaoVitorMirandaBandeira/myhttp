//! Colar um comando cURL no campo de URL e copiar a requisição como cURL. Na colagem, a
//! análise é do núcleo, que não executa nada nem lê arquivos; aqui se decide qual aba recebe
//! a requisição e o que aparece dos avisos.

use gpui_kit::{prelude::*, *};
use myhttp_core::{CurlError, CurlImport, Request, Upload, UploadField, import_curl};

use crate::{
    Draft, Workbench, action,
    response::ResponseState,
    store::{self, Form, Row, form_from_request, new_request, system_vault},
    theme::*,
};

/// `None` quando o texto não é um comando cURL e a colagem segue normal. Comentários antes
/// do comando são pulados, como no importador, e `/usr/bin/curl` também vale.
fn read(text: &str) -> Option<Result<CurlImport, CurlError>> {
    let mut command = text.trim_start();
    while let Some(comment) = command.strip_prefix('#') {
        command = comment
            .split_once('\n')
            .map_or("", |(_, rest)| rest)
            .trim_start();
    }
    let (program, rest) = command.split_once(char::is_whitespace)?;
    // Uma URL que termina em `/curl` não é o programa: ela tem `://` ou fica sem argumentos.
    let is_curl = program == "curl"
        || (program.ends_with("/curl") && !program.contains("://") && !rest.trim().is_empty());
    is_curl.then(|| {
        import_curl(text).map(|mut imported| {
            warn_line_breaks(&mut imported);
            imported
        })
    })
}

/// A tabela Multipart tem um campo de uma linha por valor: a quebra de um valor importado se perde.
fn warn_line_breaks(imported: &mut CurlImport) {
    let Some(Upload::Multipart { fields }) = &imported.request.upload else {
        return;
    };
    let broken = fields.iter().any(
        |field| matches!(field, UploadField::Text { value, .. } if value.contains(['\r', '\n'])),
    );
    if broken {
        imported.warnings.push(
            "Um campo Multipart tinha quebra de linha no valor; ela foi perdida, porque a tabela usa um campo de uma linha."
                .into(),
        );
    }
}

/// O formulário não tem nada além do que uma requisição nova já traz. O nome não conta,
/// porque é mantido.
fn is_blank(form: &Form) -> bool {
    let start = form_from_request(&new_request());
    let empty = |rows: &[Row]| {
        rows.iter()
            .all(|row| row.key.is_empty() && row.value.is_empty() && row.description.is_empty())
    };
    form.method == start.method
        && (form.url.is_empty() || form.url == start.url)
        && empty(&form.params)
        && empty(&form.headers)
        && empty(&form.urlencoded)
        && form.body_kind == start.body_kind
        && form.raw.is_empty()
        && form.auth == start.auth
        && form.token == start.token
        && form.auth_name.is_empty()
        && form.auth_value.is_empty()
        && store::is_blank_script(&form.script_before)
        && store::is_blank_script(&form.script_after)
}

/// Os scripts são os da tela, não os da base: o comando não os traz, e um texto só de espaços
/// que está na tela não pode sumir ao colar.
fn keep_screen_scripts(mut request: Request, screen: &Form) -> Request {
    request.script_before.clone_from(&screen.script_before);
    request.script_after.clone_from(&screen.script_after);
    request
}

/// O que o comando traz, sobre a identidade da requisição que o recebe. Um nome escolhido
/// pelo usuário fica.
fn fill(current: Request, name: &str, imported: Request) -> Request {
    Request {
        id: current.id,
        name: if name.trim().is_empty() || name == new_request().name {
            imported.name
        } else {
            name.to_owned()
        },
        folder: current.folder,
        variables: current.variables,
        extra: current.extra,
        ..imported
    }
}

impl Workbench {
    /// Devolve `true` quando a colagem foi um comando cURL, importado ou recusado. O texto
    /// dele não chega ao campo.
    pub fn paste_curl(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(result) = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .and_then(|text| read(&text))
        else {
            return false;
        };
        match result {
            Ok(imported) => {
                self.drafts[id].curl_notice.clear();
                self.receive_curl(id, imported, window, cx);
            }
            Err(error) => {
                self.drafts[id].curl_notice = vec![format!("Comando cURL não importado. {error}")];
                cx.notify();
            }
        }
        true
    }

    /// O formulário na tela, se a aba pode receber o comando sem apagar nada.
    fn blank_form(&self, id: usize, cx: &App) -> Option<Form> {
        let draft = &self.drafts[id];
        if !matches!(draft.response, ResponseState::Idle)
            || draft.editing_custom_method
            || draft.body.has_hidden_content(cx)
        {
            return None;
        }
        // Uma requisição salva e esvaziada só na tela ainda tem conteúdo no arquivo.
        if let Some((collection, request)) = draft.slot {
            let saved = &self.store.workspace().collections[collection].requests[request];
            if !is_blank(&form_from_request(saved)) {
                return None;
            }
        }
        let form = draft.form(cx).ok()?;
        is_blank(&form).then_some(form)
    }

    /// Preenche a aba, ou uma nova se ela já tiver conteúdo. Nada é enviado nem salvo.
    fn receive_curl(
        &mut self,
        id: usize,
        imported: CurlImport,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (target, slot, request) = match self.blank_form(id, cx) {
            Some(screen) => {
                let draft = &self.drafts[id];
                let current = draft
                    .base
                    .clone()
                    .or_else(|| {
                        let (collection, request) = draft.slot?;
                        let collection = &self.store.workspace().collections[collection];
                        Some(collection.requests[request].clone())
                    })
                    .unwrap_or_else(|| Request {
                        id: draft.request_id.clone(),
                        ..new_request()
                    });
                let filled = fill(current, &screen.name, imported.request);
                (id, draft.slot, keep_screen_scripts(filled, &screen))
            }
            None => {
                let current = Request {
                    id: store::new_id(),
                    ..new_request()
                };
                let name = current.name.clone();
                let request = fill(current, &name, imported.request);
                (self.drafts.len(), None, request)
            }
        };

        let mut draft = Draft::new(target, slot, &request, window, cx);
        draft.request_id.clone_from(&request.id);
        // O formulário é comparado com o que foi importado, e não com uma requisição nova.
        draft.base = Some(request);
        draft.curl_notice = imported.warnings;
        match self.drafts.get_mut(target) {
            Some(old) => {
                draft.draft_id.clone_from(&old.draft_id);
                draft.request_id.clone_from(&old.request_id);
                draft.collection_id.clone_from(&old.collection_id);
                draft.request_tab = old.request_tab;
                *old = draft;
            }
            None => self.drafts.push(draft),
        }
        self.select(target, cx);
        self.touch(target, cx);
        let url = self.drafts[target].url.clone();
        window.on_next_frame(move |window, cx| {
            url.read(cx).focus_handle(cx).focus(window, cx);
        });
    }

    /// Copia a requisição preparada como cURL, com as credenciais reais. A leitura do cofre
    /// acontece em segundo plano, como no envio.
    pub fn copy_curl(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        // Sem isto, um aviso anterior continuaria na tela se esta cópia não acontecer.
        self.drafts[id].curl_notice.clear();
        // Como no envio: um verbo digitado vale, e um inválido impede a cópia.
        self.confirm_custom_method(id, window, cx);
        if self.drafts[id].editing_custom_method {
            return;
        }
        let screen = self.screen(cx);
        let edit = self
            .scope_batch_error(cx)
            .map_or_else(|| self.drafts[id].edit(cx), Err);
        let outgoing = match edit.and_then(|edit| self.store.curl_outgoing(&edit, &screen)) {
            Ok(outgoing) => outgoing,
            Err(error) => {
                self.drafts[id].curl_notice = vec![format!("Comando cURL não copiado. {error}")];
                cx.notify();
                return;
            }
        };
        cx.spawn(async move |view, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { outgoing.copy(system_vault()) })
                .await;
            let _ = view.update(cx, |this, cx| {
                match result {
                    Ok(copied) => {
                        cx.write_to_clipboard(ClipboardItem::new_string(copied.command));
                        this.drafts[id].curl_notice = copied.warnings;
                    }
                    Err(error) => {
                        this.drafts[id].curl_notice =
                            vec![format!("Comando cURL não copiado. {error}")];
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Avisos e erro da última colagem ou cópia de cURL nesta aba, até serem dispensados.
    pub fn curl_notice(&self, id: usize, cx: &Context<Self>) -> Option<Stateful<Div>> {
        let lines = self.drafts[id].curl_notice.clone();
        if lines.is_empty() {
            return None;
        }
        Some(
            div()
                .id("curl-notice")
                .role(Role::Status)
                .aria_label(lines.join(" "))
                .flex()
                .items_start()
                .gap_3()
                .mx_5()
                .mb(px(10.))
                .text_size(px(12.))
                .text_color(rgb(WARNING))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .children(lines.into_iter().map(|line| div().child(line))),
                )
                .child(
                    action("dismiss-curl-notice")
                        .flex_none()
                        .px_2()
                        .child("×")
                        .accessibility_label("Dispensar avisos do cURL")
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.drafts[id].curl_notice.clear();
                            cx.notify();
                        })),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use myhttp_core::{AuthType, BodyType, CurlError, Request, Upload, UploadField};

    use super::{fill, is_blank, keep_screen_scripts, read};
    use crate::body::BodyKind;
    use crate::store::{Form, MultipartRow, Row, apply_form, form_from_request, new_request};

    fn import(command: &str) -> (Request, Vec<String>) {
        let imported = read(command).expect(command).expect(command);
        (imported.request, imported.warnings)
    }

    #[test]
    fn only_a_curl_command_is_taken_from_the_paste() {
        for command in [
            "curl https://exemplo.test",
            "  curl\t-I https://exemplo.test",
            "\ncurl \\\n  https://exemplo.test",
        ] {
            assert!(read(command).is_some(), "{command:?}");
        }
        for text in [
            "",
            "curl",
            "curly https://exemplo.test",
            "curl.exemplo.test/caminho",
            "https://curl.se",
            "$ curl https://exemplo.test",
        ] {
            assert!(read(text).is_none(), "{text:?}");
        }
    }

    #[test]
    fn a_path_or_a_comment_before_the_command_is_taken_from_the_paste() {
        for command in [
            "/usr/bin/curl https://exemplo.test",
            "# o comando d'água\n\ncurl https://exemplo.test",
            "# só um comentário\n\n  /usr/bin/curl -I https://exemplo.test",
        ] {
            let (request, _) = import(command);
            assert_eq!(request.url, "https://exemplo.test", "{command:?}");
        }
        for text in [
            "https://exemplo.test/curl\n",
            "{{base}}/curl\n",
            "# só comentário",
            "# nota\nhttps://exemplo.test",
            "/usr/bin/curly https://exemplo.test",
        ] {
            assert!(read(text).is_none(), "{text:?}");
        }
    }

    #[test]
    fn method_url_headers_and_data_keep_quotes_and_escapes() {
        let (request, warnings) = import(concat!(
            "curl -X PUT 'https://exemplo.test/a?b=1&c=2' \\\n",
            "  -H 'X-Nome: O'\\''Neil' \\\n",
            "  --header \"X-Frase: diz \\\"oi\\\" por \\$5\" \\\n",
            "  -H \"Content-Type: application/json\" \\\n",
            "  --data-raw $'{\"linha\":\"a\\nb\"}'",
        ));
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(request.method, "PUT");
        assert_eq!(request.url, "https://exemplo.test/a?b=1&c=2");
        assert_eq!(request.body_type, BodyType::Json);
        assert_eq!(request.body, "{\"linha\":\"a\nb\"}");
        let form = form_from_request(&request);
        let headers: Vec<_> = form
            .headers
            .iter()
            .map(|row| (row.key.as_str(), row.value.as_str()))
            .collect();
        assert_eq!(
            headers,
            [("X-Nome", "O'Neil"), ("X-Frase", "diz \"oi\" por $5")]
        );

        let (request, _) = import("curl -u ana:'s 3' -d a=1 -d b=2 https://exemplo.test");
        assert_eq!(request.method, "POST");
        assert_eq!(request.auth_type, AuthType::Basic);
        assert_eq!(request.auth_name, "ana");
        assert_eq!(request.auth_value, "s 3");
        assert_eq!(request.body_type, BodyType::Form);
        assert_eq!(request.body, "a=1\nb=2");
    }

    #[test]
    fn unknown_flags_are_listed_and_nothing_is_run_or_read() {
        let (request, warnings) =
            import("curl --inventada --outra=valor -d @/etc/hostname https://exemplo.test");
        assert!(request.body.is_empty(), "o arquivo não pode ser lido");
        for flag in ["--inventada", "--outra", "-d"] {
            assert!(
                warnings.iter().any(|warning| warning.contains(flag)),
                "{flag}: {warnings:?}"
            );
        }
        assert!(matches!(
            read("curl https://exemplo.test -H \"X: $(cat segredo)\""),
            Some(Err(CurlError::Shell(_)))
        ));
        assert!(matches!(
            read("curl https://exemplo.test; rm -rf ."),
            Some(Err(CurlError::Shell(_)))
        ));
    }

    /// A aba mostra o importado e o gravaria de volta sem mudar nada.
    #[test]
    fn the_tab_keeps_what_was_imported() {
        for command in [
            "curl 'https://exemplo.test/a?b=%20#c'",
            "curl https://exemplo.test --url-query 'q={{termo}}' --url-query 'r=a b&c'",
            "curl https://exemplo.test -H 'Authorization: Bearer abc' -H 'X-Vazio;'",
            "curl -u ana:senha https://exemplo.test",
            "curl --json '{\"a\":1}' https://exemplo.test",
            "curl -d 'a=1&b=x+y' https://exemplo.test",
            "curl -F tag=um -F 'doc=@{{pasta}}/a;filename=b;type=text/plain' https://exemplo.test",
            "curl --data-raw 'texto\r\nsolto' -H 'Content-Type: text/xml' https://exemplo.test",
            "curl -X PROPFIND https://exemplo.test",
            "curl -I https://exemplo.test",
        ] {
            let (imported, _) = import(command);
            let request = fill(new_request(), &new_request().name, imported);
            let saved = apply_form(&request, &form_from_request(&request));
            assert_eq!(saved.as_ref(), Ok(&request), "{command}");
        }
    }

    #[test]
    fn multipart_preenche_a_aba_e_impede_sobrescrita_mesmo_com_metodo_e_url_iniciais() {
        let (request, warnings) =
            import("curl -X GET '{{baseUrl}}/' -F tag=um -F 'tag=@a;filename=b;type=text/plain'");
        // O caminho `a` é relativo; o aviso existe, mas o campo fica.
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("relativo"));
        let form = form_from_request(&request);
        assert_eq!(form.body_kind, BodyKind::FormData);
        assert_eq!(
            form.multipart,
            [
                MultipartRow::text("tag", "um"),
                MultipartRow::file("tag", "a", "b", "text/plain"),
            ]
        );
        assert!(!is_blank(&form));
        assert_eq!(
            apply_form(&new_request(), &form).unwrap().upload,
            request.upload
        );
    }

    #[test]
    fn uma_quebra_de_linha_em_campo_multipart_gera_aviso_sem_expor_o_valor() {
        let (request, warnings) =
            import("curl https://exemplo.test --form-string 'linhas=um\ndois' -F tag=x");
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("quebra de linha"));
        assert!(!warnings[0].contains("dois"));
        // O valor chega à requisição importada; a tabela, que tem uma linha, é que o perde.
        assert_eq!(
            request.upload,
            Some(Upload::Multipart {
                fields: vec![
                    UploadField::Text {
                        name: "linhas".into(),
                        value: "um\ndois".into()
                    },
                    UploadField::Text {
                        name: "tag".into(),
                        value: "x".into()
                    },
                ]
            })
        );
        let (_, warnings) = import("curl https://exemplo.test -F tag=x");
        assert!(warnings.is_empty(), "{warnings:?}");
    }

    #[test]
    fn filling_keeps_the_identity_and_the_chosen_name() {
        let mut current = new_request();
        current.id = "atual".to_owned();
        current.folder = "Pasta".to_owned();
        current
            .variables
            .insert("host".to_owned(), "exemplo.test".to_owned());
        let (imported, _) = import("curl https://exemplo.test");

        let request = fill(current.clone(), &current.name, imported.clone());
        assert_eq!(request.id, "atual");
        assert_eq!(request.folder, "Pasta");
        assert_eq!(request.variables, current.variables);
        assert_eq!(request.name, imported.name);
        assert_eq!(request.url, "https://exemplo.test");

        let blank = fill(current.clone(), "  ", imported.clone());
        assert_eq!(blank.name, imported.name);
        assert_eq!(fill(current, "Meu nome", imported).name, "Meu nome");
    }

    #[test]
    fn the_tab_shows_the_query_and_the_credential() {
        let (request, _) = import(
            "curl -u ana:senha https://exemplo.test --url-query 'q={{termo}}' --url-query 'r=a b&c'",
        );
        let form = form_from_request(&request);
        assert_eq!(form.url, "https://exemplo.test?q={{termo}}&r=a%20b%26c");
        assert_eq!(form.auth, AuthType::Basic);
        assert_eq!(form.auth_name, "ana");
        assert_eq!(form.auth_value, "senha");
    }

    #[test]
    fn script_so_com_espacos_nao_conta_como_conteudo_e_nao_some_ao_colar() {
        let start = form_from_request(&new_request());
        let blank = Form {
            script_before: " \n\t".to_owned(),
            script_after: "\n".to_owned(),
            ..start.clone()
        };
        assert!(is_blank(&blank));

        // Colar um cURL mantém os scripts da tela, e não os da base, que podem estar antigos.
        let mut screen = start.clone();
        screen.script_before = " \n\t".to_owned();
        let mut current = new_request();
        current.script_before = "// antigo".to_owned();
        let filled = keep_screen_scripts(fill(current, "", new_request()), &screen);
        assert_eq!(filled.script_before, " \n\t");
        assert_eq!(filled.script_after, "");
    }

    #[test]
    fn a_tab_with_any_content_is_not_overwritten() {
        let start = form_from_request(&new_request());
        assert!(is_blank(&start));
        assert!(is_blank(&Form {
            name: "Meu nome".to_owned(),
            url: String::new(),
            headers: vec![Row::default()],
            ..start.clone()
        }));
        let row = Row {
            key: "a".to_owned(),
            ..Row::default()
        };
        let note = Row {
            description: "nota".to_owned(),
            ..Row::default()
        };
        let changes: [fn(&mut Form, &Row); 10] = [
            |form, _| form.method = "POST".to_owned(),
            |form, _| form.url = "https://exemplo.test".to_owned(),
            |form, row| form.headers = vec![row.clone()],
            |form, row| form.params = vec![row.clone()],
            |form, _| form.raw = "{}".to_owned(),
            |form, _| form.auth = AuthType::Bearer,
            |form, _| form.token = "abc".to_owned(),
            |form, _| form.auth_value = "abc".to_owned(),
            // Um script sozinho também é conteúdo: a aba não pode ser sobrescrita por um cURL.
            |form, _| form.script_before = "// antes".to_owned(),
            |form, _| form.script_after = "// depois".to_owned(),
        ];
        for (index, change) in changes.into_iter().enumerate() {
            for row in [&row, &note] {
                let mut form = start.clone();
                change(&mut form, row);
                assert!(!is_blank(&form), "mudança {index}");
            }
        }
    }
}
