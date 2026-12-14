use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use myhttp_core::{
    ImportedItem, Migration, SaveError, Workspace, import_postman, migrate_workspace,
};
use myhttp_transport::{
    CancelHandle, DEFAULT_MAX_REDIRECTS, HttpRuntime, RedirectPolicy, TransportClient,
    TransportError, TransportOptions,
};
use serde::Serialize;

#[derive(Serialize)]
struct SendMetadata<'a> {
    status: u16,
    version: &'a str,
    elapsed_ms: u64,
    ttfb_ms: u64,
    header_count: usize,
    body_bytes: usize,
    redirects: usize,
    content_type: Option<&'a str>,
    auth_challenge: bool,
}

fn command() -> Command {
    Command::new("myhttp-engine")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Migração, importação e execução de requisições do workspace")
        .subcommand_required(true)
        .arg(
            Arg::new("workspace")
                .long("workspace")
                .value_name("ARQUIVO")
                .value_parser(value_parser!(PathBuf))
                .required(true),
        )
        .subcommand(
            Command::new("import-postman")
                .about("Cria um workspace v2 a partir de uma coleção ou ambiente do Postman.")
                .arg(
                    Arg::new("source")
                        .value_name("POSTMAN_JSON")
                        .value_parser(value_parser!(PathBuf))
                        .required(true),
                ),
        )
        .subcommand(Command::new("inspect").about("Valida o formato sem gravar ou enviar tráfego."))
        .subcommand(
            Command::new("migrate").about("Migra do formato v1 para v2 e guarda um backup."),
        )
        .subcommand(
            Command::new("check")
                .about("Prepara a requisição e mostra apenas metadados.")
                .arg(Arg::new("request-id").required(true)),
        )
        .subcommand(
            Command::new("send")
                .about("Envia a requisição preparada usando o motor HTTP em Rust.")
                .arg(Arg::new("request-id").required(true))
                .arg(
                    Arg::new("timeout-ms")
                        .long("timeout-ms")
                        .value_name("MS")
                        .value_parser(value_parser!(u64)),
                )
                .arg(
                    Arg::new("connect-timeout-ms")
                        .long("connect-timeout-ms")
                        .value_name("MS")
                        .value_parser(value_parser!(u64)),
                )
                .arg(
                    Arg::new("max-body-bytes")
                        .long("max-body-bytes")
                        .value_name("BYTES")
                        .value_parser(value_parser!(usize)),
                )
                .arg(
                    Arg::new("follow-redirects")
                        .long("follow-redirects")
                        .action(ArgAction::SetTrue),
                )
                .arg(
                    Arg::new("max-redirects")
                        .long("max-redirects")
                        .value_name("N")
                        .value_parser(value_parser!(usize)),
                )
                .arg(Arg::new("json").long("json").action(ArgAction::SetTrue)),
        )
}

fn build_transport_options(options: &ArgMatches) -> TransportOptions {
    let mut transport = TransportOptions::default();
    if let Some(&ms) = options.get_one::<u64>("timeout-ms") {
        transport.timeout = Duration::from_millis(ms);
    }
    if let Some(&ms) = options.get_one::<u64>("connect-timeout-ms") {
        transport.connect_timeout = Duration::from_millis(ms);
    }
    if let Some(&limit) = options.get_one::<usize>("max-body-bytes") {
        transport.max_body_bytes = limit;
    }
    let follow = options.get_flag("follow-redirects");
    let max_redirects = options.get_one::<usize>("max-redirects").copied();
    if follow || max_redirects.is_some() {
        transport.redirect_policy = RedirectPolicy::Follow {
            max_redirects: max_redirects.unwrap_or(DEFAULT_MAX_REDIRECTS),
        };
    }
    transport
}

fn format_transport_error(error: &TransportError) -> String {
    format!("[{}] {}", error.kind(), error.message())
}

