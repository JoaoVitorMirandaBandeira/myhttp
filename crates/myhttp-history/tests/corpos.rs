//! Corpos de resposta guardados ao lado do arquivo do histórico.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use myhttp_core::{Collection, Request};
use myhttp_history::{
    BodyState, Entry, ErrorKind, Execution, Filter, History, HttpVersion, MAX_BODY_BYTES,
    MAX_TOTAL_BYTES, Outcome, ResponseCopy, Retention,
};
use myhttp_secrets::Redactor;
use serde_json::{Value, json};

fn at(seconds: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(1_800_000_000 + seconds)
}

fn request() -> Request {
    serde_json::from_value(json!({
        "id": "r1", "name": "Listar", "method": "GET", "url": "https://example.invalid/a",
        "headers": "", "params": "", "body_type": "Nenhum", "body": "",
        "auth_type": "Herdar", "auth_name": "", "auth_value": "", "folder": ""
    }))
    .unwrap()
}

fn collection(id: &str) -> Collection {
    serde_json::from_value(json!({"id": id, "name": "API", "requests": [], "variables": {}}))
        .unwrap()
}

fn headers(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

/// Registra um envio com resposta. Devolve o ID.
fn send(history: &History, body: &[u8], seconds: u64) -> u64 {
    let collection = collection("c");
    let request = request();
    let now = at(seconds);
    let copy = ResponseCopy::new(
        200,
        &headers(&[
            ("Content-Type", "application/json"),
            ("Set-Cookie", "sessao=segredo-do-cookie"),
        ]),
        body,
    );
    history
        .record_with_response(
            Execution {
                collection: &collection,
                request: &request,
                environment: None,
                url: &request.url,
                sent_at: now,
                outcome: Outcome::Response {
                    status: 200,
                    version: HttpVersion::Http2,
                    size: body.len() as u64,
                },
                duration: Duration::from_millis(3),
            },
            &Redactor::default(),
            Some(copy),
            now,
        )
        .unwrap()
}

fn entries(history: &History) -> Vec<Entry> {
    history.list(&Filter::default()).unwrap()
}

fn body_of(history: &History, id: u64) -> Option<BodyState> {
    entries(history)
        .into_iter()
        .find(|entry| entry.id == id)
        .and_then(|entry| entry.body)
}

/// Arquivos da pasta dos corpos, ou vazio se ela não existe.
fn bodies(path: &Path) -> Vec<String> {
    let mut dir = path.as_os_str().to_owned();
    dir.push(".respostas");
    let Ok(listing) = fs::read_dir(PathBuf::from(dir)) else {
        return Vec::new();
    };
    let mut names: Vec<String> = listing
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn a_opcao_vem_desligada_e_nada_e_guardado() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    assert!(!history.keep_responses().unwrap());

    let id = send(&history, b"{\"ok\":true}", 1);
    assert_eq!(body_of(&history, id), None);
    assert_eq!(history.saved_response(id).unwrap(), None);
    assert!(bodies(&path).is_empty());
}

#[test]
fn com_a_opcao_ligada_o_corpo_volta_com_cabecalhos_mascarados() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();
    assert!(history.keep_responses().unwrap());

    let id = send(&history, "{\"nome\":\"Ana\"}".as_bytes(), 1);
    assert_eq!(body_of(&history, id), Some(BodyState::Saved { bytes: 14 }));
    let saved = history.saved_response(id).unwrap().unwrap();
    assert_eq!(saved.status, 200);
    assert_eq!(saved.body, "{\"nome\":\"Ana\"}");
    assert!(
        saved
            .headers
            .iter()
            .any(|(name, value)| name == "Content-Type" && value == "application/json")
    );
    let cookie = saved
        .headers
        .iter()
        .find(|(name, _)| name == "Set-Cookie")
        .unwrap();
    assert!(!cookie.1.contains("segredo-do-cookie"), "{cookie:?}");
    // O `Debug` não mostra o corpo.
    assert!(!format!("{saved:?}").contains("Ana"));

    // Permissões: a pasta 0700, os arquivos 0600, e o arquivo do histórico continua 0600.
    let mut folder = path.as_os_str().to_owned();
    folder.push(".respostas");
    assert_eq!(mode(Path::new(&folder)), 0o700);
    assert_eq!(bodies(&path), [format!("{id}.json")]);
    assert_eq!(mode(&Path::new(&folder).join(format!("{id}.json"))), 0o600);
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn corpo_grande_ou_binario_nao_e_guardado_e_o_motivo_fica_no_item() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();

    let big = vec![b'a'; MAX_BODY_BYTES + 1];
    let too_large = send(&history, &big, 1);
    assert_eq!(body_of(&history, too_large), Some(BodyState::TooLarge));

    let binary = send(&history, &[0x89, b'P', b'N', b'G', 0, 1], 2);
    assert_eq!(body_of(&history, binary), Some(BodyState::Binary));

    // Exatamente no limite ainda cabe.
    let exact = send(&history, &vec![b'a'; MAX_BODY_BYTES], 3);
    assert_eq!(
        body_of(&history, exact),
        Some(BodyState::Saved {
            bytes: MAX_BODY_BYTES as u64
        })
    );
    assert_eq!(bodies(&path), [format!("{exact}.json")]);
}

#[test]
fn desligar_nao_apaga_o_que_ja_foi_guardado() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();
    let kept = send(&history, b"guardado", 1);
    history.set_keep_responses(false).unwrap();
    let after = send(&history, b"nao guardado", 2);

    assert_eq!(
        history.saved_response(kept).unwrap().unwrap().body,
        "guardado"
    );
    assert_eq!(body_of(&history, after), None);
    assert_eq!(bodies(&path), [format!("{kept}.json")]);
}

