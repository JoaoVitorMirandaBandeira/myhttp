//! Protótipo de cliente MCP por stdio, casos JSON e adaptadores de função.
//!
//! Sem rede e sem shell: o executável do servidor ou adaptador é sempre o
//! primeiro item do comando informado por quem chama o protótipo.

use std::{
    fs,
    io::{self, BufRead, BufReader, Read, Write},
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread,
    time::{Duration, Instant},
};

use serde_json::{Map, Value, json};

/// Intervalo de consulta a prazo e cancelamento nas esperas.
const INTERVALO: Duration = Duration::from_millis(10);

/// Número do sinal SIGKILL no Linux.
const SIGKILL: i32 = 9;

/// Sinalizado pelo tratador de SIGINT do executável de linha de comando.
static INTERRUPCAO: AtomicBool = AtomicBool::new(false);

extern "C" fn tratar_interrupcao(_sinal: i32) {
    INTERRUPCAO.store(true, Ordering::SeqCst);
}

unsafe extern "C" {
    fn signal(sinal: i32, tratador: extern "C" fn(i32)) -> usize;
    fn kill(pid: i32, sinal: i32) -> i32;
}

/// Instala SIGINT (código 2 no Linux) sem depender de outra biblioteca.
pub fn instalar_interrupcao() {
    // SAFETY: o tratador só grava num atômico, operação async-signal-safe.
    unsafe {
        signal(2, tratar_interrupcao);
    }
}

/// Cancelamento explícito da biblioteca ou do sinal de interrupção do processo.
#[derive(Clone, Default)]
pub struct Cancelar {
    sinalizado: Arc<AtomicBool>,
}

impl Cancelar {
    pub fn novo() -> Self {
        Self::default()
    }

    pub fn cancelar(&self) {
        self.sinalizado.store(true, Ordering::SeqCst);
    }

    pub fn cancelado(&self) -> bool {
        self.sinalizado.load(Ordering::SeqCst) || INTERRUPCAO.load(Ordering::SeqCst)
    }
}

#[derive(Debug)]
pub enum Erro {
    Processo(String),
    Protocolo(String),
    Rpc(String),
    Ferramenta(Value),
    Prazo(u64),
    Cancelado,
}

impl std::fmt::Display for Erro {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Processo(texto) | Self::Protocolo(texto) | Self::Rpc(texto) => {
                formatter.write_str(texto)
            }
            Self::Ferramenta(resultado) => {
                write!(formatter, "a ferramenta retornou isError=true: {resultado}")
            }
            Self::Prazo(ms) => write!(
                formatter,
                "prazo de {ms} ms excedido; processo filho encerrado"
            ),
            Self::Cancelado => formatter.write_str("cancelado; processo filho encerrado"),
        }
    }
}

impl std::error::Error for Erro {}

fn resumir(texto: &str, limite: usize) -> String {
    let total = texto.chars().count();
    let mut resumo: String = texto.chars().take(limite).collect();
    if total > limite {
        resumo.push('…');
    }
    resumo
}

