use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::Instant,
};

use myhttp_core::{FAKE_KEYS, FakeKind};
use rquickjs::{
    Array, CatchResultExt, CaughtError, Context, Ctx, Exception, Function, IntoJs, Object, Result,
    Runtime, context::EvalOptions, convert::List, promise::PromiseHookType,
};

use crate::{Body, Hooks, Limits, Outcome, ScriptError, ScriptRequest, ScriptResponse, Test};

#[derive(Default)]
struct Output {
    changes: BTreeMap<String, Option<String>>,
    /// Valores gravados e depois sobrescritos, restaurados ou apagados. Não são mudanças.
    discarded: BTreeSet<(String, String)>,
    /// Nomes cuja gravação final é igual ao valor inicial. Sempre disjuntos de `changes`.
    restored: BTreeSet<String>,
    /// Bytes das mudanças pendentes e dos descartados, somados. Um valor descartado continua
    /// contando até o fim do script, para que o limite de memória valha também para ele.
    bytes: usize,
    outcome: Outcome,
}

impl Output {
    fn record(&mut self, mut text: String, passed: Option<bool>, limits: Limits) {
        let end = text.floor_char_boundary(limits.max_entry_bytes);
        let cut = end < text.len();
        text.truncate(end);
        text.shrink_to_fit();
        let out = &mut self.outcome;
        if let Some(passed) = passed {
            // Só um teste perdido pelo limite conta; um nome cortado ainda está registrado.
            out.tests_truncated |= out.tests.len() >= limits.max_tests;
            if out.tests.len() < limits.max_tests {
                out.tests.push(Test { name: text, passed });
            }
        } else {
            out.logs_truncated |= cut || out.logs.len() >= limits.max_logs;
            if out.logs.len() < limits.max_logs {
                out.logs.push(text);
            }
        }
    }
}

/// Executa com cancelamento e validação do aplicativo. A resposta distingue
/// o script de depois, que conserva as gravações anteriores a um erro.
pub fn run(
    script: &str,
    env: &[(String, String)],
    req: &ScriptRequest,
    res: Option<&ScriptResponse>,
    limits: Limits,
    hooks: Hooks,
) -> Outcome {
    let output = Rc::new(RefCell::new(Output::default()));
    let result = execute(script, env, req, res, limits, hooks, output.clone());
    let Output {
        changes,
        discarded,
        restored,
        mut outcome,
        ..
    } = output.take();
    match result {
        Ok(request) => outcome.request = request,
        Err(error) => outcome.error = Some(error),
    }
    let mut discarded: Vec<(String, String)> = discarded.into_iter().collect();
    if outcome.error.is_none() || res.is_some() {
        outcome.env = changes.into_iter().collect();
        outcome.restored = restored.into_iter().collect();
    } else {
        // Um "antes" que falhou não grava nada, mas o valor escrito pode ter ido aos registros.
        discarded.extend(
            changes
                .into_iter()
                .filter_map(|(name, value)| Some((name, value?))),
        );
    }
    outcome.discarded = discarded;
    outcome
}

