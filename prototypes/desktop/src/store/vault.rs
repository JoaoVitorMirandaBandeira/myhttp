//! Referências ao cofre no envio, com as mesmas regras do comando `send` do motor.

use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::{Arc, Mutex, PoisonError},
};

use myhttp_core::{PrepareError, PreparedField, PreparedRequest, PreparedUpload, Workspace};
use myhttp_secrets::{
    LinuxKeyringStore, Redactor, SECRET_REF_PREFIX, SecretError, SecretRef, SecretResolver,
    SecretStore, SecretValue,
};

use super::{
    preview::{EffectiveAuth, PREVIEW_ID, collect_credentials, send_error, sensitive_name},
    upload::{MultipartRow, validate_prepared_upload},
};
use crate::demo::SendError;

/// O que a tela mostra no lugar de um valor que vem do cofre.
pub const FROM_VAULT: &str = "•••• (do cofre)";

/// Valor devolvido pelo cofre falso dos testes, que não lê o cofre do sistema.
#[cfg(test)]
const TEST_VAULT_VALUE: &str = "valor-do-cofre";

/// Aviso quando o campo muda enquanto o valor vai para o cofre. Não cita o valor.
pub const CHANGED_DURING_SAVE: &str = "O campo mudou durante a gravação. O valor foi guardado no cofre, mas não está em uso; o campo foi mantido.";

/// Envio com credencial de sessão que não está mais em memória. Ela vale só até o aplicativo fechar.
pub const SESSION_LOST: &str = "A credencial temporária não está mais em memória; ela vale só até o aplicativo fechar. Informe a credencial de novo.";

/// Falha ao guardar um valor. `session` marca cofre bloqueado ou indisponível, o único caso em
/// que a janela oferece guardar só nesta sessão. A mensagem já traz o que fazer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveError {
    pub message: String,
    pub session: bool,
}

/// O texto cita uma referência, inteira ou no meio de outro texto.
pub fn from_vault(value: &str) -> bool {
    value.contains(SECRET_REF_PREFIX)
}

/// Referência de credencial temporária, que só existe na sessão atual.
pub fn from_session(value: &str) -> bool {
    value.contains(&format!("{SECRET_REF_PREFIX}session/"))
}

/// Pode ir ao cofre: texto não vazio, que ainda não é referência e não tem `{{variável}}`.
/// Mesmo critério da migração, para o valor inteiro ir ou ficar no arquivo.
pub fn can_save(value: &str) -> bool {
    !value.is_empty() && !from_vault(value) && !has_variable(value)
}

/// Um `{{nome}}` com nome não vazio, sem chaves no meio. Testa cada posição, inclusive as
/// que se sobrepõem, como a migração: em `{{{x}}}` a variável começa na segunda chave.
fn has_variable(text: &str) -> bool {
    (0..text.len())
        .filter(|&start| text.as_bytes()[start..].starts_with(b"{{"))
        .any(|start| {
            let rest = &text[start + 2..];
            rest.find(['{', '}'])
                .is_some_and(|end| end > 0 && rest[end..].starts_with("}}"))
        })
}

/// O cofre do sistema só para gravar segredos novos. Separado do resolvedor, que não expõe o
/// armazenamento persistente e pode guardar na sessão quando o cofre falha.
pub fn shared_keyring() -> Result<Arc<LinuxKeyringStore>, SecretError> {
    static KEYRING: Mutex<Option<Arc<LinuxKeyringStore>>> = Mutex::new(None);
    let mut keyring = KEYRING.lock().unwrap_or_else(PoisonError::into_inner);
    let store = match &mut *keyring {
        Some(store) => store,
        empty => empty.insert(Arc::new(LinuxKeyringStore::new()?)),
    };
    Ok(Arc::clone(store))
}

/// Grava um valor literal no cofre dado e devolve a referência que o campo passa a mostrar.
/// Não usa a sessão: sem o cofre, o erro sai e nada fica guardado fora dele. O erro não cita o valor.
pub fn save_literal(
    store: &dyn SecretStore,
    value: &str,
    label: &str,
) -> Result<String, SaveError> {
    if value.is_empty() {
        return Err(SaveError {
            message: "Não há valor para guardar.".to_owned(),
            session: false,
        });
    }
    let id = format!("secret-{}", super::new_id());
    let reference = SecretRef::keyring(&id).map_err(|error| SaveError {
        message: error.to_string(),
        session: false,
    })?;
    store
        .set(&id, label, &SecretValue::new(value))
        .map_err(|error| SaveError {
            message: Redactor::new([value.to_owned()]).redact_text(&error.to_string()),
            session: matches!(
                error,
                SecretError::VaultLocked { .. } | SecretError::VaultUnavailable { .. }
            ),
        })?;
    Ok(reference.to_string())
}

/// Guarda o valor só em memória, no resolvedor que o envio usa, e devolve a referência `session/`.
/// Não toca o cofre. O valor não pode estar vazio: quem chama confere com `can_save`.
pub fn save_session_in(resolver: &SecretResolver, value: &str) -> Result<String, SaveError> {
    let id = format!("session-{}", super::new_id());
    let reference = SecretRef::session(&id).map_err(|error| SaveError {
        message: error.to_string(),
        session: false,
    })?;
    resolver.set_session_secret(&id, SecretValue::new(value));
    Ok(reference.to_string())
}

/// Versão da janela: usa o mesmo resolvedor do envio, o que deixa o valor visível a ele.
pub fn save_session(value: &str) -> Result<String, SaveError> {
    let resolver = shared_vault().map_err(|error| SaveError {
        message: error.to_string(),
        session: false,
    })?;
    save_session_in(&resolver, value)
}

/// Decide o que o campo recebe depois da gravação. A referência entra só se o campo ainda tem o
/// valor que foi mandado ao cofre; se mudou, o que o usuário digitou fica e a mensagem diz isso.
/// Uma falha do cofre segue como mensagem, sem tocar no campo.
pub fn replace_saved(
    current: &str,
    sent: &str,
    saved: Result<String, SaveError>,
) -> Result<String, SaveError> {
    let reference = saved?;
    if current == sent {
        Ok(reference)
    } else {
        Err(SaveError {
            message: CHANGED_DURING_SAVE.to_owned(),
            session: false,
        })
    }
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

#[cfg(test)]
pub fn test_vault(_: &SecretRef) -> Result<SecretValue, SecretError> {
    Ok(SecretValue::new(TEST_VAULT_VALUE))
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
    /// Credenciais do envio, inclusive tudo o que veio do cofre. O histórico e a tela Detalhes as mascaram.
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
                    let session = matches!(entry.key(), SecretRef::Session { .. });
                    let resolved = vault(entry.key()).map_err(|error| match error {
                        // Referência de sessão de antes de reabrir: a memória já não a tem.
                        SecretError::NotFound(_) if session => {
                            PrepareError::Secret(SESSION_LOST.into())
                        }
                        error => PrepareError::Secret(error.to_string()),
                    })?;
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
            credentials,
            secrets: self.secrets.clone(),
            redactor,
        })
    }

    /// Acrescenta valores que um script trouxe para o envio. A tela Detalhes os mascara, mesmo
    /// que a requisição já não os referencie pelo nome.
    pub fn with_secrets(mut self, values: Vec<String>) -> Self {
        self.secrets.extend(values);
        self
    }
}
