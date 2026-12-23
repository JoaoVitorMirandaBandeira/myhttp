//! Comando `run`: lê plano e dados, executa com o `myhttp-runner` e publica os resultados.

use std::fs::{File, Metadata, OpenOptions};
use std::io::Write;
use std::os::fd::AsFd;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::ArgMatches;
use myhttp_core::Workspace;
use myhttp_runner::{
    DataError, DataSet, ErrorPolicy, HttpSender, Plan, Report, Review, StepStatus, VariableOrigin,
    review, run,
};
use myhttp_secrets::SecretResolver;
use myhttp_transport::CancelHandle;
use serde_json::Value;
use tokio::signal::unix::{SignalKind, signal};

use crate::junit::to_junit;
use crate::{
    build_transport_options, find_environment, format_transport_error, one_line,
    require_workspace_path,
};

const PASSED: u8 = 0;
const FAILED: u8 = 1;
const INVALID: u8 = 2;
const CANCELLED: u8 = 130;

pub fn execute(root: &ArgMatches, options: &ArgMatches) -> ExitCode {
    ExitCode::from(try_execute(root, options).unwrap_or_else(|error| {
        eprintln!("{error}");
        INVALID
    }))
}

/// Um `Err` é sempre problema de uso, plano ou arquivo.
fn try_execute(root: &ArgMatches, options: &ArgMatches) -> Result<u8, String> {
    let workspace_path = require_workspace_path(root)?;
    let workspace = Workspace::load(workspace_path).map_err(|error| error.to_string())?;
    let plan_path = options
        .get_one::<PathBuf>("plan")
        .expect("plano é obrigatório");
    let mut plan = read_plan(plan_path)?;
    let data_path = options.get_one::<PathBuf>("data");
    if let Some(path) = data_path {
        plan.data = Some(read_data(path)?);
    }
    if let Some(wanted) = options.get_one::<String>("environment") {
        plan.environment = find_environment(&workspace, wanted)?;
    }
    // Valida o plano antes de abrir os relatórios e de resolver qualquer credencial.
    let reviewed = review(&plan, &workspace).map_err(|error| error.to_string())?;
    if options.get_flag("review") {
        print(&describe(&reviewed));
        let problem = reviewed.steps.iter().any(|step| step.problem.is_some());
        return Ok(if problem { INVALID } else { PASSED });
    }

    let mut protected = vec![workspace_path, plan_path.as_path()];
    protected.extend(data_path.map(PathBuf::as_path));
    let [json, junit] = open_reports(
        ["report-json", "report-junit"].map(|name| options.get_one::<PathBuf>(name)),
        &protected,
    )?;
    let resolver = SecretResolver::system().map_err(|error| error.to_string())?;
    let sender = HttpSender::new(build_transport_options(options))
        .map_err(|error| format_transport_error(&error))?;
    let cancel = CancelHandle::new();
    cancel_on_interrupt(cancel.clone())?;
    let report =
        run(&plan, &workspace, &resolver, &sender, &cancel).map_err(|error| error.to_string())?;

    let mut written = Ok(());
    if let Some(file) = json {
        let encoded = serde_json::to_string_pretty(&report).map_err(|error| error.to_string())?;
        written = written.and(write_report(file, &encoded));
    }
    if let Some(file) = junit {
        written = written.and(write_report(file, &to_junit(&report)));
    }
    print(&summarize(&report));
    if let Err(error) = &written {
        eprintln!("Não foi possível gravar o relatório: {error}");
    }

    let failed = report
        .iterations
        .iter()
        .flat_map(|iteration| &iteration.steps)
        .any(|step| step.status == StepStatus::Failed);
    Ok(if report.cancelled {
        CANCELLED
    } else if written.is_err() {
        INVALID
    } else if failed {
        FAILED
    } else {
        PASSED
    })
}

/// As mensagens citam só a posição: o conteúdo do plano pode ter credenciais.
fn read_plan(path: &Path) -> Result<Plan, String> {
    let bytes =
        std::fs::read(path).map_err(|error| format!("Não foi possível ler o plano: {error}"))?;
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    let invalid = |error: serde_json::Error| {
        format!(
            "O plano tem JSON inválido ou campos incompatíveis (linha {}, coluna {}).",
            error.line(),
            error.column()
        )
    };
    let plan: Plan = serde_json::from_slice(bytes).map_err(invalid)?;
    let written: Value = serde_json::from_slice(bytes).map_err(invalid)?;
    let understood = serde_json::to_value(&plan).map_err(|error| error.to_string())?;
    match unknown_field(&written, &understood) {
        Some(field) => Err(format!("Campo desconhecido no plano: {}.", one_line(field))),
        None => Ok(plan),
    }
}