#[test]
fn apagar_tudo_remove_os_corpos_e_a_pasta() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();
    send(&history, b"um", 1);
    send(&history, b"dois", 2);
    assert_eq!(bodies(&path).len(), 2);

    history.clear().unwrap();
    assert!(bodies(&path).is_empty());
    assert!(entries(&history).is_empty());
    // A opção continua ligada depois de apagar tudo.
    assert!(history.keep_responses().unwrap());
}

#[test]
fn o_x_a_coleção_e_a_retencao_apagam_os_corpos() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();
    let first = send(&history, b"primeiro", 1);
    let second = send(&history, b"segundo", 2);
    let third = send(&history, b"terceiro", 3);

    assert!(history.remove(first, at(4)).unwrap());
    assert_eq!(bodies(&path).len(), 2);

    history.remove_collection("c", at(5)).unwrap();
    assert!(bodies(&path).is_empty());
    assert!(entries(&history).is_empty());

    let fourth = send(&history, b"quarto", 6);
    history
        .set_retention(
            Retention {
                max_entries: 1,
                ..Retention::default()
            },
            at(7),
        )
        .unwrap();
    assert_eq!(
        entries(&history).iter().map(|e| e.id).collect::<Vec<_>>(),
        [fourth]
    );
    assert_eq!(bodies(&path), [format!("{fourth}.json")]);
    assert!(second < third && third < fourth);
}

#[test]
fn a_idade_da_retencao_apaga_o_corpo_do_envio_vencido() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();
    send(&history, b"velho", 1);
    // Um envio muito depois, com a retenção padrão de 30 dias, faz o primeiro vencer.
    let collection = collection("c");
    let request = request();
    let later = at(40 * 24 * 60 * 60);
    history
        .record_with_response(
            Execution {
                collection: &collection,
                request: &request,
                environment: None,
                url: &request.url,
                sent_at: later,
                outcome: Outcome::Failure(ErrorKind::Timeout),
                duration: Duration::from_millis(3),
            },
            &Redactor::default(),
            None,
            later,
        )
        .unwrap();
    assert!(bodies(&path).is_empty());
    assert_eq!(entries(&history).len(), 1);
}

#[test]
fn a_varredura_apaga_sobras_e_temporarios_na_proxima_gravacao() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();
    let id = send(&history, b"vivo", 1);

    let mut folder = path.as_os_str().to_owned();
    folder.push(".respostas");
    let folder = PathBuf::from(folder);
    fs::write(folder.join("999.json"), "sobra").unwrap();
    // Mesmo ID, mas fora da forma que a janela escreve: não é corpo nosso.
    fs::write(folder.join(format!("0{id}.json")), "sobra").unwrap();
    fs::write(folder.join(".tmpABCDEF"), "temporario").unwrap();
    fs::create_dir(folder.join("subpasta")).unwrap();
    fs::write(folder.join("subpasta/dentro.json"), "x").unwrap();

    send(&history, b"novo", 2);
    assert_eq!(
        bodies(&path),
        [format!("{id}.json"), format!("{}.json", id + 1)]
    );
    assert_eq!(history.saved_response(id).unwrap().unwrap().body, "vivo");
}

#[test]
fn o_limite_total_tira_os_corpos_mais_antigos_e_mantem_as_entradas() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();

    let body = vec![b'a'; MAX_BODY_BYTES];
    let per_body = MAX_BODY_BYTES as u64;
    let total = (MAX_TOTAL_BYTES / per_body) as usize + 2;
    let ids: Vec<u64> = (1..=total as u64)
        .map(|seconds| send(&history, &body, seconds))
        .collect();

    let listed = entries(&history);
    assert_eq!(listed.len(), total);
    assert_eq!(body_of(&history, ids[0]), Some(BodyState::Evicted));
    assert_eq!(body_of(&history, ids[1]), Some(BodyState::Evicted));
    assert_eq!(
        body_of(&history, ids[total - 1]),
        Some(BodyState::Saved { bytes: per_body })
    );
    let saved_bytes: u64 = listed
        .iter()
        .filter_map(|entry| match entry.body {
            Some(BodyState::Saved { bytes }) => Some(bytes),
            _ => None,
        })
        .sum();
    assert!(saved_bytes <= MAX_TOTAL_BYTES);
    assert_eq!(bodies(&path).len() as u64, saved_bytes / per_body);
    assert!(history.saved_response(ids[0]).unwrap().is_none());
}

#[test]
fn falha_ao_gravar_o_corpo_nao_perde_a_entrada() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    history.set_keep_responses(true).unwrap();
    // Um arquivo comum onde a pasta deveria estar impede a gravação do corpo.
    let mut folder = path.as_os_str().to_owned();
    folder.push(".respostas");
    fs::write(&folder, "não é pasta").unwrap();

    let id = send(&history, b"sem corpo", 1);
    assert_eq!(body_of(&history, id), Some(BodyState::Failed));
    assert_eq!(history.saved_response(id).unwrap(), None);
    assert_eq!(entries(&history).len(), 1);
}

#[test]
fn historico_de_versao_anterior_abre_com_a_opcao_desligada() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("historico.json");
    let history = History::new(&path);
    send(&history, b"antigo", 1);

    // Tira os campos novos, como um arquivo gravado antes deles.
    let mut document: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    document.as_object_mut().unwrap().remove("keep_responses");
    for entry in document["entries"].as_array_mut().unwrap() {
        entry.as_object_mut().unwrap().remove("body");
    }
    fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();

    let reopened = History::new(&path);
    assert!(!reopened.keep_responses().unwrap());
    let listed = entries(&reopened);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].body, None);
    assert_eq!(reopened.saved_response(listed[0].id).unwrap(), None);
}
