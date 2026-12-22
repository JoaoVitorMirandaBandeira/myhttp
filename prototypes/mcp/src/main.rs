//! Linha de comando mínima do protótipo de MCP e funções.

use std::{
    env,
    path::Path,
    process::ExitCode,
    time::{Duration, Instant},
};

use mcp_proto::{
    Cancelar, ClienteMcp, Erro, carregar_casos, executar_casos_funcao, executar_casos_mcp,
    instalar_interrupcao,
};
use serde_json::Value;

const PRAZO_PADRAO_MS: u64 = 5000;

fn main() -> ExitCode {
    ExitCode::from(executar() as u8)
}

fn executar() -> i32 {
    instalar_interrupcao();
    let args: Vec<String> = env::args().skip(1).collect();
    if args.is_empty() {
        imprimir_ajuda();
        return 2;
    }
    if matches!(args[0].as_str(), "-h" | "--ajuda" | "ajuda") {
        imprimir_ajuda();
        return 0;
    }
    let subcomando = args[0].as_str();
    let resto = &args[1..];
    let Some(posicao) = resto.iter().position(|arg| arg == "--") else {
        if resto.iter().any(|arg| arg == "--ajuda" || arg == "-h") {
            imprimir_ajuda();
            return 0;
        }
        eprintln!("erro: informe o comando do servidor depois de --");
        return 2;
    };
    let opcoes = &resto[..posicao];
    let comando = &resto[posicao + 1..];
    let Some(programa) = comando.first() else {
        eprintln!("erro: comando do servidor vazio depois de --");
        return 2;
    };
    let argumentos_servidor = &comando[1..];
    let resultado = match subcomando {
        "listar" => comando_listar(opcoes, programa, argumentos_servidor),
        "chamar" => comando_chamar(opcoes, programa, argumentos_servidor),
        "casos" => comando_casos(opcoes, programa, argumentos_servidor, true),
        "funcao" => comando_casos(opcoes, programa, argumentos_servidor, false),
        outro => Err(format!("subcomando desconhecido: {outro}")),
    };
    match resultado {
        Ok(codigo) => codigo,
        Err(mensagem) => {
            eprintln!("erro: {mensagem}");
            2
        }
    }
}

fn imprimir_ajuda() {
    println!(
        "\
Uso:
  mcp-proto listar [--prazo-ms N] -- PROGRAMA [ARGS...]
  mcp-proto chamar FERRAMENTA --argumentos JSON [--prazo-ms N] -- PROGRAMA [ARGS...]
  mcp-proto casos ARQUIVO.json [--prazo-ms N] -- PROGRAMA [ARGS...]
  mcp-proto funcao ARQUIVO.json [--prazo-ms N] -- PROGRAMA [ARGS...]

O comando do servidor ou adaptador é sempre executado diretamente, sem shell.
Ctrl+C cancela e encerra o processo filho. Saída 0 em sucesso, 1 em falha de
execução ou caso, 2 em uso incorreto e 130 em cancelamento por Ctrl+C."
    );
}

fn parse_prazo(valor: &str) -> Result<Duration, String> {
    let milissegundos: u64 = valor
        .parse()
        .map_err(|_| format!("prazo inválido: {valor}"))?;
    if milissegundos == 0 {
        return Err("o prazo deve ser maior que zero".into());
    }
    Ok(Duration::from_millis(milissegundos))
}

fn valor_seguinte(opcoes: &[String], indice: &mut usize, nome: &str) -> Result<String, String> {
    *indice += 1;
    opcoes
        .get(*indice)
        .cloned()
        .ok_or_else(|| format!("{nome} exige um valor"))
}

fn codigo_erro(erro: &Erro) -> i32 {
    if matches!(erro, Erro::Cancelado) {
        130
    } else {
        1
    }
}

