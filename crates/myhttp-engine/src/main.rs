use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Arg, Command, value_parser};
use myhttp_core::{Migration, Workspace, migrate_workspace};

fn command() -> Command {
    Command::new("myhttp-engine")
        .version(env!("CARGO_PKG_VERSION"))
        .about("Migração e diagnóstico do workspace e da preparação HTTP")
        .subcommand_required(true)
        .arg(
            Arg::new("workspace")
                .long("workspace")
                .value_name("ARQUIVO")
                .value_parser(value_parser!(PathBuf))
                .required(true),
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
}

fn run(args: clap::ArgMatches) -> Result<(), Box<dyn std::error::Error>> {
    let path = args
        .get_one::<PathBuf>("workspace")
        .expect("arquivo é obrigatório");
    if args.subcommand_name() == Some("migrate") {
        match migrate_workspace(path)? {
            Migration::Migrated { backup } => {
                println!("Workspace migrado para v2. Backup em {}.", backup.display());
            }
            Migration::AlreadyCurrent => println!("O workspace já está na versão atual."),
        }
        return Ok(());
    }
    let workspace = Workspace::load(path)?;
    if let Some(("check", options)) = args.subcommand() {
        let id = options
            .get_one::<String>("request-id")
            .expect("ID é obrigatório");
        let request = workspace.prepare(id)?;
        let body_size = request.body.as_ref().map_or(0, Vec::len);
        println!(
            "{} · {} cabeçalho(s) · {body_size} bytes no corpo · pronta.",
            request.method,
            request.headers.len()
        );
    } else {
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
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = run(command().get_matches()) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