fn execute(
    script: &str,
    env: &[(String, String)],
    req: &ScriptRequest,
    res: Option<&ScriptResponse>,
    limits: Limits,
    hooks: Hooks,
    output: Rc<RefCell<Output>>,
) -> std::result::Result<Option<ScriptRequest>, ScriptError> {
    let start = Instant::now();
    let memory_error = |_| ScriptError {
        message: "Limite de memória excedido.".into(),
        line: None,
    };
    let runtime = Runtime::new().map_err(memory_error)?;
    runtime.set_memory_limit(limits.memory_bytes.max(1));
    runtime.set_max_stack_size(limits.stack_bytes.max(1));
    runtime.set_interrupt_handler(Some(Box::new(move || {
        (hooks.cancelled)() || start.elapsed() >= limits.timeout
    })));
    let context = Context::full(&runtime).map_err(memory_error)?;

    // Uma promessa pode ficar pendente sem enfileirar trabalho nem ser o último valor.
    let pending = Rc::new(Cell::new(0usize));
    let line = Rc::new(Cell::new(None));
    let count = pending.clone();
    let location = line.clone();
    runtime.set_promise_hook(Some(Box::new(move |ctx, event, _, _| match event {
        PromiseHookType::Init => {
            if count.get() == 0 {
                location.set(
                    Exception::from_message(ctx, "")
                        .ok()
                        .and_then(|e| script_line(&e)),
                );
            }
            count.set(count.get() + 1);
        }
        PromiseHookType::Resolve => count.set(count.get().saturating_sub(1)),
        _ => {}
    })));

    let result = context.with(|ctx| {
        let evaluate = || -> Result<_> {
            let finish = install(&ctx, env, req, res, limits, hooks.variable_error, output)?;
            let mut options = EvalOptions::default();
            options.filename = Some("script.js".into());
            ctx.eval_with_options::<(), _>(script, options)?;
            if res.is_some() {
                return Ok(None);
            }
            changed_request(&finish, req, limits)
        };
        evaluate().catch(&ctx).map_err(script_error)
    });
    if start.elapsed() >= limits.timeout {
        // Para um laço vazio, o QuickJS pode indicar 1:1 mesmo após linhas em branco.
        let mut line = result.err().and_then(|e| e.line);
        if line == Some(1) {
            line = script
                .lines()
                .position(|s| !s.trim().is_empty())
                .map(|i| i + 1);
        }
        return Err(ScriptError {
            message: "Tempo limite do script excedido.".into(),
            line,
        });
    }
    let request = result?;
    if pending.get() != 0 || runtime.is_job_pending() {
        return Err(ScriptError {
            message:
                "Promessa pendente ou rejeitada. Scripts são síncronos e não aguardam async/await."
                    .into(),
            line: line.get(),
        });
    }
    Ok(request)
}

fn script_line(error: &Exception<'_>) -> Option<usize> {
    error.stack()?.lines().find_map(|frame| {
        let (_, location) = frame.split_once("script.js:")?;
        location.split([':', ')']).next()?.parse().ok()
    })
}

fn script_error(error: CaughtError<'_>) -> ScriptError {
    let (message, line) = match error {
        CaughtError::Exception(e) => (e.message(), script_line(&e)),
        CaughtError::Value(v) => (v.as_string().and_then(|s| s.to_string().ok()), None),
        CaughtError::Error(_) => (None, None),
    };
    let message = match message.as_deref() {
        Some("out of memory") => "Limite de memória excedido.".into(),
        Some("Maximum call stack size exceeded") => "Limite de pilha excedido.".into(),
        Some(text) => text.to_owned(),
        None => "Não foi possível executar o script.".into(),
    };
    ScriptError { message, line }
}

fn pairs(rows: &[(String, String)]) -> Vec<List<(&String, &String)>> {
    rows.iter().map(|(k, v)| List((k, v))).collect()
}

