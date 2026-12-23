mod collection;
mod junit;
mod secrets_apply;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use clap::{Arg, ArgAction, ArgMatches, Command, value_parser};
use myhttp_core::{
    ImportNote, ImportedItem, MAX_OPENAPI_BYTES, Migration, OpenApiError, OperationStatus,
    PrepareError, PreparedField, PreparedRequest, PreparedUpload, SaveError, Workspace,
    export_insomnia, import_insomnia, import_openapi, import_postman, migrate_workspace,
};
use myhttp_secrets::{
    LinuxKeyringStore, Redactor, SECRET_REF_PREFIX, SanitizedExport, SecretRef, SecretResolver,
    SecretStore, VaultStatus, sanitize_workspace_for_export,
};
use myhttp_transport::{
    CancelHandle, DEFAULT_MAX_REDIRECTS, HttpRuntime, MultipartField, RedirectPolicy,
    TransportClient, TransportError, TransportOptions, UploadBody, is_valid_mime,
};
use serde::Serialize;

/// Vai para o stderr das duas exportações; o stdout continua sendo só o JSON.
const UNCLEANED_WARNING: &str = "Aviso: o corpo JSON ou de texto, as variáveis de nome comum e o texto dos scripts não são limpos. Revise antes de compartilhar.";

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
                .global(true),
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
        .subcommand(
            Command::new("import-openapi")
                .about("Cria um workspace v2 a partir de um documento OpenAPI 3.0 ou 3.1, sem acessar referências remotas.")
                .arg(
                    Arg::new("source")
                        .value_name("OPENAPI_JSON_OU_YAML")
                        .value_parser(value_parser!(PathBuf))
                        .required(true),
                ),
        )
        .subcommand(
            Command::new("import-insomnia")
                .about("Cria um workspace v2 a partir de uma exportação JSON v4 do Insomnia.")
                .arg(
                    Arg::new("source")
                        .value_name("INSOMNIA_JSON")
                        .value_parser(value_parser!(PathBuf))
                        .required(true),
                ),
        )
        .subcommand(Command::new("export-insomnia").about(
            "Escreve no stdout o JSON v4 do Insomnia, sem credenciais, e as perdas no stderr.",
        ))
        .subcommand(
            Command::new("export-files")
                .about("Exporta o workspace, sem credenciais nem rascunhos, como arquivos versionáveis.")
                .arg(
                    Arg::new("directory")
                        .value_name("DIRETORIO")
                        .value_parser(value_parser!(PathBuf))
                        .required(true),
                ),
        )
        .subcommand(
            Command::new("import-files")
                .about("Cria um workspace v2 a partir de um diretório exportado.")
                .arg(
                    Arg::new("directory")
                        .value_name("DIRETORIO")
                        .value_parser(value_parser!(PathBuf))
                        .required(true),
                ),
        )
        .subcommand(
            Command::new("inspect")
                .about("Valida o formato sem gravar ou enviar tráfego.")
                .arg(
                    Arg::new("list")
                        .long("list")
                        .help("Lista IDs e nomes de requisições e ambientes.")
                        .action(ArgAction::SetTrue),
                ),
        )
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
                .arg(environment_arg())
                .args(transport_args())
                .arg(Arg::new("json").long("json").action(ArgAction::SetTrue)),
        )
        .subcommand(
            Command::new("run")
                .about("Executa um plano de coleção, com asserções e relatórios para CI.")
                .arg(
                    Arg::new("plan")
                        .value_name("PLANO_JSON")
                        .value_parser(value_parser!(PathBuf))
                        .required(true),
                )
                .arg(
                    Arg::new("data")
                        .long("data")
                        .value_name("CSV_OU_JSON")
                        .help("Dados de teste; cada linha é uma iteração.")
                        .value_parser(value_parser!(PathBuf)),
                )
                .arg(environment_arg())
                .arg(
                    Arg::new("review")
                        .long("review")
                        .help("Mostra o que seria executado, sem enviar nada.")
                        .action(ArgAction::SetTrue)
                        .conflicts_with_all(["report-json", "report-junit"]),
                )
                .arg(
                    Arg::new("report-json")
                        .long("report-json")
                        .value_name("ARQUIVO")
                        .value_parser(value_parser!(PathBuf)),
                )
                .arg(
                    Arg::new("report-junit")
                        .long("report-junit")
                        .value_name("ARQUIVO")
                        .value_parser(value_parser!(PathBuf)),
                )
                .args(transport_args()),
        )
        .subcommand(
            Command::new("secrets")
                .about("Inspeciona o cofre do sistema e prepara migração ou exportação segura de credenciais.")
                .subcommand_required(true)
                .subcommand(
                    Command::new("status")
                        .about("Verifica disponibilidade do cofre de credenciais no Linux.")
                        .arg(Arg::new("json").long("json").action(ArgAction::SetTrue)),
                )
                .subcommand(
                    Command::new("plan")
                        .about("Lista credenciais em texto claro e orientações de backup sem expor valores.")
                        .arg(Arg::new("json").long("json").action(ArgAction::SetTrue)),
                )
                .subcommand(
                    Command::new("apply")
                        .about("Grava no cofre as credenciais aprovadas e as troca por referências; sem IDs nem --all, só mostra o plano.")
                        .arg(
                            Arg::new("ids")
                                .value_name("ID")
                                .help("IDs mostrados por `secrets plan`; use aspas se houver espaços.")
                                .num_args(0..)
                                .action(ArgAction::Append),
                        )
                        .arg(
                            Arg::new("all")
                                .long("all")
                                .help("Aprova todas as credenciais do plano.")
                                .action(ArgAction::SetTrue)
                                .conflicts_with("ids"),
                        ),
                )
                .subcommand(
                    Command::new("sanitize-export")
                        .about("Exporta o JSON do workspace removendo valores sensíveis que não sejam referências."),
                ),
        )
}

