use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    thread,
    time::{Duration, Instant},
};

use mcp_proto::{Cancelar, ClienteMcp, Erro, executar_funcao};
use serde_json::{Value, json};

fn bin(nome: &str) -> &'static str {
    match nome {
        "mcp-proto" => env!("CARGO_BIN_EXE_mcp-proto"),
        "fake-mcp" => env!("CARGO_BIN_EXE_fake-mcp"),
        "fake-funcao" => env!("CARGO_BIN_EXE_fake-funcao"),
        outro => panic!("binário desconhecido: {outro}"),
    }
}

struct ArquivoTemporario {
    diretorio: PathBuf,
    caminho: PathBuf,
}

impl ArquivoTemporario {
    fn novo(nome: &str, conteudo: &str) -> Self {
        let diretorio =
            env::temp_dir().join(format!("mcp-proto-teste-{}-{nome}", std::process::id()));
        let _ = fs::remove_dir_all(&diretorio);
        fs::create_dir_all(&diretorio).expect("criar diretório temporário");
        let caminho = diretorio.join("arquivo.json");
        fs::write(&caminho, conteudo).expect("gravar arquivo temporário");
        Self { diretorio, caminho }
    }

    fn caminho_pid(nome: &str) -> (PathBuf, PathBuf) {
        let diretorio =
            env::temp_dir().join(format!("mcp-proto-pid-{}-{nome}", std::process::id()));
        let _ = fs::remove_dir_all(&diretorio);
        fs::create_dir_all(&diretorio).expect("criar diretório temporário");
        let pid = diretorio.join("pid");
        (diretorio, pid)
    }
}

impl Drop for ArquivoTemporario {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.diretorio);
    }
}

fn esperar_processo_sumir(pid: &str) {
    let proc = PathBuf::from("/proc").join(pid.trim());
    for _ in 0..50 {
        if !proc.exists() {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    panic!("processo filho {pid} ainda existe depois do encerramento");
}

#[test]
fn lista_ferramentas_do_servidor_falso() {
    let mut cliente = ClienteMcp::conectar(
        bin("fake-mcp"),
        &[],
        Duration::from_secs(2),
        Cancelar::novo(),
    )
    .expect("conectar ao servidor falso");
    let ferramentas = cliente.listar_ferramentas().expect("listar ferramentas");
    let nomes: Vec<&str> = ferramentas
        .iter()
        .map(|ferramenta| ferramenta.nome.as_str())
        .collect();
    assert_eq!(nomes, ["responder", "erro", "lenta", "lixo"]);
    assert_eq!(
        ferramentas[0].esquema.pointer("/required/0"),
        Some(&json!("texto"))
    );
    cliente.fechar();
}

#[test]
fn chama_ferramenta_e_recebe_argumentos_de_volta() {
    let mut cliente = ClienteMcp::conectar(
        bin("fake-mcp"),
        &[],
        Duration::from_secs(2),
        Cancelar::novo(),
    )
    .expect("conectar ao servidor falso");
    let argumentos = json!({"texto": "oi"});
    let resposta = cliente
        .chamar("responder", argumentos.clone())
        .expect("chamar responder");
    assert_eq!(resposta.get("isError"), Some(&json!(false)));
    let texto = resposta
        .pointer("/content/0/text")
        .and_then(Value::as_str)
        .expect("texto da resposta");
    let eco: Value = serde_json::from_str(texto).expect("texto com JSON");
    assert_eq!(eco, argumentos);
    cliente.fechar();
}

#[test]
fn ferramenta_com_erro_devolve_is_error() {
    let mut cliente = ClienteMcp::conectar(
        bin("fake-mcp"),
        &[],
        Duration::from_secs(2),
        Cancelar::novo(),
    )
    .expect("conectar ao servidor falso");
    let erro = cliente
        .chamar("erro", json!({}))
        .expect_err("a ferramenta deve falhar");
    match erro {
        Erro::Ferramenta(resultado) => {
            assert_eq!(resultado.get("isError"), Some(&json!(true)));
            assert_eq!(
                resultado.pointer("/content/0/text"),
                Some(&json!("falha proposital"))
            );
        }
        outro => panic!("erro inesperado: {outro:?}"),
    }
}

#[test]
fn lixo_na_saida_do_servidor_vira_erro_de_protocolo() {
    let mut cliente = ClienteMcp::conectar(
        bin("fake-mcp"),
        &[],
        Duration::from_secs(2),
        Cancelar::novo(),
    )
    .expect("conectar ao servidor falso");
    let inicio = Instant::now();
    let erro = cliente
        .chamar("lixo", json!({}))
        .expect_err("lixo deve falhar");
    assert!(matches!(erro, Erro::Protocolo(_)), "{erro:?}");
    assert!(inicio.elapsed() < Duration::from_secs(1));
}

#[test]
fn prazo_excedido_mata_processo_filho() {
    let (diretorio, pid) = ArquivoTemporario::caminho_pid("prazo");
    let args = vec!["--pid-file".to_string(), pid.to_string_lossy().into_owned()];
    let inicio = Instant::now();
    let resultado = ClienteMcp::conectar(
        bin("fake-mcp"),
        &args,
        Duration::from_millis(150),
        Cancelar::novo(),
    )
    .and_then(|mut cliente| cliente.chamar("lenta", json!({})));
    assert!(matches!(resultado, Err(Erro::Prazo(150))), "{resultado:?}");
    assert!(inicio.elapsed() < Duration::from_secs(1));
    let pid_texto = fs::read_to_string(&pid).expect("ler pid do servidor falso");
    esperar_processo_sumir(&pid_texto);
    let _ = fs::remove_dir_all(diretorio);
}

#[test]
fn cancelamento_mata_processo_filho() {
    let (diretorio, pid) = ArquivoTemporario::caminho_pid("cancelamento");
    let args = vec!["--pid-file".to_string(), pid.to_string_lossy().into_owned()];
    let cancelar = Cancelar::novo();
    let sinal = cancelar.clone();
    let gatilho = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        sinal.cancelar();
    });
    let inicio = Instant::now();
    let resultado = ClienteMcp::conectar(bin("fake-mcp"), &args, Duration::from_secs(3), cancelar)
        .and_then(|mut cliente| cliente.chamar("lenta", json!({})));
    gatilho.join().expect("aguardar cancelamento");
    assert!(matches!(resultado, Err(Erro::Cancelado)), "{resultado:?}");
    assert!(inicio.elapsed() < Duration::from_secs(1));
    let pid_texto = fs::read_to_string(&pid).expect("ler pid do servidor falso");
    esperar_processo_sumir(&pid_texto);
    let _ = fs::remove_dir_all(diretorio);
}