/// Primeiro campo que a leitura do `Plan` ignorou. Sem isto, um nome digitado errado deixaria
/// de verificar algo sem avisar.
fn unknown_field<'a>(written: &'a Value, understood: &Value) -> Option<&'a str> {
    match (written, understood) {
        (Value::Object(written), Value::Object(understood)) => {
            written
                .iter()
                .find_map(|(name, value)| match understood.get(name) {
                    Some(understood) => unknown_field(value, understood),
                    None => {
                        // As listas vazias de uma etapa não são serializadas.
                        let omitted = matches!(name.as_str(), "assertions" | "extractions")
                            && understood.contains_key("request_id")
                            && value.as_array().is_some_and(Vec::is_empty);
                        (!omitted).then_some(name)
                    }
                })
        }
        (Value::Array(written), Value::Array(understood)) => written
            .iter()
            .zip(understood)
            .find_map(|(written, understood)| unknown_field(written, understood)),
        _ => None,
    }
}

fn read_data(path: &Path) -> Result<DataSet, String> {
    let extension = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    let parse: fn(&[u8]) -> Result<DataSet, DataError> = match extension.as_deref() {
        Some("csv") => DataSet::from_csv,
        Some("json") => DataSet::from_json,
        _ => return Err("O arquivo de dados deve terminar em .csv ou .json.".into()),
    };
    let bytes = std::fs::read(path)
        .map_err(|error| format!("Não foi possível ler o arquivo de dados: {error}"))?;
    parse(&bytes).map_err(|error| error.to_string())
}