fn environment_arg() -> Arg {
    Arg::new("environment")
        .long("environment")
        .value_name("NOME_OU_ID")
        .help("Ambiente a usar, por ID ou nome.")
}

/// Opções lidas por `build_transport_options`.
fn transport_args() -> [Arg; 5] {
    [
        Arg::new("timeout-ms")
            .long("timeout-ms")
            .value_name("MS")
            .value_parser(value_parser!(u64)),
        Arg::new("connect-timeout-ms")
            .long("connect-timeout-ms")
            .value_name("MS")
            .value_parser(value_parser!(u64)),
        Arg::new("max-body-bytes")
            .long("max-body-bytes")
            .value_name("BYTES")
            .value_parser(value_parser!(usize)),
        Arg::new("follow-redirects")
            .long("follow-redirects")
            .action(ArgAction::SetTrue),
        Arg::new("max-redirects")
            .long("max-redirects")
            .value_name("N")
            .value_parser(value_parser!(usize)),
    ]
}

/// ID do ambiente indicado pelo ID ou, na falta dele, pelo nome.
fn find_environment(workspace: &Workspace, wanted: &str) -> Result<String, String> {
    // Uma variável de CI não definida não pode virar execução sem ambiente.
    if wanted.is_empty() {
        return Err("O valor de `--environment` está vazio.".into());
    }
    let environments = &workspace.environments;
    if let Some(found) = environments.iter().find(|item| item.id == wanted) {
        return Ok(found.id.clone());
    }
    let mut named = environments.iter().filter(|item| item.name == wanted);
    match (named.next(), named.next()) {
        (Some(found), None) => Ok(found.id.clone()),
        (None, _) => Err("Ambiente não encontrado pelo ID nem pelo nome.".into()),
        _ => Err("Mais de um ambiente tem esse nome; use o ID.".into()),
    }
}

/// Impede que um texto do workspace ou de uma resposta quebre linhas ou controle o terminal.
fn one_line(text: &str) -> String {
    text.replace(char::is_control, " ")
}

fn list(workspace: &Workspace) {
    for collection in &workspace.collections {
        println!("Coleção {}", one_line(&collection.name));
        for request in &collection.requests {
            let folder = if request.folder.is_empty() {
                String::new()
            } else {
                format!("{} / ", request.folder)
            };
            println!(
                "  {}\t{}\t{}",
                one_line(&request.id),
                one_line(&request.method),
                one_line(&format!("{folder}{}", request.name))
            );
        }
    }
    println!("Ambientes");
    for environment in &workspace.environments {
        println!(
            "  {}\t{}",
            one_line(&environment.id),
            one_line(&environment.name)
        );
    }
}

