//! Servidor MCP falso, determinístico e sem rede, para o protótipo.
//!
//! As opções `--parar-apos-initialize`, `--sair-apos-initialize` e
//! `--resposta-sem-result` existem só para os testes de prazo e de protocolo.

use std::{
    env, fs,
    io::{self, BufRead, Write},
    process, thread,
    time::Duration,
};

use serde_json::{Value, json};

unsafe extern "C" {
    fn kill(pid: i32, sinal: i32) -> i32;
}

fn main() {
    let argumentos: Vec<String> = env::args().skip(1).collect();
    if let Some(posicao) = argumentos.iter().position(|arg| arg == "--pid-file")
        && let Some(caminho) = argumentos.get(posicao + 1)
    {
        let _ = fs::write(caminho, process::id().to_string());
    }
    let parar_apos_initialize = argumentos
        .iter()
        .any(|arg| arg == "--parar-apos-initialize");
    let sair_apos_initialize = argumentos.iter().any(|arg| arg == "--sair-apos-initialize");
    let resposta_sem_result = argumentos.iter().any(|arg| arg == "--resposta-sem-result");
    let interromper_pai_ao_fechar = argumentos
        .iter()
        .any(|arg| arg == "--interromper-pai-ao-fechar");
    let entrada = io::stdin();
    let mut saida = io::stdout().lock();
    for linha in entrada.lock().lines() {
        let Ok(linha) = linha else {
            break;
        };
        if linha.trim().is_empty() {
            continue;
        }
        let Ok(mensagem) = serde_json::from_str::<Value>(&linha) else {
            continue;
        };
        let metodo = mensagem.get("method").and_then(Value::as_str).unwrap_or("");
        let id = mensagem.get("id").cloned();
        match metodo {
            "initialize" => {
                let versao = mensagem
                    .pointer("/params/protocolVersion")
                    .and_then(Value::as_str)
                    .unwrap_or("2024-11-05");
                responder(
                    &mut saida,
                    id,
                    json!({
                        "protocolVersion": versao,
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "fake-mcp", "version": "0.1.0"},
                    }),
                );
                if sair_apos_initialize {
                    return;
                }
                if parar_apos_initialize {
                    // Responde e para de ler a entrada: o pai precisa cortar pelo prazo.
                    thread::sleep(Duration::from_secs(30));
                    return;
                }
            }
            "notifications/initialized" => {}
            "tools/list" => {
                responder(
                    &mut saida,
                    id,
                    json!({
                        "tools": [
                            {
                                "name": "responder",
                                "description": "Devolve os argumentos em JSON compacto.",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"texto": {"type": "string"}},
                                    "required": ["texto"],
                                },
                            },
                            {
                                "name": "erro",
                                "description": "Devolve erro de ferramenta com isError=true.",
                                "inputSchema": {"type": "object"},
                            },
                            {
                                "name": "lenta",
                                "description": "Demora cinco segundos, além do prazo usual.",
                                "inputSchema": {"type": "object"},
                            },
                            {
                                "name": "lixo",
                                "description": "Escreve uma linha que não é JSON.",
                                "inputSchema": {"type": "object"},
                            },
                        ],
                    }),
                );
            }
            "tools/call" if resposta_sem_result => {
                // Resposta com o id certo, mas sem 'result' nem 'error'.
                let _ = writeln!(saida, "{}", json!({"jsonrpc": "2.0", "id": id}));
                let _ = saida.flush();
            }
            "tools/call" => {
                let nome = mensagem
                    .pointer("/params/name")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let argumentos = mensagem
                    .pointer("/params/arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                match nome {
                    "responder" => {
                        let texto =
                            serde_json::to_string(&argumentos).unwrap_or_else(|_| "{}".to_string());
                        responder(
                            &mut saida,
                            id,
                            json!({
                                "content": [{"type": "text", "text": texto}],
                                "isError": false,
                            }),
                        );
                    }
                    "erro" => {
                        responder(
                            &mut saida,
                            id,
                            json!({
                                "content": [{"type": "text", "text": "falha proposital"}],
                                "isError": true,
                            }),
                        );
                    }
                    "lenta" => {
                        thread::sleep(Duration::from_secs(5));
                        responder(
                            &mut saida,
                            id,
                            json!({
                                "content": [{"type": "text", "text": "acordou"}],
                                "isError": false,
                            }),
                        );
                    }
                    "lixo" => {
                        let _ = writeln!(saida, "isto nao e JSON");
                        let _ = saida.flush();
                    }
                    _ => erro_rpc(&mut saida, id, -32602, "ferramenta desconhecida"),
                }
            }
            _ if id.is_some() => erro_rpc(&mut saida, id, -32601, "método desconhecido"),
            _ => {}
        }
    }
    if interromper_pai_ao_fechar {
        // O EOF chega quando o cliente fecha a entrada; o SIGINT vai ao processo que
        // nos lançou (o mcp-proto), que deve parar antes do próximo caso. A pausa dá
        // tempo de a entrega do sinal acontecer antes de este processo sair.
        let pai = pid_do_pai();
        if pai > 0 {
            // SAFETY: envia SIGINT só ao pai imediato deste processo (pid positivo).
            unsafe {
                kill(pai, 2);
            }
        }
        thread::sleep(Duration::from_millis(100));
    }
}

/// PID do processo pai, lido de /proc para não depender de API instável.
fn pid_do_pai() -> i32 {
    let texto = fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // Depois do último ')' vêm estado e depois o pid do pai.
    texto
        .rsplit(')')
        .next()
        .and_then(|resto| resto.split_whitespace().nth(1))
        .and_then(|pai| pai.parse().ok())
        .unwrap_or(0)
}

fn responder<W: Write>(saida: &mut W, id: Option<Value>, resultado: Value) {
    let Some(id) = id else {
        return;
    };
    let mensagem = json!({"jsonrpc": "2.0", "id": id, "result": resultado});
    let _ = writeln!(saida, "{mensagem}");
    let _ = saida.flush();
}

fn erro_rpc<W: Write>(saida: &mut W, id: Option<Value>, codigo: i64, mensagem: &str) {
    let Some(id) = id else {
        return;
    };
    let resposta = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": codigo, "message": mensagem},
    });
    let _ = writeln!(saida, "{resposta}");
    let _ = saida.flush();
}
