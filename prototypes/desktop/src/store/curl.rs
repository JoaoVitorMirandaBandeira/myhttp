//! Cópia como cURL do que está na tela. O comando e a máscara são de `myhttp_secrets`, que
//! não resolve variáveis nem lê o cofre; aqui se monta a requisição e se juntam os avisos.

use myhttp_core::AuthType;
use myhttp_secrets::copy_as_curl;

use super::{Edit, Screen, Store, auth_label};
use crate::body::BodyKind;

#[derive(Debug, PartialEq, Eq)]
pub struct Copied {
    pub command: String,
    /// O que o usuário precisa saber sobre o comando, sem nenhum valor.
    pub warnings: Vec<String>,
}

impl Store {
    /// O comando cURL da aba, mesmo que ela não esteja salva. O arquivo não muda.
    pub fn copy_curl(&self, edit: &Edit, screen: &Screen) -> Result<Copied, String> {
        let mut edit = edit.clone();
        let mut warnings = Vec::new();
        // Estes corpos só existem na janela: o comando sai sem eles.
        if matches!(
            edit.form.body_kind,
            BodyKind::FormData | BodyKind::Binary | BodyKind::GraphQl
        ) {
            warnings.push(format!(
                "O corpo {} ainda não é suportado e ficou fora do comando.",
                edit.form.body_kind.label()
            ));
            edit.form.body_kind = BodyKind::None;
        }
        let request = self.edited(&edit)?;
        let copied = copy_as_curl(&request).map_err(|error| error.to_string())?;
        warnings.extend(copied.notes);
        if copied.masked {
            warnings.push("As credenciais saíram como [REDACTED].".to_owned());
        }
        if copied.unverified_body {
            warnings.push(
                "O corpo foi copiado sem máscara, porque não pôde ser analisado. Confira se há \
                 credenciais antes de compartilhar."
                    .to_owned(),
            );
        }

        let scopes = self.scopes(
            edit.slot,
            edit.collection_id.as_deref(),
            edit.base.as_ref(),
            screen,
        );
        let scopes = match scopes {
            Ok(scopes) => scopes,
            Err(error) => {
                warnings.push(format!("As variáveis não foram conferidas. {error}"));
                // Sem as regras não se sabe se a herança tem credencial, então o aviso é genérico.
                if copied.inherited_auth {
                    warnings.push(
                        "A autenticação herdada, se houver, não faz parte do comando.".to_owned(),
                    );
                }
                return Ok(Copied {
                    command: copied.command,
                    warnings,
                });
            }
        };
        // A regra herdada não entra no comando, então as variáveis dela não são conferidas.
        let mut sent = request;
        if copied.inherited_auth {
            let rule = scopes.rule(AuthType::Inherit, Some(&sent));
            if !matches!(rule.kind, AuthType::None | AuthType::Inherit) {
                warnings.push(format!(
                    "A autenticação herdada ({}, {}) não faz parte do comando.",
                    auth_label(rule.kind),
                    rule.origin
                ));
            }
            sent.auth_type = AuthType::None;
        }
        warnings.extend(scopes.inspect(&sent).errors);
        Ok(Copied {
            command: copied.command,
            warnings,
        })
    }
}