fn install<'js>(
    ctx: &Ctx<'js>,
    env: &[(String, String)],
    req: &ScriptRequest,
    res: Option<&ScriptResponse>,
    limits: Limits,
    variable_error: fn(&str) -> Option<String>,
    output: Rc<RefCell<Output>>,
) -> Result<Function<'js>> {
    let faker = Object::new(ctx.clone())?;
    for key in FAKE_KEYS {
        faker.set(
            key.name,
            Function::new(ctx.clone(), move |ctx: Ctx<'js>| {
                let text = key.generate();
                match key.kind {
                    FakeKind::Text => text.into_js(&ctx),
                    FakeKind::Number | FakeKind::Boolean => ctx.json_parse(text),
                }
            })?,
        )?;
    }

    let records = output.clone();
    let record = Function::new(ctx.clone(), move |text: String, passed: Option<bool>| {
        records.borrow_mut().record(text, passed, limits);
    })?;
    // O mesmo texto JS pode ser compartilhado por muitas chaves. Limite também as cópias em Rust.
    let change = Function::new(
        ctx.clone(),
        move |ctx: Ctx<'js>, key: String, value: Option<String>, restored: bool| {
            if let Some(message) = variable_error(&key) {
                return Err(Exception::throw_message(&ctx, &message));
            }
            if value
                .as_deref()
                .is_some_and(|v| v.contains("myhttp-secret://"))
            {
                return Err(Exception::throw_message(
                    &ctx,
                    "Não é permitido gravar uma referência de segredo no ambiente.",
                ));
            }
            let mut out = output.borrow_mut();
            // Bytes da mudança pendente de mesmo nome, que este ajuste troca ou apaga.
            let pending = out
                .changes
                .get(&key)
                .map_or(0, |v| key.len() + v.as_ref().map_or(0, String::len));
            // O valor que este ajuste substitui ou remove vira descartado, para a máscara. Vazio
            // ou igual ao novo não precisa de máscara.
            let replaced = out
                .changes
                .get(&key)
                .cloned()
                .flatten()
                .filter(|old| !old.is_empty() && value.as_deref() != Some(old.as_str()));
            let discard = replaced.map(|old| (key.clone(), old));
            // Um par já descartado antes não conta de novo.
            let discard_new = discard
                .as_ref()
                .is_some_and(|pair| !out.discarded.contains(pair));
            // Se o valor vira descartado, seus bytes continuam contados; senão saem da conta.
            let kept = if discard_new { 0 } else { pending };
            let pending_new = if restored {
                0
            } else {
                key.len() + value.as_ref().map_or(0, String::len)
            };
            let bytes = out.bytes - kept + pending_new;
            // Os dois limites são checados antes de qualquer alteração: quando estouram, o script
            // falha com o valor anterior intacto e nenhum valor **já gravado** fica sem máscara.
            if discard_new && out.discarded.len() >= limits.max_discarded {
                return Err(Exception::throw_message(
                    &ctx,
                    "Limite de valores intermediários excedido.",
                ));
            }
            if bytes > limits.memory_bytes {
                return Err(Exception::throw_message(
                    &ctx,
                    "Limite de memória excedido.",
                ));
            }
            out.bytes = bytes;
            if let Some(pair) = discard.filter(|_| discard_new) {
                out.discarded.insert(pair);
            }
            // Só o estado final conta: uma gravação igual ao valor inicial marca o nome; qualquer
            // outra gravação, ou um `delete` de nome que não existia, o desmarca.
            if restored && value.is_some() {
                out.restored.insert(key.clone());
            } else {
                out.restored.remove(&key);
            }
            if restored {
                out.changes.remove(&key);
            } else {
                out.changes.insert(key, value);
            }
            Ok(())
        },
    )?;
    let (body, json, reason) = match &req.body {
        Body::Absent => (None, false, None),
        Body::Json(text) => (Some(text), true, None),
        Body::Text(text) => (Some(text), false, None),
        Body::Unavailable(reason) => (None, false, Some(reason)),
    };
    let request = List((
        &req.method,
        &req.url,
        pairs(&req.headers),
        body,
        reason,
        json,
    ));
    let response = res.map(|r| List((r.status, pairs(&r.headers), &r.text, r.tempo)));
    let init: Function = ctx.eval(include_str!("prelude.js"))?;
    init.call((pairs(env), request, response, faker, record, change))
}

fn changed_request(
    finish: &Function<'_>,
    req: &ScriptRequest,
    limits: Limits,
) -> Result<Option<ScriptRequest>> {
    let List((method, url, rows, body)): List<(String, String, Array, Option<String>)> =
        finish.call(())?;
    let mut headers = Vec::new();
    let mut remaining = limits.memory_bytes;
    for row in rows.iter::<List<(String, String)>>() {
        let List((name, text)) = row?;
        remaining = remaining
            .checked_sub(name.len() + text.len())
            .ok_or_else(|| Exception::throw_message(finish.ctx(), "Limite de memória excedido."))?;
        headers.push((name, text));
    }
    let body = match req.body {
        Body::Unavailable(_) => req.body.clone(),
        Body::Json(_) => body.map_or(Body::Absent, Body::Json),
        // Sem corpo antes, o texto vira de texto; a janela decide pelo conteúdo.
        Body::Absent | Body::Text(_) => body.map_or(Body::Absent, Body::Text),
    };
    let request = ScriptRequest {
        method,
        url,
        headers,
        body,
    };
    Ok((&request != req).then_some(request))
}
