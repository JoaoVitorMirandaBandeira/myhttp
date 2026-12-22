//! Operações de OAuth 2 sem interface. As de cofre bloqueiam e rodam em segundo plano; as
//! de rede precisam de Tokio e rodam em [`runtime`].

use std::{
    sync::{Arc, OnceLock},
    time::SystemTime,
};

use myhttp_oauth::{
    CallbackOptions, CancellationToken, Clock, OAuthError, OAuthSession, PendingAuthorization,
    TokenMetadata, TokenState,
};
use myhttp_secrets::{SecretRef, SecretResolver, SecretValue, StoredIn};
use myhttp_transport::{HttpRuntime, TransportOptions};

use crate::store::{FlowKind, Profile};

/// Nunca é descartado: uma renovação cuja espera foi cancelada segue nele até o fim.
pub fn runtime() -> Result<&'static HttpRuntime, String> {
    static RUNTIME: OnceLock<Result<HttpRuntime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| HttpRuntime::new().map_err(|error| error.to_string()))
        .as_ref()
        .map_err(Clone::clone)
}

/// O que fazer com o segredo do cliente ao salvar.
pub enum SecretChange {
    Keep,
    Set(SecretValue),
    Remove,
}

/// Valida a configuração e grava no cofre o que mudou. Devolve o que vai para o arquivo.
///
/// Sem `vault` (modo simulação), só passa o que não mexe em segredo nem em token.
pub fn commit(
    previous: Option<&Profile>,
    mut profile: Profile,
    secret: SecretChange,
    vault: Option<&SecretResolver>,
) -> Result<Profile, String> {
    profile.client_secret = previous.and_then(|previous| previous.client_secret.clone());
    profile.metadata =
        previous.map_or_else(TokenMetadata::default, |previous| previous.metadata.clone());
    let has_secret = match secret {
        SecretChange::Keep => profile.client_secret.is_some(),
        SecretChange::Set(_) => true,
        SecretChange::Remove => false,
    };
    // A validação não olha o valor do segredo.
    profile
        .config(has_secret.then(|| SecretValue::new("-")))?
        .validate()
        .map_err(|error| error.to_string())?;
    // Só o Authorization Code usa o retorno local.
    if profile.flow == FlowKind::AuthorizationCode {
        CallbackOptions {
            path: profile.path.clone(),
            ..CallbackOptions::default()
        }
        .validate()
        .map_err(|error| error.to_string())?;
    }
    let vault = || {
        vault.ok_or_else(|| {
            "O modo simulação não usa o cofre. Troque para \"Modo: HTTP real\".".to_owned()
        })
    };
    // Os tokens saem antes de o segredo novo entrar, para não ir ao provedor antigo. Um token
    // pode estar no cofre sem referência no arquivo, então o cofre é consultado mesmo sem
    // tokens listados. Na simulação ele não é acessível: um órfão, se houver, fica lá.
    if let Some(previous) = previous.filter(|previous| !previous.same_provider(&profile)) {
        if previous.has_tokens() || vault().is_ok() {
            forget(previous, vault()?)?;
        }
        profile.metadata = TokenMetadata::default();
    }
    match secret {
        SecretChange::Keep => {}
        SecretChange::Set(value) => {
            let item = format!("{}.client", profile.id);
            let label = format!("myhttp OAuth 2 ({item})");
            let vault = vault()?;
            let (reference, stored) = vault
                .store_or_session(&item, &label, value.clone())
                .map_err(|error| error.to_string())?;
            // Uma cópia antiga em memória voltaria a valer com o cofre bloqueado.
            if stored == StoredIn::Keyring
                && SecretRef::session(item.as_str()).is_ok_and(|copy| vault.resolve(&copy).is_ok())
            {
                vault.set_session_secret(&item, value);
            }
            profile.client_secret = Some(reference);
        }
        SecretChange::Remove => {
            if let Some(reference) = profile.client_secret.take() {
                vault()?
                    .delete(&reference)
                    .map_err(|error| error.to_string())?;
            }
        }
    }
    Ok(profile)
}

/// Apaga o token de acesso e o de renovação. Se o cofre falhar, a configuração devolvida não
/// existe e os metadados continuam valendo.
pub fn forget(profile: &Profile, vault: &SecretResolver) -> Result<Profile, String> {
    let metadata = &profile.metadata;
    let known = [&metadata.access_token, &metadata.refresh_token];
    // Sem a referência de um deles, segue-se o lugar em que o outro está. Sem nenhuma, a
    // sessão vale: um cofre indisponível não impede a troca de provedor.
    let session_only = known
        .iter()
        .copied()
        .flatten()
        .all(|reference| matches!(reference, SecretRef::Session { .. }));
    for (suffix, reference) in ["access", "refresh"].into_iter().zip(known) {
        let item = format!("{}.{suffix}", profile.id);
        let reference = match reference {
            Some(reference) => Ok(reference.clone()),
            None if session_only => SecretRef::session(item),
            None => SecretRef::keyring(item),
        };
        reference
            .and_then(|reference| vault.delete(&reference))
            .map_err(|error| format!("Os tokens não foram apagados. {error}"))?;
    }
    Ok(Profile {
        metadata: TokenMetadata::default(),
        ..profile.clone()
    })
}

