//! Função falsa, determinística e sem rede: lê JSON da entrada e escreve JSON na saída.

use std::{
    io::{self, Read, Write},
    process, thread,
    time::Duration,
};

use serde_json::{Value, json};

fn main() {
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