fn texto_rpc(erro: &Value) -> String {
    let codigo = erro.get("code").and_then(Value::as_i64);
    let mensagem = erro
        .get("message")
        .and_then(Value::as_str)
        .unwrap_or("erro sem mensagem");
    match codigo {
        Some(codigo) => format!("erro JSON-RPC {codigo}: {mensagem}"),
        None => format!("erro JSON-RPC: {mensagem}"),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Ferramenta {
    pub nome: String,
    pub descricao: Option<String>,
    pub esquema: Value,
}

enum MensagemLida {
    Linha(String),
    Erro(String),
    Fim,
}

/// Cliente MCP mínimo: initialize, notifications/initialized, tools/list e tools/call.
pub struct ClienteMcp {
    child: Child,
    /// Canal para a thread que escreve na entrada do servidor.
    entrada: Option<Sender<Vec<u8>>>,
    leitura: Receiver<MensagemLida>,
    cancelar: Cancelar,
    prazo: Duration,
    proximo_id: u64,
    finalizado: bool,
}

impl ClienteMcp {
    pub fn conectar(
        programa: &str,
        argumentos: &[String],
        prazo: Duration,
        cancelar: Cancelar,
    ) -> Result<Self, Erro> {
        let mut comando = Command::new(programa);
        comando
            .args(argumentos)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0);
        let mut child = comando.spawn().map_err(|erro| {
            Erro::Processo(format!("não foi possível iniciar '{programa}': {erro}"))
        })?;
        let Some(stdin) = child.stdin.take() else {
            matar_processo(&mut child);
            return Err(Erro::Processo("stdin do servidor indisponível".into()));
        };
        let Some(stdout) = child.stdout.take() else {
            matar_processo(&mut child);
            return Err(Erro::Processo("stdout do servidor indisponível".into()));
        };
        let (envio_entrada, recepcao_entrada) = mpsc::channel();
        thread::spawn(move || escrever_entrada(stdin, recepcao_entrada));
        let (envio, leitura) = mpsc::channel();
        thread::spawn(move || {
            let mut leitor = BufReader::new(stdout);
            let mut linha = String::new();
            loop {
                linha.clear();
                match leitor.read_line(&mut linha) {
                    Ok(0) => {
                        let _ = envio.send(MensagemLida::Fim);
                        break;
                    }
                    Ok(_) => {
                        if envio.send(MensagemLida::Linha(linha.clone())).is_err() {
                            break;
                        }
                    }
                    Err(erro) => {
                        let _ = envio.send(MensagemLida::Erro(erro.to_string()));
                        break;
                    }
                }
            }
        });
        let mut cliente = Self {
            child,
            entrada: Some(envio_entrada),
            leitura,
            cancelar,
            prazo,
            proximo_id: 1,
            finalizado: false,
        };
        let inicializacao = cliente.requisitar(
            "initialize",
            json!({
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": {
                    "name": "myhttp-mcp-proto",
                    "version": env!("CARGO_PKG_VERSION"),
                },
            }),
        )?;
        if inicializacao
            .get("protocolVersion")
            .and_then(Value::as_str)
            .is_none()
        {
            return Err(Erro::Protocolo(
                "initialize sem protocolVersion na resposta".into(),
            ));
        }
        cliente.notificar("notifications/initialized")?;
        Ok(cliente)
    }

    /// Enfileira a mensagem para a thread de escrita e volta sem esperar a escrita:
    /// quem tem prazo e cancelamento é a espera da resposta. Falha de envio quer
    /// dizer que a thread já terminou (EPIPE, por exemplo); não reprova aqui, porque
    /// a resposta pode já ter chegado. Se não chegar, a leitura reprova.
    fn enviar(&mut self, mensagem: &Value) -> Result<(), Erro> {
        let mut texto = serde_json::to_string(mensagem)
            .map_err(|erro| Erro::Processo(format!("falha ao serializar mensagem: {erro}")))?;
        texto.push('\n');
        let entrada = self
            .entrada
            .as_ref()
            .ok_or_else(|| Erro::Processo("stdin do servidor já fechado".into()))?;
        let _ = entrada.send(texto.into_bytes());
        Ok(())
    }

    fn notificar(&mut self, metodo: &str) -> Result<(), Erro> {
        let mensagem = json!({"jsonrpc": "2.0", "method": metodo});
        let resultado = self.enviar(&mensagem);
        if resultado.is_err() {
            self.matar();
        }
        resultado
    }

    fn requisitar(&mut self, metodo: &str, parametros: Value) -> Result<Value, Erro> {
        let id = self.proximo_id;
        self.proximo_id += 1;
        let mensagem = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": metodo,
            "params": parametros,
        });
        // O prazo é por requisição: cobre a escrita pendente e a espera da resposta.
        let fim = Instant::now() + self.prazo;
        let resultado = match self.enviar(&mensagem) {
            Ok(()) => self.esperar_resposta(id, fim),
            Err(erro) => Err(erro),
        };
        if resultado.is_err() {
            self.matar();
        }
        resultado
    }

    fn esperar_resposta(&self, id: u64, fim: Instant) -> Result<Value, Erro> {
        loop {
            if self.cancelar.cancelado() {
                return Err(Erro::Cancelado);
            }
            let agora = Instant::now();
            if agora >= fim {
                return Err(Erro::Prazo(self.prazo.as_millis() as u64));
            }
            let espera = (fim - agora).min(INTERVALO);
            match self.leitura.recv_timeout(espera) {
                Ok(MensagemLida::Linha(linha)) => {
                    let linha = linha.trim();
                    if linha.is_empty() {
                        continue;
                    }
                    let valor: Value = serde_json::from_str(linha).map_err(|erro| {
                        Erro::Protocolo(format!(
                            "resposta não é JSON ({erro}): {}",
                            resumir(linha, 160)
                        ))
                    })?;
                    let Some(objeto) = valor.as_object() else {
                        return Err(Erro::Protocolo(format!(
                            "mensagem não é objeto JSON: {}",
                            resumir(linha, 160)
                        )));
                    };
                    if objeto.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
                        return Err(Erro::Protocolo("mensagem sem jsonrpc 2.0".into()));
                    }
                    // Requisição ou notificação do servidor (tem 'method') não é resposta.
                    if objeto.get("method").is_some() {
                        continue;
                    }
                    let Some(id_recebido) = objeto.get("id") else {
                        continue;
                    };
                    if id_recebido.as_u64() != Some(id) {
                        continue;
                    }
                    if let Some(erro) = objeto.get("error") {
                        return Err(Erro::Rpc(texto_rpc(erro)));
                    }
                    return objeto.get("result").cloned().ok_or_else(|| {
                        Erro::Protocolo("resposta sem 'result' nem 'error'".into())
                    });
                }
                Ok(MensagemLida::Fim) => {
                    return Err(Erro::Protocolo("o servidor encerrou a saída stdout".into()));
                }
                Ok(MensagemLida::Erro(erro)) => {
                    return Err(Erro::Processo(format!(
                        "falha ao ler a saída do servidor: {erro}"
                    )));
                }
                Err(RecvTimeoutError::Timeout) => continue,
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Erro::Protocolo("leitura do servidor interrompida".into()));
                }
            }
        }
    }

    pub fn listar_ferramentas(&mut self) -> Result<Vec<Ferramenta>, Erro> {
        let mut todas = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..100 {
            let parametros = match &cursor {
                Some(valor) => json!({"cursor": valor}),
                None => json!({}),
            };
            let resultado = self.requisitar("tools/list", parametros)?;
            let Some(ferramentas) = resultado.get("tools").and_then(Value::as_array) else {
                return Err(Erro::Protocolo("tools/list sem a lista 'tools'".into()));
            };
            for item in ferramentas {
                let Some(objeto) = item.as_object() else {
                    return Err(Erro::Protocolo("ferramenta não é objeto JSON".into()));
                };
                let Some(nome) = objeto.get("name").and_then(Value::as_str) else {
                    return Err(Erro::Protocolo("ferramenta sem 'name'".into()));
                };
                let descricao = objeto
                    .get("description")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let esquema = objeto
                    .get("inputSchema")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                todas.push(Ferramenta {
                    nome: nome.to_owned(),
                    descricao,
                    esquema,
                });
            }
            match resultado.get("nextCursor").and_then(Value::as_str) {
                Some(proximo) if !proximo.is_empty() => {
                    if cursor.as_deref() == Some(proximo) {
                        return Err(Erro::Protocolo("tools/list repetiu o cursor".into()));
                    }
                    cursor = Some(proximo.to_owned());
                }
                _ => return Ok(todas),
            }
        }
        Err(Erro::Protocolo("tools/list excedeu 100 páginas".into()))
    }

    pub fn chamar(&mut self, ferramenta: &str, argumentos: Value) -> Result<Value, Erro> {
        let resultado = self.requisitar(
            "tools/call",
            json!({"name": ferramenta, "arguments": argumentos}),
        )?;
        if resultado.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(Erro::Ferramenta(resultado));
        }
        Ok(resultado)
    }

    fn matar(&mut self) {
        if self.finalizado {
            return;
        }
        self.entrada.take();
        matar_processo(&mut self.child);
        self.finalizado = true;
    }

    pub fn fechar(&mut self) {
        if self.finalizado {
            return;
        }
        self.entrada.take();
        let prazo_fim = Instant::now() + Duration::from_millis(200);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => {
                    self.finalizado = true;
                    return;
                }
                Ok(None) if Instant::now() < prazo_fim => {
                    thread::sleep(Duration::from_millis(10));
                }
                _ => break,
            }
        }
        self.matar();
    }
}

