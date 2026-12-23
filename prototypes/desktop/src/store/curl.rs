//! Cópia como cURL do que está na tela, com o mesmo preparo do envio. O comando sai com as
//! variáveis resolvidas e os segredos reais; o cofre é lido fora da thread da interface.

use std::fmt;

use myhttp_core::{PreparedField, PreparedUpload};
use myhttp_secrets::{SecretError, SecretRef, SecretValue, copy_as_curl};

use super::{Edit, Screen, Store, has_scripts, vault::Outgoing};
use crate::{body::BodyKind, demo::SendError};

#[derive(Clone, PartialEq, Eq)]
pub struct Copied {
    pub command: String,
    /// O que ficou fora do comando ou mudou nele, sem nenhum valor.
    pub warnings: Vec<String>,
}

impl fmt::Debug for Copied {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        // O comando contém as credenciais reais.
        formatter
            .debug_struct("Copied")
            .field("warnings", &self.warnings)
            .finish_non_exhaustive()
    }
}

/// O que será preparado para a cópia, já com o corpo que não cabe no comando retirado.
pub struct CurlOutgoing {
    outgoing: Outgoing,
    warnings: Vec<String>,
}

fn error_text(error: SendError) -> String {
    if error.detail.is_empty() {
        error.title.to_owned()
    } else {
        format!("{}. {}", error.title, error.detail)
    }
}

impl Store {
    /// Monta a requisição da cópia sem ler o cofre, para preparar em segundo plano.
    pub fn curl_outgoing(&self, edit: &Edit, screen: &Screen) -> Result<CurlOutgoing, String> {
        let mut edit = edit.clone();
        let mut warnings = Vec::new();
        if has_scripts(&edit.form) {
            warnings.push(
                "Os scripts desta requisição não foram executados: o comando sai sem as mudanças que eles fariam."
                    .to_owned(),
            );
        }
        if matches!(edit.form.body_kind, BodyKind::Binary | BodyKind::GraphQl) {
            warnings.push(format!(
                "O corpo {} ainda não é suportado e ficou fora do comando.",
                edit.form.body_kind.label()
            ));
            edit.form.body_kind = BodyKind::None;
        }
        let outgoing = self.outgoing(&edit, screen).map_err(error_text)?;
        Ok(CurlOutgoing { outgoing, warnings })
    }

    /// Cópia síncrona para os testes que não exercitam o cofre real.
    #[cfg(test)]
    pub fn copy_curl(&self, edit: &Edit, screen: &Screen) -> Result<Copied, String> {
        self.curl_outgoing(edit, screen)?.copy(super::test_vault)
    }
}

/// Um arquivo do Multipart com caminho relativo sai assim no comando, e o terminal o resolve
/// pela própria pasta. Os caminhos já têm as variáveis resolvidas.
fn relative_upload_path(upload: Option<&PreparedUpload>) -> bool {
    let Some(PreparedUpload::Multipart(fields)) = upload else {
        return false;
    };
    fields
        .iter()
        .any(|field| matches!(field, PreparedField::File { path, .. } if path.is_relative()))
}

impl CurlOutgoing {
    /// Prepara como o envio, resolve o cofre pela função dada e gera o comando.
    pub fn copy(
        self,
        vault: impl FnMut(&SecretRef) -> Result<SecretValue, SecretError>,
    ) -> Result<Copied, String> {
        let prepared = self.outgoing.prepare(vault).map_err(error_text)?;
        let mut warnings = self.warnings;
        if matches!(&prepared.upload, Some(PreparedUpload::Multipart(fields)) if fields.is_empty())
        {
            warnings.push("O corpo Multipart sem campos ficou fora do comando.".into());
        }
        if relative_upload_path(prepared.upload.as_ref()) {
            warnings.push(
                "Caminho relativo: o cURL copiado o lê pela pasta do terminal, não pela do app."
                    .into(),
            );
        }
        let copied = copy_as_curl(&prepared.request, prepared.upload.as_ref())
            .map_err(|error| error.to_string())?;
        Ok(Copied {
            command: copied.command,
            warnings,
        })
    }
}
