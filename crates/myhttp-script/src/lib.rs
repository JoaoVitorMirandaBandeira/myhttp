//! Execução isolada de scripts antes e depois de uma requisição.

mod engine;

pub use engine::run;

use std::{fmt, time::Duration};

/// Controles da janela. A validação na atribuição preserva a linha do erro e
/// interrompe o script antes das gravações seguintes.
pub struct Hooks {
    pub cancelled: Box<dyn Fn() -> bool>,
    pub variable_error: fn(&str) -> Option<String>,
}

impl Default for Hooks {
    fn default() -> Self {
        Self {
            cancelled: Box::new(|| false),
            variable_error: |_| None,
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub enum Body {
    #[default]
    Absent,
    /// Corpo JSON: vira objeto quando o texto é JSON válido, e texto nos outros casos.
    Json(String),
    /// Corpo de texto: sempre texto, mesmo que o conteúdo pareça JSON.
    Text(String),
    /// Corpo que o script não vê, com o motivo em texto.
    Unavailable(String),
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ScriptRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Body,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct ScriptResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub text: String,
    pub tempo: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout: Duration,
    pub memory_bytes: usize,
    pub stack_bytes: usize,
    pub max_logs: usize,
    pub max_tests: usize,
    /// Tamanho máximo de cada linha de log e de cada nome de teste em UTF-8.
    pub max_entry_bytes: usize,
    /// Quantos valores intermediários o motor guarda para a máscara. Passando disso, o script
    /// falha: um valor que não ficou guardado não poderia ser mascarado.
    pub max_discarded: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(5),
            memory_bytes: 32 * 1024 * 1024,
            stack_bytes: 512 * 1024,
            max_logs: 100,
            max_tests: 100,
            max_entry_bytes: 4096,
            max_discarded: 1000,
        }
    }
}

#[derive(PartialEq, Eq)]
pub struct Test {
    pub name: String,
    pub passed: bool,
}

pub struct ScriptError {
    pub message: String,
    /// Primeira linha = 1. Ausente quando o motor não fornece localização.
    pub line: Option<usize>,
}

#[derive(Default)]
pub struct Outcome {
    /// Mudanças finais por nome, em ordem alfabética. None indica remoção.
    pub env: Vec<(String, Option<String>)>,
    /// Valores que não são mudanças: o envio não os grava. Só servem para mascarar o que o script
    /// registrou ou deixou na mensagem de erro. Entram aqui os valores que um "antes" escreveu
    /// antes de falhar, e os que foram sobrescritos, restaurados ou apagados depois de gravados,
    /// em qualquer fase.
    pub discarded: Vec<(String, String)>,
    /// Nomes cuja gravação final é igual ao valor que o `env` recebido já tinha, em ordem
    /// alfabética. Não são mudanças para `env`, mas quem chama pode precisar delas: um valor que
    /// veio de uma extração, por exemplo, não está no ambiente de verdade.
    pub restored: Vec<String>,
    pub request: Option<ScriptRequest>,
    pub logs: Vec<String>,
    pub logs_truncated: bool,
    pub tests: Vec<Test>,
    pub tests_truncated: bool,
    pub error: Option<ScriptError>,
}

// Mesmo nomes de testes e mensagens de erro podem conter credenciais.
macro_rules! debug_identity {
    ($($ty:ident),*) => {$(
        impl fmt::Debug for $ty {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.debug_struct(stringify!($ty)).finish_non_exhaustive()
            }
        }
    )*};
}
debug_identity!(
    Body,
    ScriptRequest,
    ScriptResponse,
    Test,
    ScriptError,
    Outcome
);

/// Executa antes da resolução de variáveis. Em caso de erro, descarta as mudanças.
pub fn run_before(
    script: &str,
    env: &[(String, String)],
    req: &ScriptRequest,
    limits: Limits,
) -> Outcome {
    engine::run(script, env, req, None, limits, Hooks::default())
}

/// Mantém as mudanças já feitas no ambiente mesmo em caso de erro.
pub fn run_after(
    script: &str,
    env: &[(String, String)],
    req: &ScriptRequest,
    res: &ScriptResponse,
    limits: Limits,
) -> Outcome {
    engine::run(script, env, req, Some(res), limits, Hooks::default())
}
