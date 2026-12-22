//! Referências ao cofre no envio, com as mesmas regras do comando `send` do motor.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Mutex, PoisonError},
};

use myhttp_core::{PrepareError, PreparedField, PreparedRequest, PreparedUpload, Workspace};
use myhttp_secrets::{
    Redactor, SECRET_REF_PREFIX, SecretError, SecretRef, SecretResolver, SecretValue,
};

use super::{
    preview::{EffectiveAuth, PREVIEW_ID, collect_credentials, send_error, sensitive_name},
    upload::{MultipartRow, validate_prepared_upload},
};
use crate::demo::SendError;

/// O que a tela mostra no lugar de um valor que vem do cofre.
pub const FROM_VAULT: &str = "•••• (do cofre)";

/// Valor usado pela simulação, que não lê o cofre. Cabe numa URL e num cabeçalho.
const SIMULATED: &str = "valor-do-cofre";

/// O texto cita uma referência, inteira ou no meio de outro texto.
pub fn from_vault(value: &str) -> bool {
    value.contains(SECRET_REF_PREFIX)
}

/// Um só para o envio e o OAuth: o que fica em memória com o cofre fechado vale para os
/// dois. Nunca é descartado, porque o cofre do Linux tem um runtime próprio.
pub fn shared_vault() -> Result<Arc<SecretResolver>, SecretError> {
    static VAULT: Mutex<Option<Arc<SecretResolver>>> = Mutex::new(None);
    let mut vault = VAULT.lock().unwrap_or_else(PoisonError::into_inner);
    let resolver = match &mut *vault {
        Some(resolver) => resolver,
        empty => empty.insert(Arc::new(SecretResolver::system()?)),
    };
    Ok(Arc::clone(resolver))
}

/// O cofre do sistema, aberto só na primeira referência. A leitura pode bloquear.
pub fn system_vault() -> impl FnMut(&SecretRef) -> Result<SecretValue, SecretError> {
    |reference| shared_vault()?.resolve(reference)
}

pub fn simulated_vault(_: &SecretRef) -> Result<SecretValue, SecretError> {
    Ok(SecretValue::new(SIMULATED))
}

/// A requisição da tela, ainda sem nenhuma referência lida. Pode ir para outra thread.
pub struct Outgoing {
    pub(super) workspace: Workspace,
    /// Regra em vigor e os textos dela, para coletar as credenciais.
    pub(super) auth: EffectiveAuth,
    pub(super) auth_name: String,
    pub(super) auth_value: String,
    /// Linhas do multipart na tela, para o erro citar a linha certa.
    pub(super) rows: Vec<MultipartRow>,
    /// Valor das variáveis sensíveis, sem os do cofre. Só para mascarar o que se mostra.
    pub(super) secrets: Vec<String>,
}

pub struct Prepared {
    pub request: PreparedRequest,
    pub upload: Option<PreparedUpload>,
    pub auth: EffectiveAuth,
    /// O que o painel de 401 e 403 mascara, inclusive tudo o que veio do cofre.
    pub credentials: Vec<String>,
    /// Valor das variáveis sensíveis, onde quer que apareçam. Só para mascarar o que se mostra.
    pub secrets: Vec<String>,
    /// Apaga de um texto os valores lidos do cofre.
    pub redactor: Redactor,
}

impl Outgoing {
    /// Prepara o envio pelo núcleo, pedindo a `vault` uma vez cada referência usada.
    pub fn prepare(
        &self,
        mut vault: impl FnMut(&SecretRef) -> Result<SecretValue, SecretError>,
    ) -> Result<Prepared, SendError> {
        let mut secrets = BTreeMap::new();
        let mut resolve = |value: &str| {
            let (scheme, reference) = match value.split_once(' ') {
                Some((scheme, rest))
                    if (scheme.eq_ignore_ascii_case("bearer")
                        || scheme.eq_ignore_ascii_case("basic"))
                        && SecretRef::is_reference(rest) =>
                {
                    (Some(scheme), rest)
                }
                _ if SecretRef::is_reference(value) => (None, value),
                _ if from_vault(value) => {
                    return Err(PrepareError::Secret(
                        "use a referência como valor completo ou em uma variável".into(),
                    ));
                }
                _ => return Ok(None),
            };
            let reference = SecretRef::parse(reference)
                .map_err(|_| PrepareError::Secret("referência inválida".into()))?;
            let secret: &SecretValue = match secrets.entry(reference) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => {
                    let resolved = vault(entry.key())
                        .map_err(|error| PrepareError::Secret(error.to_string()))?;
                    entry.insert(resolved)
                }
            };
            Ok(Some(match scheme {
                Some(scheme) => format!("{scheme} {}", secret.expose()),
                None => secret.expose().to_owned(),
            }))
        };
        let (mut request, upload) = self
            .workspace
            .prepare_upload_with_secrets(PREVIEW_ID, &mut resolve)
            .map_err(send_error)?;
        let mut credentials = collect_credentials(self, &mut request, &mut resolve);
        if let Some(PreparedUpload::Multipart(fields)) = &upload {
            for field in fields {
                if let PreparedField::Text { name, value } = field
                    && sensitive_name(name)
                    && !value.is_empty()
                {
                    credentials.push(value.clone());
                }
            }
        }
        // Um valor do cofre pode estar em qualquer campo, não só nos de nome sensível.
        let values = || secrets.values().map(|value| value.expose().to_owned());
        credentials.extend(values());
        let redactor = Redactor::new(values());
        if let Some(upload) = &upload {
            // O caminho do arquivo também pode citar o cofre.
            validate_prepared_upload(upload, &self.rows).map_err(|mut error| {
                error.detail = redactor.redact_text(&error.detail);
                error
            })?;
        }
        // O transporte não repassa os marcados a outra origem num redirecionamento.
        for (_, value) in &mut request.headers {
            let holds_secret = std::str::from_utf8(value.as_bytes())
                .is_ok_and(|text| redactor.redact_text(text) != text);
            if holds_secret {
                value.set_sensitive(true);
            }
        }
        Ok(Prepared {
            request,
            upload,
            auth: self.auth.clone(),
            credentials,
            secrets: self.secrets.clone(),
            redactor,
        })
    }
}
