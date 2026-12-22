//! Função falsa, determinística e sem rede: lê JSON da entrada e escreve JSON na saída.
//!
//! Sem argumento, lê a entrada e responde conforme `ferramenta`. Os modos abaixo,
//! escolhidos pelo primeiro argumento, existem só para os testes de prazo,
//! cancelamento e pipes; não leem a entrada de propósito, exceto quando dito.

use std::{
    env, fs,
    io::{self, Read, Write},
    process::{self, Command, Stdio},
    thread,
    time::Duration,
};

use serde_json::{Value, json};

/// Tempo longo o bastante para que o pai precise cortar pelo prazo.
const DORMIR: Duration = Duration::from_secs(30);

fn main() {
    let argumentos: Vec<String> = env::args().skip(1).collect();
    match argumentos.first().map(String::as_str) {
        // Não lê a entrada: o pai precisa cortar pelo prazo.
        Some("nao-le") => thread::sleep(DORMIR),
        // Responde e sai sem ler a entrada.
        Some("responde-e-sai") => {
            println!("{}", json!({"ok": true, "modo": "responde-e-sai"}));
        }
        // Cria um neto que herda a saída e responde; o neto segura o pipe depois da saída.
        Some("segura-saida") => segurar_saida(argumentos.get(1)),
        Some("dormir") => thread::sleep(DORMIR),
        _ => ler_entrada_e_responder(),
    }
}

fn ler_entrada_e_responder() {
    let mut texto = String::new();
    if let Err(erro) = io::stdin().read_to_string(&mut texto) {
        eprintln!("falha ao ler a entrada: {erro}");
        process::exit(2);
    }
    let Ok(entrada) = serde_json::from_str::<Value>(&texto) else {
        eprintln!("entrada não é JSON válido");
        process::exit(2);
    };
    let ferramenta = entrada
        .get("ferramenta")
        .and_then(Value::as_str)
        .unwrap_or("");
    let argumentos = entrada
        .get("argumentos")
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut saida = io::stdout().lock();
    match ferramenta {
        "responder" => {
            let resposta = json!({"ok": true, "echo": argumentos});
            let _ = writeln!(saida, "{resposta}");
        }
        "erro" => {
            let resposta = json!({"erro": "falha proposital"});
            let _ = writeln!(saida, "{resposta}");
            process::exit(2);
        }
        "lenta" => {
            thread::sleep(Duration::from_secs(5));
            let resposta = json!({"ok": true, "echo": argumentos});
            let _ = writeln!(saida, "{resposta}");
        }
        "lixo" => {
            let _ = writeln!(saida, "isto nao e JSON");
        }
        _ => {
            let resposta = json!({"erro": "ferramenta desconhecida"});
            let _ = writeln!(saida, "{resposta}");
            process::exit(2);
        }
    }
}

/// Cria o neto que herda stdout e stderr, grava o PID dele (de forma atômica, para
/// que quem lê nunca veja um número pela metade) e responde com sucesso.
fn segurar_saida(arquivo_pid: Option<&String>) {
    let Ok(executavel) = env::current_exe() else {
        process::exit(2);
    };
    let Ok(neto) = Command::new(executavel)
        .arg("dormir")
        .stdin(Stdio::null())
        .spawn()
    else {
        process::exit(2);
    };
    if let Some(caminho) = arquivo_pid {
        let temporario = format!("{caminho}.tmp");
        if fs::write(&temporario, neto.id().to_string()).is_ok() {
            let _ = fs::rename(&temporario, caminho);
        }
    }
    println!("{}", json!({"ok": true, "modo": "segura-saida"}));
    // O neto segue vivo; o pai o mata pelo grupo. Não há o que esperar aqui.
    std::mem::forget(neto);
}