fn comando_listar(
    opcoes: &[String],
    programa: &str,
    argumentos_servidor: &[String],
) -> Result<i32, String> {
    let mut prazo = Duration::from_millis(PRAZO_PADRAO_MS);
    let mut indice = 0;
    while indice < opcoes.len() {
        match opcoes[indice].as_str() {
            "--prazo-ms" => {
                let valor = valor_seguinte(opcoes, &mut indice, "--prazo-ms")?;
                prazo = parse_prazo(&valor)?;
            }
            "-h" | "--ajuda" => {
                imprimir_ajuda();
                return Ok(0);
            }
            outro => return Err(format!("opção desconhecida em listar: {outro}")),
        }
        indice += 1;
    }
    let inicio = Instant::now();
    let cancelar = Cancelar::novo();
    match ClienteMcp::conectar(programa, argumentos_servidor, prazo, cancelar) {
        Ok(mut cliente) => match cliente.listar_ferramentas() {
            Ok(ferramentas) => {
                println!("ferramentas: {}", ferramentas.len());
                for ferramenta in &ferramentas {
                    println!("- {}", ferramenta.nome);
                    if let Some(descricao) = &ferramenta.descricao {
                        println!("  descricao: {descricao}");
                    }
                    println!("  esquema: {}", ferramenta.esquema);
                }
                cliente.fechar();
                println!("duracao_ms: {}", inicio.elapsed().as_millis());
                Ok(0)
            }
            Err(erro) => {
                println!("erro: {erro}");
                println!("duracao_ms: {}", inicio.elapsed().as_millis());
                Ok(codigo_erro(&erro))
            }
        },
        Err(erro) => {
            println!("erro: {erro}");
            println!("duracao_ms: {}", inicio.elapsed().as_millis());
            Ok(codigo_erro(&erro))
        }
    }
}

fn comando_chamar(
    opcoes: &[String],
    programa: &str,
    argumentos_servidor: &[String],
) -> Result<i32, String> {
    let mut ferramenta: Option<String> = None;
    let mut argumentos: Option<Value> = None;
    let mut prazo = Duration::from_millis(PRAZO_PADRAO_MS);
    let mut indice = 0;
    while indice < opcoes.len() {
        match opcoes[indice].as_str() {
            "--argumentos" => {
                let valor = valor_seguinte(opcoes, &mut indice, "--argumentos")?;
                let json: Value = serde_json::from_str(&valor)
                    .map_err(|erro| format!("--argumentos não é JSON válido: {erro}"))?;
                if !json.is_object() {
                    return Err("--argumentos deve ser um objeto JSON".into());
                }
                argumentos = Some(json);
            }
            "--prazo-ms" => {
                let valor = valor_seguinte(opcoes, &mut indice, "--prazo-ms")?;
                prazo = parse_prazo(&valor)?;
            }
            "-h" | "--ajuda" => {
                imprimir_ajuda();
                return Ok(0);
            }
            outro if outro.starts_with('-') => {
                return Err(format!("opção desconhecida em chamar: {outro}"));
            }
            outro => {
                if ferramenta.is_some() {
                    return Err(format!("argumento posicional extra em chamar: {outro}"));
                }
                ferramenta = Some(outro.to_owned());
            }
        }
        indice += 1;
    }
    let ferramenta = ferramenta.ok_or("informe a ferramenta em chamar")?;
    let argumentos = argumentos.ok_or("informe --argumentos com um objeto JSON em chamar")?;
    let inicio = Instant::now();
    let cancelar = Cancelar::novo();
    let mut cliente = match ClienteMcp::conectar(programa, argumentos_servidor, prazo, cancelar) {
        Ok(cliente) => cliente,
        Err(erro) => {
            imprimir_chamada(
                &ferramenta,
                &argumentos,
                None,
                Some(&erro.to_string()),
                inicio.elapsed(),
            );
            return Ok(codigo_erro(&erro));
        }
    };
    let inicio_chamada = Instant::now();
    let resultado = cliente.chamar(&ferramenta, argumentos.clone());
    let duracao = inicio_chamada.elapsed();
    match resultado {
        Ok(resposta) => {
            imprimir_chamada(&ferramenta, &argumentos, Some(&resposta), None, duracao);
            cliente.fechar();
            Ok(0)
        }
        Err(Erro::Ferramenta(resposta)) => {
            imprimir_chamada(
                &ferramenta,
                &argumentos,
                Some(&resposta),
                Some("a ferramenta retornou isError=true"),
                duracao,
            );
            Ok(1)
        }
        Err(erro) => {
            imprimir_chamada(
                &ferramenta,
                &argumentos,
                None,
                Some(&erro.to_string()),
                duracao,
            );
            Ok(codigo_erro(&erro))
        }
    }
}