impl Drop for ClienteMcp {
    fn drop(&mut self) {
        self.matar();
    }
}

/// Thread de escrita do MCP: escreve uma mensagem por vez. Se o filho para de
/// ler ou sai, a thread termina; quem reprova é a espera da resposta.
fn escrever_entrada(mut stdin: ChildStdin, recepcao: Receiver<Vec<u8>>) {
    for mensagem in recepcao {
        if stdin
            .write_all(&mensagem)
            .and_then(|()| stdin.flush())
            .is_err()
        {
            break;
        }
    }
}

/// Mata o grupo do filho (ele é líder do próprio grupo) e o colhe. O grupo leva
/// também os netos que ainda seguram as pontas dos pipes; o pid do grupo é o do
/// filho mesmo depois de colhido, então o kill do grupo continua valendo.
fn matar_processo(child: &mut Child) {
    // SAFETY: kill só envia um sinal ao grupo; se o grupo já não existe, o erro é ignorado.
    unsafe {
        kill(-(child.id() as i32), SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Lê uma saída inteira numa thread e entrega o resultado por canal, para que
/// quem espera possa desistir no prazo sem fazer `join`.
fn ler_em_thread<L: Read + Send + 'static>(mut leitor: L) -> Receiver<io::Result<Vec<u8>>> {
    let (envio, recepcao) = mpsc::channel();
    thread::spawn(move || {
        let mut buffer = Vec::new();
        let resultado = leitor.read_to_end(&mut buffer).map(|_| buffer);
        let _ = envio.send(resultado);
    });
    recepcao
}

/// Espera um resultado de thread até `fim`, consultando o cancelamento a cada intervalo.
fn esperar_ate<T>(
    recepcao: &Receiver<T>,
    fim: Instant,
    prazo: Duration,
    cancelar: &Cancelar,
) -> Result<T, Erro> {
    loop {
        if cancelar.cancelado() {
            return Err(Erro::Cancelado);
        }
        let agora = Instant::now();
        if agora >= fim {
            return Err(Erro::Prazo(prazo.as_millis() as u64));
        }
        match recepcao.recv_timeout((fim - agora).min(INTERVALO)) {
            Ok(valor) => return Ok(valor),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(Erro::Processo(
                    "thread de leitura encerrou sem resultado".into(),
                ));
            }
        }
    }
}

/// Colhe uma saída do adaptador dentro do prazo da execução. Se ela não fecha
/// (neto que herdou o pipe), mata o grupo e reprova em vez de esperar para sempre.
fn colher(
    recepcao: &Receiver<io::Result<Vec<u8>>>,
    fim: Instant,
    prazo: Duration,
    cancelar: &Cancelar,
    child: &mut Child,
    nome: &str,
) -> Result<Vec<u8>, Erro> {
    let lido =
        esperar_ate(recepcao, fim, prazo, cancelar).inspect_err(|_| matar_processo(child))?;
    lido.map_err(|erro| Erro::Processo(format!("falha ao ler {nome} do adaptador: {erro}")))
}

/// Validação mínima de JSON Schema: type, enum, required, properties e items.
pub fn validar_esquema(esquema: &Value, valor: &Value) -> Result<(), String> {
    validar_em(esquema, valor, "$")
}

fn validar_em(esquema: &Value, valor: &Value, caminho: &str) -> Result<(), String> {
    match esquema {
        Value::Bool(true) => Ok(()),
        Value::Bool(false) => Err(format!("{caminho}: o esquema proíbe qualquer valor")),
        Value::Object(mapa) => {
            if let Some(tipo) = mapa.get("type") {
                let confere = match tipo {
                    Value::String(nome) => combina_tipo(nome, valor),
                    Value::Array(nomes) => nomes
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|nome| combina_tipo(nome, valor)),
                    _ => {
                        return Err(format!("{caminho}: 'type' inválido no esquema"));
                    }
                };
                if !confere {
                    return Err(format!(
                        "{caminho}: tipo esperado {tipo}, recebido {}",
                        tipo_de(valor)
                    ));
                }
            }
            if let Some(Value::Array(opcoes)) = mapa.get("enum")
                && !opcoes.iter().any(|opcao| opcao == valor)
            {
                return Err(format!("{caminho}: valor fora de 'enum'"));
            }
            if let Value::Object(objeto) = valor {
                if let Some(Value::Array(obrigatorios)) = mapa.get("required") {
                    for nome in obrigatorios.iter().filter_map(Value::as_str) {
                        if !objeto.contains_key(nome) {
                            return Err(format!("{caminho}: campo obrigatório '{nome}' ausente"));
                        }
                    }
                }
                if let Some(Value::Object(propriedades)) = mapa.get("properties") {
                    for (nome, esquema_propriedade) in propriedades {
                        if let Some(valor_propriedade) = objeto.get(nome) {
                            validar_em(
                                esquema_propriedade,
                                valor_propriedade,
                                &format!("{caminho}.{nome}"),
                            )?;
                        }
                    }
                }
            }
            if let (Value::Array(itens), Some(esquema_item)) = (valor, mapa.get("items")) {
                for (indice, item) in itens.iter().enumerate() {
                    validar_em(esquema_item, item, &format!("{caminho}[{indice}]"))?;
                }
            }
            Ok(())
        }
        _ => Err(format!("{caminho}: o esquema não é objeto nem booleano")),
    }
}