fn run_send(workspace: &Workspace, options: &ArgMatches) -> Result<(), String> {
    let id = options
        .get_one::<String>("request-id")
        .expect("ID é obrigatório");
    let prepared = workspace.prepare(id).map_err(|err| err.to_string())?;
    let transport_options = build_transport_options(options);
    let client =
        TransportClient::new(transport_options).map_err(|err| format_transport_error(&err))?;
    let runtime = HttpRuntime::new().map_err(|err| format_transport_error(&err))?;
    let response = runtime
        .send_blocking(&client, &prepared, CancelHandle::new())
        .map_err(|err| format_transport_error(&err))?;

    let elapsed_ms = u64::try_from(response.timing.total.as_millis()).unwrap_or(u64::MAX);
    let ttfb_ms = u64::try_from(response.timing.ttfb.as_millis()).unwrap_or(u64::MAX);

    if options.get_flag("json") {
        let metadata = SendMetadata {
            status: response.status,
            version: response.version.as_str(),
            elapsed_ms,
            ttfb_ms,
            header_count: response.headers.len(),
            body_bytes: response.body.len(),
            redirects: response.redirects.len(),
            content_type: response.content_type.as_deref(),
            auth_challenge: response.is_auth_challenge(),
        };
        let encoded = serde_json::to_string(&metadata).map_err(|err| err.to_string())?;
        println!("{encoded}");
    } else {
        println!(
            "HTTP {} ({}) · {elapsed_ms} ms · {} cabeçalho(s) · {} bytes no corpo · {} redirecionamento(s).",
            response.status,
            response.version,
            response.headers.len(),
            response.body.len(),
            response.redirects.len(),
        );
    }
    Ok(())
}

fn run(args: ArgMatches) -> Result<(), String> {
    let path = args
        .get_one::<PathBuf>("workspace")
        .expect("arquivo é obrigatório");
    if let Some(("import-postman", options)) = args.subcommand() {
        let source = options
            .get_one::<PathBuf>("source")
            .expect("origem é obrigatória");
        return run_import(source, path);
    }
    if args.subcommand_name() == Some("migrate") {
        match migrate_workspace(path).map_err(|err| err.to_string())? {
            Migration::Migrated { backup } => {
                println!("Workspace migrado para v2. Backup em {}.", backup.display());
            }
            Migration::AlreadyCurrent => println!("O workspace já está na versão atual."),
        }
        return Ok(());
    }
    let workspace = Workspace::load(path).map_err(|err| err.to_string())?;
    match args.subcommand() {
        Some(("check", options)) => {
            let id = options
                .get_one::<String>("request-id")
                .expect("ID é obrigatório");
            let request = workspace.prepare(id).map_err(|err| err.to_string())?;
            let body_size = request.body.as_ref().map_or(0, Vec::len);
            println!(
                "{} · {} cabeçalho(s) · {body_size} bytes no corpo · pronta.",
                request.method,
                request.headers.len()
            );
        }
        Some(("send", options)) => run_send(&workspace, options)?,
        _ => {
            let requests: usize = workspace
                .collections
                .iter()
                .map(|group| group.requests.len())
                .sum();
            println!(
                "{} coleção(ões), {requests} requisição(ões), {} ambiente(s).",
                workspace.collections.len(),
                workspace.environments.len()
            );
        }
    }
    Ok(())
}

fn run_import(source: &Path, destination: &Path) -> Result<(), String> {
    let data =
        std::fs::read(source).map_err(|error| format!("Não foi possível ler a origem: {error}"))?;
    let import = import_postman(&data).map_err(|error| error.to_string())?;
    let mut workspace = Workspace::default();
    let summary = match import.item {
        ImportedItem::Collection(collection) => {
            let count = collection.requests.len();
            workspace.collections.push(collection);
            format!("Coleção importada com {count} requisição(ões).")
        }
        ImportedItem::Environment(environment) => {
            workspace.active_environment = environment.id.clone();
            workspace.environments.push(environment);
            "Ambiente importado e selecionado no novo workspace.".into()
        }
    };
    workspace
        .save_new(destination)
        .map_err(|error| match error {
            SaveError::Io(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                "O workspace de destino já existe. Escolha um arquivo novo.".to_owned()
            }
            error => error.to_string(),
        })?;
    println!("{summary}");
    for note in import.notes {
        println!("Ignorado: {note}.");
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = run(command().get_matches()) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