#[test]
fn funcao_falsa_responde_erro_lixo_e_prazo() {
    let cancelar = Cancelar::novo();
    let entrada = json!({"ferramenta": "responder", "argumentos": {"texto": "oi"}});
    let resposta = executar_funcao(
        bin("fake-funcao"),
        &[],
        &entrada,
        Duration::from_secs(2),
        &cancelar,
    )
    .expect("executar função falsa");
    assert_eq!(resposta, json!({"ok": true, "echo": {"texto": "oi"}}));

    let erro = executar_funcao(
        bin("fake-funcao"),
        &[],
        &json!({"ferramenta": "erro", "argumentos": {}}),
        Duration::from_secs(2),
        &cancelar,
    )
    .expect_err("função de erro deve falhar");
    assert!(matches!(erro, Erro::Processo(_)), "{erro:?}");
    assert!(erro.to_string().contains("falha proposital"));

    let lixo = executar_funcao(
        bin("fake-funcao"),
        &[],
        &json!({"ferramenta": "lixo", "argumentos": {}}),
        Duration::from_secs(2),
        &cancelar,
    )
    .expect_err("função de lixo deve falhar");
    assert!(matches!(lixo, Erro::Protocolo(_)), "{lixo:?}");

    let inicio = Instant::now();
    let prazo = executar_funcao(
        bin("fake-funcao"),
        &[],
        &json!({"ferramenta": "lenta", "argumentos": {}}),
        Duration::from_millis(150),
        &cancelar,
    )
    .expect_err("função lenta deve exceder o prazo");
    assert!(matches!(prazo, Erro::Prazo(150)), "{prazo:?}");
    assert!(inicio.elapsed() < Duration::from_secs(1));
}