fn combina_tipo(tipo: &str, valor: &Value) -> bool {
    match tipo {
        "object" => valor.is_object(),
        "array" => valor.is_array(),
        "string" => valor.is_string(),
        "boolean" => valor.is_boolean(),
        "null" => valor.is_null(),
        "number" => valor.is_number(),
        "integer" => {
            valor.as_i64().is_some()
                || valor.as_u64().is_some()
                || valor.as_f64().is_some_and(|numero| numero.fract() == 0.0)
        }
        // Tipo desconhecido não é rejeitado neste subconjunto mínimo.
        _ => true,
    }
}

fn tipo_de(valor: &Value) -> &'static str {
    match valor {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

#[derive(Debug, Clone)]
pub struct Caso {
    pub nome: String,
    pub ferramenta: String,
    pub argumentos: Value,
    pub esperado: Value,
}

#[derive(Debug, Clone)]
pub struct ArquivoCasos {
    pub esquemas: Map<String, Value>,
    pub casos: Vec<Caso>,
}

pub fn carregar_casos(caminho: &Path) -> Result<ArquivoCasos, String> {
    let texto = fs::read_to_string(caminho)
        .map_err(|erro| format!("não foi possível ler {}: {erro}", caminho.display()))?;
    let valor: Value = serde_json::from_str(&texto)
        .map_err(|erro| format!("{} não é JSON válido: {erro}", caminho.display()))?;
    let Some(raiz) = valor.as_object() else {
        return Err(format!("{}: a raiz deve ser um objeto", caminho.display()));
    };
    let esquemas = match raiz.get("esquemas") {
        None => Map::new(),
        Some(Value::Object(mapa)) => mapa.clone(),
        Some(_) => {
            return Err(format!(
                "{}: 'esquemas' deve ser um objeto",
                caminho.display()
            ));
        }
    };
    let Some(lista) = raiz.get("casos").and_then(Value::as_array) else {
        return Err(format!("{}: informe 'casos' como lista", caminho.display()));
    };
    if lista.is_empty() {
        return Err(format!("{}: não há casos", caminho.display()));
    }
    let mut casos = Vec::with_capacity(lista.len());
    for (indice, item) in lista.iter().enumerate() {
        let Some(objeto) = item.as_object() else {
            return Err(format!(
                "{}: caso {} não é objeto",
                caminho.display(),
                indice + 1
            ));
        };
        let ferramenta = objeto
            .get("ferramenta")
            .and_then(Value::as_str)
            .filter(|nome| !nome.is_empty())
            .ok_or_else(|| {
                format!(
                    "{}: caso {} sem 'ferramenta' válida",
                    caminho.display(),
                    indice + 1
                )
            })?
            .to_owned();
        let argumentos = objeto
            .get("argumentos")
            .filter(|valor| valor.is_object())
            .cloned()
            .ok_or_else(|| {
                format!(
                    "{}: caso {} sem 'argumentos' como objeto",
                    caminho.display(),
                    indice + 1
                )
            })?;
        let esperado = objeto
            .get("esperado")
            .cloned()
            .ok_or_else(|| format!("{}: caso {} sem 'esperado'", caminho.display(), indice + 1))?;
        let nome = objeto
            .get("nome")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("caso-{}", indice + 1));
        casos.push(Caso {
            nome,
            ferramenta,
            argumentos,
            esperado,
        });
    }
    Ok(ArquivoCasos { esquemas, casos })
}

