//! Gravação de segredos no cofre pela janela, com cofres simulados e sem abrir a tela.

use std::{fs, sync::Mutex};

use myhttp_core::{AuthType, PrepareError};
use myhttp_secrets::{
    MapEnv, MemorySecretStore, SECRET_REF_PREFIX, SecretError, SecretRef, SecretResolver,
    SecretStore, SecretValue, UnavailableStore, VaultStatus,
};

use super::TempDir;
use crate::store::{
    Active, Store, can_save, form_from_request, new_request, replace_saved, save_literal,
    vault::CHANGED_DURING_SAVE,
};

const SECRET: &str = "segredo-do-usuario-123";
const LABEL: &str = "myhttp · teste";

/// Cofre que aceita a gravação e, no meio dela, troca o campo da tela, como o usuário faria.
struct EditedDuringSave<'a> {
    field: &'a Mutex<String>,
}

impl SecretStore for EditedDuringSave<'_> {
    fn status(&self) -> VaultStatus {
        VaultStatus::Available {
            backend: "simulado".to_owned(),
        }
    }

    fn get(&self, _: &str) -> Result<Option<SecretValue>, SecretError> {
        Ok(None)
    }

    fn set(&self, _: &str, _: &str, _: &SecretValue) -> Result<(), SecretError> {
        *self.field.lock().unwrap() = "outro valor".to_owned();
        Ok(())
    }

    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
}

/// Cofre que recusa a gravação e cita o valor no erro, como um backend mal feito faria.
struct EchoingFailure;

impl SecretStore for EchoingFailure {
    fn status(&self) -> VaultStatus {
        VaultStatus::Available {
            backend: "simulado".to_owned(),
        }
    }

    fn get(&self, _: &str) -> Result<Option<SecretValue>, SecretError> {
        Ok(None)
    }

    fn set(&self, _: &str, _: &str, value: &SecretValue) -> Result<(), SecretError> {
        Err(SecretError::Backend(format!(
            "recusado: {}",
            value.expose()
        )))
    }

    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
}

#[test]
fn gravacao_com_sucesso_devolve_referencia_do_cofre() {
    let vault = MemorySecretStore::new();
    let reference = save_literal(&vault, SECRET, LABEL).unwrap();
    assert!(
        reference.starts_with("myhttp-secret://keyring/"),
        "{reference}"
    );
    let SecretRef::Keyring { id } = SecretRef::parse(&reference).unwrap() else {
        panic!("a referência deveria ser do cofre: {reference}");
    };
    assert_eq!(vault.get(&id).unwrap().unwrap().expose(), SECRET);
}

#[test]
fn cada_gravacao_usa_um_id_novo() {
    let vault = MemorySecretStore::new();
    let first = save_literal(&vault, SECRET, LABEL).unwrap();
    let second = save_literal(&vault, SECRET, LABEL).unwrap();
    assert_ne!(first, second);
}

#[test]
fn cofre_bloqueado_recusa_sem_referencia_nem_valor() {
    let error = save_literal(&UnavailableStore::locked(), SECRET, LABEL).unwrap_err();
    assert!(!error.contains(SECRET), "{error}");
    assert!(!error.contains(SECRET_REF_PREFIX), "{error}");
}

#[test]
fn erro_do_cofre_nao_mostra_o_valor() {
    let error = save_literal(&EchoingFailure, SECRET, LABEL).unwrap_err();
    assert!(!error.contains(SECRET), "{error}");
    assert!(error.contains("[REDACTED]"), "{error}");
}

#[test]
fn valor_vazio_nao_vai_ao_cofre() {
    let vault = MemorySecretStore::new();
    assert!(save_literal(&vault, "", LABEL).is_err());
}

#[test]
fn campo_igual_recebe_a_referencia() {
    let reference = save_literal(&MemorySecretStore::new(), SECRET, LABEL).unwrap();
    assert_eq!(
        replace_saved(SECRET, SECRET, Ok(reference.clone())),
        Ok(reference)
    );
}

#[test]
fn campo_alterado_durante_a_gravacao_nao_e_sobrescrito() {
    let field = Mutex::new(SECRET.to_owned());
    let reference = save_literal(&EditedDuringSave { field: &field }, SECRET, LABEL).unwrap();
    let current = field.lock().unwrap().clone();
    assert_eq!(current, "outro valor");
    assert_eq!(
        replace_saved(&current, SECRET, Ok(reference)),
        Err(CHANGED_DURING_SAVE.to_owned())
    );
}

#[test]
fn falha_do_cofre_chega_como_mensagem_e_nao_troca_o_campo() {
    let error = save_literal(&UnavailableStore::locked(), SECRET, LABEL).unwrap_err();
    assert_eq!(
        replace_saved(SECRET, SECRET, Err(error.clone())),
        Err(error)
    );
}

#[test]
fn so_guarda_valor_literal_sem_variavel() {
    assert!(can_save(SECRET));
    assert!(can_save("  com espaços  "));
    assert!(can_save("abc{{"));
    for text in [
        "",
        "myhttp-secret://keyring/secret-1",
        "Bearer myhttp-secret://env/TOKEN",
        "{{token}}",
        "abc{{x}}",
        "{{a}}-{{b}}",
        "{{{x}}}",
        "abc{{{x}}}",
    ] {
        assert!(!can_save(text), "{text}");
    }
}

#[test]
fn a_referencia_gravada_vai_ao_arquivo_e_o_envio_le_o_cofre() {
    let dir = TempDir::new();
    let vault = MemorySecretStore::new();
    let reference = save_literal(&vault, SECRET, LABEL).unwrap();
    let mut form = form_from_request(&new_request());
    form.auth = AuthType::Bearer;
    form.token = reference.clone();
    let mut store = Store::open(Some(dir.file()));
    store.save_request(None, &form, Active::Keep).unwrap();

    let on_disk = fs::read_to_string(dir.file()).unwrap();
    assert!(on_disk.contains(&reference));
    assert!(!on_disk.contains(SECRET));

    let saved = store
        .workspace()
        .collections
        .iter()
        .flat_map(|collection| collection.requests.iter())
        .find(|request| request.auth_value == reference)
        .unwrap();
    let resolver = SecretResolver::new(Box::new(vault), Box::<MapEnv>::default());
    let prepared = store
        .workspace()
        .prepare_with_secrets(&saved.id, |text| {
            if !SecretRef::is_reference(text) {
                return Ok(None);
            }
            let reference =
                SecretRef::parse(text).map_err(|error| PrepareError::Secret(error.to_string()))?;
            resolver
                .resolve(&reference)
                .map(|value| Some(value.expose().to_owned()))
                .map_err(|error| PrepareError::Secret(error.to_string()))
        })
        .unwrap();
    let expected = format!("Bearer {SECRET}");
    assert!(
        prepared
            .headers
            .iter()
            .any(|(name, value)| name.as_str() == "authorization"
                && value.to_str().ok() == Some(expected.as_str())),
        "o envio deveria levar o valor do cofre"
    );
}