fn imprimir_chamada(
    ferramenta: &str,
    argumentos: &Value,
    resposta: Option<&Value>,
    erro: Option<&str>,
    duracao: Duration,
) {
    println!("ferramenta: {ferramenta}");
    println!("argumentos: {argumentos}");
    match resposta {
        Some(valor) => println!("resposta: {valor}"),
        None => println!("resposta: nenhuma"),
    }
    match erro {
        Some(texto) => println!("erro: {texto}"),
        None => println!("erro: nenhum"),
    }
    println!("duracao_ms: {}", duracao.as_millis());
}

fn comando_casos(
    opcoes: &[String],
    programa: &str,
    argumentos_servidor: &[String],
    mcp: bool,
) -> Result<i32, String> {
    let mut prazo = Duration::from_millis(PRAZO_PADRAO_MS);
    let mut caminho: Option<String> = None;
    let mut indice = 0;
    while indice < opcoes.len() {
        match opcoes[indice].as_str() {
            "--prazo-ms" => {
                let valor = valor_seguinte(opcoes, &mut indice, "--prazo-ms")?;
                prazo = parse_prazo(&valor)?;
            }
            "-h" | "--ajuda" => {
                imprimir_ajuda();
                return Ok(0);
            }
            outro if outro.starts_with('-') => {
                return Err(format!("opção desconhecida: {outro}"));
            }
            outro => {
                if caminho.is_some() {
                    return Err(format!("argumento posicional extra: {outro}"));
                }
                caminho = Some(outro.to_owned());
            }
        }
        indice += 1;
    }
    let caminho = caminho.ok_or("informe o arquivo JSON de casos")?;
    let arquivo = carregar_casos(Path::new(&caminho))?;
    let cancelar = Cancelar::novo();
    let resultados = if mcp {
        executar_casos_mcp(programa, argumentos_servidor, &arquivo, prazo, &cancelar)
    } else {
        executar_casos_funcao(programa, argumentos_servidor, &arquivo, prazo, &cancelar)
    };
    // Lido uma vez, depois da execução: cancelamento vence qualquer outro resultado.
    let cancelado = cancelar.cancelado();
    let nao_executados = arquivo.casos.len() - resultados.len();
    let mut falhas = 0;
    for resultado in &resultados {
        if resultado.passou {
            println!("OK {} ({} ms)", resultado.nome, resultado.duracao_ms);
        } else {
            falhas += 1;
            println!("FALHOU {} ({} ms)", resultado.nome, resultado.duracao_ms);
        }
        println!("  ferramenta: {}", resultado.ferramenta);
        println!("  argumentos: {}", resultado.argumentos);
        println!("  esperado: {}", resultado.esperado);
        match &resultado.obtido {
            Some(obtido) => println!("  obtido: {obtido}"),
            None => println!("  obtido: nenhum"),
        }
        match &resultado.erro {
            Some(erro) => println!("  erro: {erro}"),
            None if !resultado.passou => println!("  erro: resultado diferente do esperado"),
            None => {}
        }
    }
    let mut resumo = format!(
        "resumo: {} passaram, {} falharam",
        resultados.len().saturating_sub(falhas),
        falhas
    );
    if cancelado {
        resumo.push_str(&format!(", {nao_executados} não executados"));
    }
    println!("{resumo}");
    if cancelado {
        return Ok(130);
    }
    Ok(if falhas > 0 { 1 } else { 0 })
}