#[derive(Debug, Clone)]
pub struct ResultadoCaso {
    pub nome: String,
    pub ferramenta: String,
    pub argumentos: Value,
    pub esperado: Value,
    pub obtido: Option<Value>,
    pub erro: Option<String>,
    pub duracao_ms: u64,
    pub passou: bool,
}

fn resultado_do_caso(
    caso: &Caso,
    resultado: Result<Value, Erro>,
    inicio: Instant,
) -> ResultadoCaso {
    let duracao_ms = inicio.elapsed().as_millis() as u64;
    let (obtido, erro) = match resultado {
        Ok(valor) => (Some(valor), None),
        // isError=true é resultado da ferramenta: passa se igual ao esperado; senão, o motivo aparece.
        Err(Erro::Ferramenta(valor)) => (
            Some(valor),
            Some("a ferramenta retornou isError=true".to_string()),
        ),
        Err(erro) => (None, Some(erro.to_string())),
    };
    let passou = obtido.as_ref() == Some(&caso.esperado);
    let erro = if passou { None } else { erro };
    ResultadoCaso {
        nome: caso.nome.clone(),
        ferramenta: caso.ferramenta.clone(),
        argumentos: caso.argumentos.clone(),
        esperado: caso.esperado.clone(),
        obtido,
        erro,
        duracao_ms,
        passou,
    }
}