/// Abre os relatórios antes do primeiro envio. Um destino existente precisa ser arquivo regular.
/// Só esvazia os arquivos depois de confirmar que nenhum é o workspace, o plano, os dados, a saída
/// do comando ou o outro relatório, mesmo por link ou outro caminho.
fn open_reports(
    paths: [Option<&PathBuf>; 2],
    protected: &[&Path],
) -> Result<[Option<File>; 2], String> {
    let failed = |error: std::io::Error| format!("Não foi possível abrir o relatório: {error}");
    let identity = |metadata: &Metadata| (metadata.dev(), metadata.ino());
    let mut taken = protected
        .iter()
        .map(|path| std::fs::metadata(path).map(|metadata| identity(&metadata)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(failed)?;
    // Redirecionados para um arquivo, o stdout e o stderr também não podem ser esvaziados.
    for output in [std::io::stdout().as_fd(), std::io::stderr().as_fd()] {
        let output = File::from(output.try_clone_to_owned().map_err(failed)?);
        taken.push(identity(&output.metadata().map_err(failed)?));
    }
    let mut files = [None, None];
    for (slot, path) in files.iter_mut().zip(paths) {
        let Some(path) = path else { continue };
        // Verificado antes de abrir: abrir um pipe nomeado sem leitor bloqueia.
        if std::fs::metadata(path).is_ok_and(|metadata| !metadata.is_file()) {
            return Err("O destino de um relatório precisa ser um arquivo regular.".into());
        }
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path)
            .map_err(failed)?;
        let opened = identity(&file.metadata().map_err(failed)?);
        if taken.contains(&opened) {
            return Err("Um relatório não pode sobrescrever o workspace, o plano, os dados, a saída do comando ou o outro relatório.".into());
        }
        taken.push(opened);
        *slot = Some(file);
    }
    for file in files.iter().flatten() {
        file.set_len(0).map_err(failed)?;
    }
    Ok(files)
}

fn write_report(mut file: File, content: &str) -> std::io::Result<()> {
    file.write_all(content.as_bytes())
}

/// O primeiro Ctrl+C cancela a execução e deixa gravar os relatórios. O segundo encerra na hora,
/// caso algo que não observa o cancelamento, como o cofre, esteja esperando.
fn cancel_on_interrupt(cancel: CancelHandle) -> Result<(), String> {
    let failed = |error: std::io::Error| format!("Não foi possível tratar o Ctrl+C: {error}");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(failed)?;
    // Registrado aqui, antes do primeiro envio.
    let mut interrupts = {
        let _guard = runtime.enter();
        signal(SignalKind::interrupt()).map_err(failed)?
    };
    std::thread::spawn(move || {
        runtime.block_on(async {
            interrupts.recv().await;
            cancel.cancel();
            interrupts.recv().await;
            std::process::exit(CANCELLED.into());
        })
    });
    Ok(())
}

/// Uma saída fechada, como em `| head`, não muda o código de saída.
fn print(text: &str) {
    let _ = std::io::stdout().write_all(text.as_bytes());
}

fn summarize(report: &Report) -> String {
    let mut lines = Vec::new();
    let (mut sent, mut failed, mut skipped) = (0, 0, 0);
    for iteration in &report.iterations {
        lines.push(format!("Iteração {}", iteration.number));
        for (index, step) in iteration.steps.iter().enumerate() {
            let status = match step.status {
                StepStatus::Sent => {
                    sent += 1;
                    "OK"
                }
                StepStatus::Failed => {
                    failed += 1;
                    "FALHOU"
                }
                StepStatus::NotExecuted => {
                    skipped += 1;
                    "NÃO EXECUTADA"
                }
            };
            let mut line = format!("  {}. {status} · {}", index + 1, one_line(&step.name));
            if let (Some(code), Some(latency)) = (step.http_status, step.latency_ms) {
                line.push_str(&format!(" · HTTP {code} · {latency} ms"));
            }
            lines.push(line);
            lines.extend(
                step.failure_messages()
                    .iter()
                    .map(|message| format!("     {}", one_line(message))),
            );
            let scripts = [&step.script_before, &step.script_after];
            let (passed, total) = scripts
                .into_iter()
                .flatten()
                .flat_map(|script| &script.tests)
                .fold((0, 0), |(passed, total), test| {
                    (passed + usize::from(test.passed), total + 1)
                });
            if total > 0 {
                lines.push(format!("     testes: {passed} de {total} atendido(s)."));
            }
        }
    }
    lines.push(format!(
        "Resultado: {sent} com sucesso, {failed} com falha, {skipped} não executada(s)."
    ));
    if report.cancelled {
        lines.push("Execução cancelada.".into());
    }
    lines.join("\n") + "\n"
}

/// Mostra os nomes das variáveis, nunca os valores.
fn describe(review: &Review) -> String {
    let policy = match review.on_error {
        ErrorPolicy::Stop => "parar",
        ErrorPolicy::Continue => "continuar",
    };
    let mut lines = vec![format!(
        "Revisão, nada foi enviado. Ambiente: {} · em caso de erro: {policy} · {} iteração(ões).",
        one_line(review.environment.as_deref().unwrap_or("nenhum")),
        review.iterations
    )];
    for (index, step) in review.steps.iter().enumerate() {
        lines.push(format!(
            "{}. {} {} · {} [{}]",
            index + 1,
            one_line(&step.method),
            one_line(&step.url),
            one_line(&step.name),
            one_line(&step.request_id)
        ));
        if !step.variables.is_empty() {
            let variables: Vec<String> = step
                .variables
                .iter()
                .map(|variable| {
                    let origin = match variable.origin {
                        VariableOrigin::Data => "dados",
                        VariableOrigin::Extraction => "extração",
                        VariableOrigin::Request => "requisição",
                        VariableOrigin::Environment => "ambiente",
                        VariableOrigin::Folder => "pasta",
                        VariableOrigin::Collection => "coleção",
                    };
                    let rows: Vec<String> =
                        variable.missing_rows.iter().map(usize::to_string).collect();
                    let missing = match rows.as_slice() {
                        [] => String::new(),
                        [row] => format!("; ausente na iteração {row}"),
                        rows => format!("; ausente nas iterações {}", rows.join(", ")),
                    };
                    format!("{} ({origin}{missing})", one_line(&variable.name))
                })
                .collect();
            lines.push(format!("   variáveis: {}", variables.join(", ")));
        }
        if let Some(problem) = &step.problem {
            lines.push(format!("   problema: {}", one_line(problem)));
        }
    }
    if !review.data_columns.is_empty() {
        lines.push(format!(
            "Colunas dos dados: {}",
            one_line(&review.data_columns.join(", "))
        ));
    }
    lines.join("\n") + "\n"
}