fn require_workspace_path(args: &ArgMatches) -> Result<&Path, String> {
    args.get_one::<PathBuf>("workspace")
        .map(PathBuf::as_path)
        .ok_or_else(|| "Informe `--workspace <ARQUIVO>` para este comando.".to_owned())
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

fn prepare_with_secrets(
    workspace: &Workspace,
    id: &str,
) -> Result<(PreparedRequest, Option<PreparedUpload>, Redactor), String> {
    let mut resolver = None;
    let mut secrets = BTreeMap::new();
    let (mut request, upload) = workspace
        .prepare_upload_with_secrets(id, |value| {
            let (scheme, reference) = match value.split_once(' ') {
                Some((scheme, rest))
                    if (scheme.eq_ignore_ascii_case("bearer")
                        || scheme.eq_ignore_ascii_case("basic"))
                        && SecretRef::is_reference(rest) =>
                {
                    (Some(scheme), rest)
                }
                _ if SecretRef::is_reference(value) => (None, value),
                _ if value.contains(SECRET_REF_PREFIX) => {
                    return Err(PrepareError::Secret(
                        "use a referência como valor completo ou em uma variável".into(),
                    ));
                }
                _ => return Ok(None),
            };
            let reference = SecretRef::parse(reference)
                .map_err(|_| PrepareError::Secret("referência inválida".into()))?;
            let secret = match secrets.entry(reference) {
                std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::btree_map::Entry::Vacant(entry) => {
                    if resolver.is_none() {
                        resolver = Some(
                            SecretResolver::system()
                                .map_err(|error| PrepareError::Secret(error.to_string()))?,
                        );
                    }
                    let resolved = resolver
                        .as_ref()
                        .expect("resolvedor inicializado")
                        .resolve(entry.key())
                        .map_err(|error| PrepareError::Secret(error.to_string()))?;
                    entry.insert(resolved)
                }
            };
            Ok(Some(match scheme {
                Some(scheme) => format!("{scheme} {}", secret.expose()),
                None => secret.expose().to_owned(),
            }))
        })
        .map_err(|error| error.to_string())?;
    // Um cabeçalho guardado inteiro traz o esquema; o token sozinho também precisa ser mascarado.
    let redactor = Redactor::new(secrets.values().flat_map(|value| {
        let value = value.expose();
        let token = value
            .split_once(' ')
            .filter(|(scheme, _)| {
                scheme.eq_ignore_ascii_case("bearer") || scheme.eq_ignore_ascii_case("basic")
            })
            .map(|(_, token)| token.trim().to_owned());
        std::iter::once(value.to_owned()).chain(token)
    }));
    for (_, value) in &mut request.headers {
        if let Ok(text) = value.to_str()
            && redactor.redact_text(text) != text
        {
            value.set_sensitive(true);
        }
    }
    Ok((request, upload, redactor))
}

fn to_upload_body(upload: PreparedUpload) -> UploadBody {
    match upload {
        PreparedUpload::File(path) => UploadBody::File(path),
        PreparedUpload::Multipart(fields) => UploadBody::Multipart(
            fields
                .into_iter()
                .map(|field| match field {
                    PreparedField::Text { name, value } => MultipartField::Text { name, value },
                    PreparedField::File {
                        name,
                        path,
                        file_name,
                        content_type,
                    } => MultipartField::File {
                        name,
                        path,
                        file_name,
                        content_type,
                    },
                })
                .collect(),
        ),
    }
}

fn warn_scripts(workspace: &Workspace, selected: impl Fn(&str) -> bool) {
    if workspace
        .collections
        .iter()
        .flat_map(|collection| &collection.requests)
        .any(|request| {
            (!request.script_before.is_empty() || !request.script_after.is_empty())
                && selected(&request.id)
        })
    {
        eprintln!("Aviso: o comando `send` não executa os scripts das requisições.");
    }
}

fn run_send(workspace: &Workspace, options: &ArgMatches) -> Result<(), String> {
    let id = options
        .get_one::<String>("request-id")
        .expect("ID é obrigatório");
    warn_scripts(workspace, |request| request == id);
    let (prepared, upload, redactor) = prepare_with_secrets(workspace, id)?;
    let transport_options = build_transport_options(options);
    let client =
        TransportClient::new(transport_options).map_err(|err| format_transport_error(&err))?;
    let runtime = HttpRuntime::new().map_err(|err| format_transport_error(&err))?;
    let response = match upload.map(to_upload_body) {
        Some(upload_body) => {
            runtime.send_upload_blocking(&client, &prepared, &upload_body, CancelHandle::new())
        }
        None => runtime.send_blocking(&client, &prepared, CancelHandle::new()),
    }
    .map_err(|err| redactor.redact_text(&format_transport_error(&err)))?;

    let elapsed_ms = u64::try_from(response.timing.total.as_millis()).unwrap_or(u64::MAX);
    let ttfb_ms = u64::try_from(response.timing.ttfb.as_millis()).unwrap_or(u64::MAX);

    if options.get_flag("json") {
        let content_type = response
            .content_type
            .as_deref()
            .map(|value| redactor.redact_text(value));
        let metadata = SendMetadata {
            status: response.status,
            version: response.version.as_str(),
            elapsed_ms,
            ttfb_ms,
            header_count: response.headers.len(),
            body_bytes: response.body.len(),
            redirects: response.redirects.len(),
            content_type: content_type.as_deref(),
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

fn run_secrets(root_args: &ArgMatches, options: &ArgMatches) -> Result<(), String> {
    match options.subcommand() {
        Some(("status", sub)) => {
            let store = LinuxKeyringStore::new().map_err(|err| err.to_string())?;
            let status = store.status();
            if sub.get_flag("json") {
                let encoded = serde_json::to_string(&status).map_err(|err| err.to_string())?;
                println!("{encoded}");
            } else {
                match status {
                    VaultStatus::Available { backend } => {
                        println!("Cofre disponível ({backend}).");
                    }
                    VaultStatus::Locked {
                        message,
                        action_hint,
                    } => {
                        println!("Cofre bloqueado: {message} {action_hint}");
                    }
                    VaultStatus::Unavailable {
                        reason,
                        action_hint,
                    } => {
                        println!("Cofre indisponível: {reason} {action_hint}");
                    }
                }
            }
            Ok(())
        }
        Some(("plan", sub)) => {
            let plan = secrets_apply::read_plan(require_workspace_path(root_args)?)?;
            if sub.get_flag("json") {
                let encoded = serde_json::to_string_pretty(&plan).map_err(|err| err.to_string())?;
                println!("{encoded}");
            } else {
                secrets_apply::print_plan(&plan, &mut std::io::stdout())
                    .map_err(|err| err.to_string())?;
            }
            Ok(())
        }
        Some(("apply", sub)) => {
            let ids: BTreeSet<String> = sub
                .get_many::<String>("ids")
                .into_iter()
                .flatten()
                .cloned()
                .collect();
            secrets_apply::apply(
                require_workspace_path(root_args)?,
                &ids,
                sub.get_flag("all"),
                || Ok(Box::new(LinuxKeyringStore::new()?)),
                &mut std::io::stdout(),
            )
        }
        Some(("sanitize-export", _)) => {
            let sanitized = read_sanitized(require_workspace_path(root_args)?)?;
            let encoded =
                serde_json::to_string_pretty(&sanitized.document).map_err(|err| err.to_string())?;
            println!("{encoded}");
            eprintln!("{UNCLEANED_WARNING}");
            Ok(())
        }
        _ => unreachable!("subcomando obrigatório"),
    }
}

fn read_sanitized(path: &Path) -> Result<SanitizedExport, String> {
    let bytes = std::fs::read(path).map_err(|err| err.to_string())?;
    let document: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "O workspace contém JSON inválido.".to_owned())?;
    Ok(sanitize_workspace_for_export(&document))
}

/// Sempre passa pela remoção de credenciais antes de converter.
fn run_export_insomnia(path: &Path) -> Result<(), String> {
    let sanitized = read_sanitized(path)?;
    let bytes = serde_json::to_vec(&sanitized.document).map_err(|err| err.to_string())?;
    let workspace = Workspace::from_json(&bytes).map_err(|err| err.to_string())?;
    let export = export_insomnia(&workspace);
    let encoded = serde_json::to_string_pretty(&export.document).map_err(|err| err.to_string())?;
    println!("{encoded}");
    if sanitized.stripped_count > 0 {
        eprintln!(
            "Perda: valores sensíveis removidos: {}.",
            sanitized.stripped_count
        );
    }
    if sanitized.preserved_references > 0 {
        eprintln!(
            "Perda: referências ao cofre mantidas como texto, sem efeito no Insomnia: {}.",
            sanitized.preserved_references
        );
    }
    for loss in export.losses {
        eprintln!("Perda: {loss}");
    }
    eprintln!("{UNCLEANED_WARNING}");
    Ok(())
}

fn run(args: ArgMatches) -> Result<(), String> {
    if let Some(("secrets", options)) = args.subcommand() {
        return run_secrets(&args, options);
    }
    let path = require_workspace_path(&args)?;
    if let Some(("import-postman", options)) = args.subcommand() {
        let source = options
            .get_one::<PathBuf>("source")
            .expect("origem é obrigatória");
        return run_import(source, path);
    }
    if let Some(("import-openapi", options)) = args.subcommand() {
        let source = options
            .get_one::<PathBuf>("source")
            .expect("origem é obrigatória");
        return run_import_openapi(source, path);
    }
    if let Some(("import-insomnia", options)) = args.subcommand() {
        let source = options
            .get_one::<PathBuf>("source")
            .expect("origem é obrigatória");
        return run_import_insomnia(source, path);
    }
    if args.subcommand_name() == Some("export-insomnia") {
        return run_export_insomnia(path);
    }
    if let Some(("export-files", options)) = args.subcommand() {
        let directory = options
            .get_one::<PathBuf>("directory")
            .expect("diretório é obrigatório");
        return run_export_files(path, directory);
    }
    if let Some(("import-files", options)) = args.subcommand() {
        let directory = options
            .get_one::<PathBuf>("directory")
            .expect("diretório é obrigatório");
        let workspace = Workspace::import_files(directory).map_err(|error| error.to_string())?;
        save_new(&workspace, path)?;
        println!("Workspace importado.");
        return Ok(());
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
    let mut workspace = Workspace::load(path).map_err(|err| err.to_string())?;
    match args.subcommand() {
        Some(("check", options)) => {
            let id = options
                .get_one::<String>("request-id")
                .expect("ID é obrigatório");
            let (request, upload, _) = prepare_with_secrets(&workspace, id)?;
            if let Some(upload) = &upload {
                validate_upload(upload)?;
            }
            match upload {
                Some(PreparedUpload::File(_)) => {
                    println!(
                        "{} · {} cabeçalho(s) · arquivo de upload · pronta.",
                        request.method,
                        request.headers.len()
                    );
                }
                Some(PreparedUpload::Multipart(fields)) => {
                    println!(
                        "{} · {} cabeçalho(s) · {} campo(s) multipart · pronta.",
                        request.method,
                        request.headers.len(),
                        fields.len()
                    );
                }
                None => {
                    let body_size = request.body.as_ref().map_or(0, Vec::len);
                    println!(
                        "{} · {} cabeçalho(s) · {body_size} bytes no corpo · pronta.",
                        request.method,
                        request.headers.len()
                    );
                }
            }
        }
        Some(("send", options)) => {
            if let Some(wanted) = options.get_one::<String>("environment") {
                workspace.active_environment = find_environment(&workspace, wanted)?;
            }
            run_send(&workspace, options)?;
        }
        Some(("inspect", options)) if options.get_flag("list") => list(&workspace),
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

fn validate_upload(upload: &PreparedUpload) -> Result<(), String> {
    match upload {
        PreparedUpload::File(path) => check_upload_file(path),
        PreparedUpload::Multipart(fields) => {
            for field in fields {
                if let PreparedField::File {
                    content_type: Some(mime),
                    ..
                } = field
                    && !is_valid_mime(mime)
                {
                    return Err(
                        "MIME inválido em um campo de upload; use o formato tipo/subtipo.".into(),
                    );
                }
            }
            for field in fields {
                if let PreparedField::File { path, .. } = field {
                    check_upload_file(path)?;
                }
            }
            Ok(())
        }
    }
}

fn check_upload_file(path: &Path) -> Result<(), String> {
    let metadata = std::fs::metadata(path).map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => "Arquivo de upload não encontrado.".to_owned(),
        std::io::ErrorKind::PermissionDenied => {
            "Sem permissão para acessar um arquivo de upload.".to_owned()
        }
        _ => "Não foi possível acessar um arquivo de upload.".to_owned(),
    })?;
    if !metadata.is_file() {
        return Err("O caminho de um upload não é um arquivo regular.".into());
    }
    Ok(())
}

fn read_source(source: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(source).map_err(|error| format!("Não foi possível ler a origem: {error}"))
}

fn run_import(source: &Path, destination: &Path) -> Result<(), String> {
    let data = read_source(source)?;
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
    save_import(&workspace, destination, &summary, &import.notes)
}

fn run_import_insomnia(source: &Path, destination: &Path) -> Result<(), String> {
    let data = read_source(source)?;
    let import = import_insomnia(&data).map_err(|error| error.to_string())?;
    let mut workspace = Workspace::default();
    let mut requests = 0;
    for item in import.items {
        match item {
            ImportedItem::Collection(collection) => {
                requests += collection.requests.len();
                workspace.collections.push(collection);
            }
            ImportedItem::Environment(environment) => workspace.environments.push(environment),
        }
    }
    // Com vários ambientes, a escolha fica com quem usa. Com várias coleções,
    // o ambiente de uma valeria nas outras e poderia enviar a credencial dela.
    if let ([environment], [_]) = (&workspace.environments[..], &workspace.collections[..]) {
        workspace.active_environment = environment.id.clone();
    }
    let summary = format!(
        "Importação concluída: {} coleção(ões), {requests} requisição(ões), {} ambiente(s).",
        workspace.collections.len(),
        workspace.environments.len()
    );
    save_import(&workspace, destination, &summary, &import.notes)
}

/// Grava só um arquivo novo e mostra o resumo e o relatório.
fn save_import(
    workspace: &Workspace,
    destination: &Path,
    summary: &str,
    notes: &[ImportNote],
) -> Result<(), String> {
    save_new(workspace, destination)?;
    println!("{summary}");
    for note in notes {
        println!("Aviso: {note}");
    }
    Ok(())
}

fn run_import_openapi(source: &Path, destination: &Path) -> Result<(), String> {
    // A leitura para logo depois do limite, mesmo que a origem não tenha fim.
    let mut data = Vec::new();
    File::open(source)
        .and_then(|file| {
            file.take(MAX_OPENAPI_BYTES as u64 + 1)
                .read_to_end(&mut data)
        })
        .map_err(|error| format!("Não foi possível ler a origem: {error}"))?;
    if data.len() > MAX_OPENAPI_BYTES {
        return Err(OpenApiError::TooLarge.to_string());
    }
    let import = import_openapi(&data).map_err(|error| error.to_string())?;
    let count = import.collection.requests.len();
    let mut workspace = Workspace::default();
    workspace.collections.push(import.collection);
    save_new(&workspace, destination)?;

    let (mut imported, mut incomplete, mut ignored) = (0, 0, 0);
    for entry in &import.report {
        match entry.status {
            OperationStatus::Imported => imported += 1,
            OperationStatus::Incomplete(_) => incomplete += 1,
            OperationStatus::Ignored(_) => ignored += 1,
        }
    }
    println!(
        "Coleção importada com {count} requisição(ões): {imported} importada(s), {incomplete} incompleta(s), {ignored} ignorada(s)."
    );
    for entry in &import.report {
        let operation = match &entry.method {
            Some(method) => format!("{method} {}", entry.path),
            None => entry.path.clone(),
        };
        match &entry.status {
            OperationStatus::Imported => println!("Importada: {operation}"),
            OperationStatus::Incomplete(reasons) => {
                println!("Incompleta: {operation} - {}", reasons.join(" "));
            }
            OperationStatus::Ignored(reason) => println!("Ignorada: {operation} - {reason}"),
        }
    }
    for note in &import.notes {
        println!("Aviso: {note}");
    }
    Ok(())
}

fn run_export_files(source: &Path, directory: &Path) -> Result<(), String> {
    let bytes = std::fs::read(source).map_err(|error| error.to_string())?;
    let document: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|_| "O workspace contém JSON inválido.".to_owned())?;
    let sanitized = sanitize_workspace_for_export(&document);
    let encoded = serde_json::to_vec(&sanitized.document).map_err(|error| error.to_string())?;
    let workspace = Workspace::from_json(&encoded).map_err(|error| error.to_string())?;
    workspace
        .export_files(directory)
        .map_err(|error| error.to_string())?;
    println!(
        "Workspace exportado. {} valor(es) sensível(is) removido(s).",
        sanitized.stripped_count
    );
    Ok(())
}

fn save_new(workspace: &Workspace, destination: &Path) -> Result<(), String> {
    workspace
        .save_new(destination)
        .map_err(|error| match error {
            SaveError::Io(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                "O workspace de destino já existe. Escolha um arquivo novo.".to_owned()
            }
            error => error.to_string(),
        })
}

fn main() -> ExitCode {
    let args = command().get_matches();
    // `run` tem códigos de saída próprios.
    if let Some(("run", options)) = args.subcommand() {
        return collection::execute(&args, options);
    }
    if let Err(error) = run(args) {
        eprintln!("{error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