/// Executa os casos contra um servidor MCP. Cancelamento é checado antes de cada
/// caso: os casos que sobram não entram na lista de resultados.
pub fn executar_casos_mcp(
    programa: &str,
    argumentos_comando: &[String],
    arquivo: &ArquivoCasos,
    prazo: Duration,
    cancelar: &Cancelar,
) -> Vec<ResultadoCaso> {
    let mut resultados = Vec::new();
    for caso in &arquivo.casos {
        if cancelar.cancelado() {
            break;
        }
        let inicio = Instant::now();
        let resultado = (|| -> Result<Value, Erro> {
            if let Some(esquema) = arquivo.esquemas.get(&caso.ferramenta) {
                validar_esquema(esquema, &caso.argumentos)
                    .map_err(|erro| Erro::Protocolo(format!("esquema: {erro}")))?;
            }
            let mut cliente =
                ClienteMcp::conectar(programa, argumentos_comando, prazo, cancelar.clone())?;
            let ferramentas = cliente.listar_ferramentas()?;
            let Some(ferramenta) = ferramentas
                .iter()
                .find(|ferramenta| ferramenta.nome == caso.ferramenta)
            else {
                return Err(Erro::Protocolo(format!(
                    "ferramenta '{}' não encontrada no servidor",
                    caso.ferramenta
                )));
            };
            if !arquivo.esquemas.contains_key(&caso.ferramenta) {
                validar_esquema(&ferramenta.esquema, &caso.argumentos)
                    .map_err(|erro| Erro::Protocolo(format!("esquema: {erro}")))?;
            }
            let resposta = cliente.chamar(&caso.ferramenta, caso.argumentos.clone())?;
            cliente.fechar();
            Ok(resposta)
        })();
        resultados.push(resultado_do_caso(caso, resultado, inicio));
    }
    resultados
}