#[test]
fn linha_de_comando_lista_e_chama_mostrando_campos() {
    let listar = Command::new(bin("mcp-proto"))
        .args(["listar", "--", bin("fake-mcp")])
        .output()
        .expect("executar listar");
    assert!(listar.status.success());
    let texto = String::from_utf8_lossy(&listar.stdout);
    assert!(texto.contains("ferramentas: 4"), "{texto}");
    assert!(texto.contains("- responder"), "{texto}");
    assert!(texto.contains("esquema:"), "{texto}");

    let chamar = Command::new(bin("mcp-proto"))
        .args([
            "chamar",
            "responder",
            "--argumentos",
            r#"{"texto":"oi"}"#,
            "--prazo-ms",
            "1000",
            "--",
            bin("fake-mcp"),
        ])
        .output()
        .expect("executar chamar");
    assert!(chamar.status.success());
    let texto = String::from_utf8_lossy(&chamar.stdout);
    for esperado in [
        "ferramenta: responder",
        "argumentos: {\"texto\":\"oi\"}",
        "resposta:",
        "erro: nenhum",
        "duracao_ms:",
    ] {
        assert!(texto.contains(esperado), "falta {esperado:?} em:\n{texto}");
    }

    let erro = Command::new(bin("mcp-proto"))
        .args([
            "chamar",
            "erro",
            "--argumentos",
            "{}",
            "--",
            bin("fake-mcp"),
        ])
        .output()
        .expect("executar chamar erro");
    assert!(!erro.status.success());
    let texto = String::from_utf8_lossy(&erro.stdout);
    assert!(
        texto.contains("erro: a ferramenta retornou isError=true"),
        "{texto}"
    );

    let inicio = Instant::now();
    let prazo = Command::new(bin("mcp-proto"))
        .args([
            "chamar",
            "lenta",
            "--argumentos",
            "{}",
            "--prazo-ms",
            "150",
            "--",
            bin("fake-mcp"),
        ])
        .output()
        .expect("executar chamar lenta");
    assert!(!prazo.status.success());
    assert!(inicio.elapsed() < Duration::from_secs(1));
    let texto = String::from_utf8_lossy(&prazo.stdout);
    assert!(texto.contains("prazo de 150 ms excedido"), "{texto}");
    assert!(texto.contains("duracao_ms:"), "{texto}");
}

#[test]
fn casos_mcp_e_funcao_passam_pela_linha_de_comando() {
    let raiz = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let casos_mcp = raiz.join("casos/mcp.json");
    let casos_funcao = raiz.join("casos/funcao.json");

    let mcp = Command::new(bin("mcp-proto"))
        .args([
            "casos",
            casos_mcp.to_str().expect("caminho UTF-8"),
            "--",
            bin("fake-mcp"),
        ])
        .output()
        .expect("executar casos MCP");
    assert!(mcp.status.success());
    let texto = String::from_utf8_lossy(&mcp.stdout);
    assert!(texto.contains("resumo: 2 passaram, 0 falharam"), "{texto}");

    let funcao = Command::new(bin("mcp-proto"))
        .args([
            "funcao",
            casos_funcao.to_str().expect("caminho UTF-8"),
            "--",
            bin("fake-funcao"),
        ])
        .output()
        .expect("executar casos de função");
    assert!(funcao.status.success());
    let texto = String::from_utf8_lossy(&funcao.stdout);
    assert!(texto.contains("resumo: 2 passaram, 0 falharam"), "{texto}");
}

#[test]
fn casos_com_falha_ou_esquema_invalido_retornam_codigo_diferente_de_zero() {
    let mcp = ArquivoTemporario::novo(
        "falha-mcp",
        r#"{
          "casos": [
            {
              "nome": "esperado-errado",
              "ferramenta": "responder",
              "argumentos": { "texto": "oi" },
              "esperado": { "content": [], "isError": false }
            },
            {
              "nome": "tipo-invalido",
              "ferramenta": "responder",
              "argumentos": { "texto": 123 },
              "esperado": { "content": [], "isError": false }
            }
          ]
        }"#,
    );
    let saida = Command::new(bin("mcp-proto"))
        .args([
            "casos",
            mcp.caminho.to_str().expect("caminho UTF-8"),
            "--",
            bin("fake-mcp"),
        ])
        .output()
        .expect("executar casos MCP com falha");
    assert_eq!(saida.status.code(), Some(1));
    let texto = String::from_utf8_lossy(&saida.stdout);
    assert!(texto.contains("FALHOU esperado-errado"), "{texto}");
    assert!(texto.contains("FALHOU tipo-invalido"), "{texto}");
    assert!(texto.contains("esquema:"), "{texto}");
    assert!(texto.contains("resumo: 0 passaram, 2 falharam"), "{texto}");

    let funcao = ArquivoTemporario::novo(
        "falha-funcao",
        r#"{
          "casos": [
            {
              "nome": "esperado-errado",
              "ferramenta": "responder",
              "argumentos": { "texto": "oi" },
              "esperado": { "ok": false }
            }
          ]
        }"#,
    );
    let saida = Command::new(bin("mcp-proto"))
        .args([
            "funcao",
            funcao.caminho.to_str().expect("caminho UTF-8"),
            "--",
            bin("fake-funcao"),
        ])
        .output()
        .expect("executar casos de função com falha");
    assert_eq!(saida.status.code(), Some(1));
    let texto = String::from_utf8_lossy(&saida.stdout);
    assert!(texto.contains("FALHOU esperado-errado"), "{texto}");
    assert!(texto.contains("resumo: 0 passaram, 1 falharam"), "{texto}");
}