pub fn system_clock() -> Clock {
    Arc::new(SystemTime::now)
}

/// Lê o segredo do cliente e monta a sessão. Bloqueia.
pub fn open(
    profile: &Profile,
    vault: Arc<SecretResolver>,
    clock: Clock,
) -> Result<OAuthSession, String> {
    let secret = profile
        .client_secret
        .as_ref()
        .map(|reference| vault.resolve(reference))
        .transpose()
        .map_err(|error| format!("Segredo do cliente indisponível. Informe-o de novo. {error}"))?;
    OAuthSession::new(
        profile.config(secret)?,
        &profile.id,
        vault,
        TransportOptions::default(),
        profile.metadata.clone(),
        clock,
    )
    .map_err(|error| error.to_string())
}

/// Como um pedido terminou, e os metadados a gravar em qualquer caso.
pub struct Finished {
    pub metadata: TokenMetadata,
    pub error: Option<OAuthError>,
}

async fn finished(session: OAuthSession, result: Result<(), OAuthError>) -> Finished {
    // Um pedido cuja espera foi cancelada ainda pode trazer um `refresh_token` novo.
    session.settled().await;
    Finished {
        metadata: session.metadata(),
        error: result.err(),
    }
}

/// Client Credentials obtém ou renova; Authorization Code só renova.
pub async fn renew(session: OAuthSession, cancel: CancellationToken) -> Finished {
    let result = session.renew(&cancel).await.map(drop);
    finished(session, result).await
}

/// Abre o retorno local do Authorization Code. A URL a visitar está no valor devolvido.
pub async fn begin(
    session: OAuthSession,
    port: u16,
    path: String,
) -> Result<(OAuthSession, PendingAuthorization), OAuthError> {
    let options = CallbackOptions {
        port,
        path,
        ..CallbackOptions::default()
    };
    let pending = session.begin_authorization(options).await?;
    Ok((session, pending))
}

/// Espera o navegador. Cancelar fecha o retorno local.
pub async fn finish(
    session: OAuthSession,
    pending: PendingAuthorization,
    cancel: CancellationToken,
) -> Finished {
    let result = session.finish_authorization(pending, &cancel).await;
    finished(session, result).await
}

fn when(seconds: u64) -> String {
    i64::try_from(seconds)
        .ok()
        .and_then(|seconds| chrono::DateTime::from_timestamp(seconds, 0))
        .map_or_else(
            || "data fora do alcance".to_owned(),
            |time| {
                time.with_timezone(&chrono::Local)
                    .format("%d/%m/%Y %H:%M:%S")
                    .to_string()
            },
        )
}

/// Estado, validade e última falha dos tokens guardados, em linhas de texto. `in_memory` diz
/// se esta execução ainda tem na memória o token que o cofre não gravou.
pub fn diagnosis(metadata: &TokenMetadata, now: u64, in_memory: bool) -> Vec<String> {
    let session = matches!(metadata.access_token, Some(SecretRef::Session { .. }));
    if session && !in_memory {
        return vec![
            "Estado: sem token. O anterior ficou só na memória e se perdeu ao fechar o myhttp."
                .to_owned(),
        ];
    }
    let state = metadata.state(now);
    let mut lines = vec![match &state {
        TokenState::NoToken => "Estado: sem token.".to_owned(),
        TokenState::Valid { expires_at: None } => {
            "Estado: válido (o provedor não informou a validade).".to_owned()
        }
        TokenState::Valid {
            expires_at: Some(at),
        } => format!("Estado: válido até {}.", when(*at)),
        TokenState::Expired { expires_at } => {
            format!("Estado: vencido em {}.", when(*expires_at))
        }
        TokenState::Refreshing => "Estado: renovando.".to_owned(),
        TokenState::NeedsAuthorization { reason } => {
            format!("Estado: precisa autorizar. {reason}")
        }
        TokenState::Failed { reason } => format!("Estado: falhou. {reason}"),
    }];
    // Com um token que ainda serve, o estado não mostra a falha.
    if matches!(state, TokenState::Valid { .. })
        && let Some(failure) = &metadata.last_failure
    {
        lines.push(format!("Última falha: {}", failure.message));
    }
    if session {
        lines.push(
            "O cofre não gravou o token: ele fica só na memória, até fechar o myhttp.".to_owned(),
        );
    }
    lines
}

#[cfg(test)]
mod tests;