/// Executa os casos contra um adaptador de função. Mesma regra de cancelamento de
/// `executar_casos_mcp`.
pub fn executar_casos_funcao(
    programa: &str,
    argumentos_comando: &[String],
    arquivo: &ArquivoCasos,
    prazo: Duration,
    cancelar: &Cancelar,
) -> Vec<ResultadoCaso> {
    let mut resultados = Vec::new();
    for caso in &arquivo.casos {
        if cancelar.cancelado() {
            break;
        }
        let inicio = Instant::now();
        let resultado = (|| -> Result<Value, Erro> {
            if let Some(esquema) = arquivo.esquemas.get(&caso.ferramenta) {
                validar_esquema(esquema, &caso.argumentos)
                    .map_err(|erro| Erro::Protocolo(format!("esquema: {erro}")))?;
            }
            let entrada = json!({
                "ferramenta": caso.ferramenta,
                "argumentos": caso.argumentos,
            });
            executar_funcao(programa, argumentos_comando, &entrada, prazo, cancelar)
        })();
        resultados.push(resultado_do_caso(caso, resultado, inicio));
    }
    resultados
}

/// Executa um adaptador que lê `{ferramenta, argumentos}` como JSON e escreve JSON.
///
/// O adaptador é líder do próprio grupo de processos. O prazo é um só para a
/// escrita da entrada, a espera do processo e a leitura das saídas; se algo
/// estourar ou for cancelado, o grupo inteiro é morto.
pub fn executar_funcao(
    programa: &str,
    argumentos_comando: &[String],
    entrada: &Value,
    prazo: Duration,
    cancelar: &Cancelar,
) -> Result<Value, Erro> {
    let entrada = serde_json::to_vec(entrada)
        .map_err(|erro| Erro::Processo(format!("falha ao serializar entrada: {erro}")))?;
    let mut comando = Command::new(programa);
    comando
        .args(argumentos_comando)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    let mut child = comando
        .spawn()
        .map_err(|erro| Erro::Processo(format!("não foi possível iniciar '{programa}': {erro}")))?;
    let fim = Instant::now() + prazo;
    let Some(mut stdin) = child.stdin.take() else {
        matar_processo(&mut child);
        return Err(Erro::Processo("stdin do adaptador indisponível".into()));
    };
    let Some(stdout) = child.stdout.take() else {
        matar_processo(&mut child);
        return Err(Erro::Processo("stdout do adaptador indisponível".into()));
    };
    let Some(stderr) = child.stderr.take() else {
        matar_processo(&mut child);
        return Err(Erro::Processo("stderr do adaptador indisponível".into()));
    };
    // Escrita em thread própria, sem prazo próprio: se o adaptador não lê, a espera
    // do processo abaixo estoura e mata o grupo, o que fecha o pipe e destrava a thread.
    // Erro de escrita não reprova (adaptador que responde e sai sem ler dá EPIPE):
    // quem decide é o status do processo e a saída.
    thread::spawn(move || {
        let _ = stdin.write_all(&entrada).and_then(|()| stdin.flush());
    });
    let recepcao_saida = ler_em_thread(stdout);
    let recepcao_erro = ler_em_thread(stderr);
    let situacao = loop {
        if cancelar.cancelado() {
            matar_processo(&mut child);
            return Err(Erro::Cancelado);
        }
        if Instant::now() >= fim {
            matar_processo(&mut child);
            return Err(Erro::Prazo(prazo.as_millis() as u64));
        }
        match child.try_wait() {
            Ok(Some(situacao)) => break situacao,
            Ok(None) => thread::sleep(INTERVALO),
            Err(erro) => {
                matar_processo(&mut child);
                return Err(Erro::Processo(format!(
                    "falha ao aguardar o adaptador: {erro}"
                )));
            }
        }
    };
    let saida = colher(&recepcao_saida, fim, prazo, cancelar, &mut child, "saída")?;
    let erros = colher(&recepcao_erro, fim, prazo, cancelar, &mut child, "erro")?;
    if !situacao.success() {
        let texto_saida = String::from_utf8_lossy(&saida);
        let texto_erro = String::from_utf8_lossy(&erros);
        let detalhe = if texto_erro.trim().is_empty() {
            texto_saida.trim()
        } else {
            texto_erro.trim()
        };
        return Err(Erro::Processo(format!(
            "adaptador terminou com {situacao}: {}",
            resumir(detalhe, 300)
        )));
    }
    serde_json::from_slice(&saida).map_err(|erro| {
        Erro::Protocolo(format!(
            "saída do adaptador não é JSON ({erro}): {}",
            resumir(&String::from_utf8_lossy(&saida), 160)
        ))
    })
}
