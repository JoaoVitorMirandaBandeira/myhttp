//! Resumo do plano para conferência antes de iniciar, sem credenciais em texto claro.

use std::collections::{BTreeMap, BTreeSet};

use myhttp_core::{
    AuthType, BodyType, FAKE_PREFIX, PrepareError, Scope, Workspace, without_variables,
};
use myhttp_secrets::{SecretRef, sanitize_workspace_for_export};
use serde::Serialize;
use serde_json::json;

use crate::data::Row;
use crate::mask::{REDACTED, is_sensitive_name};
use crate::plan::{Compiled, ErrorPolicy, Plan, PlanError};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Review {
    /// Nome do ambiente escolhido.
    pub environment: Option<String>,
    pub on_error: ErrorPolicy,
    pub iterations: usize,
    pub steps: Vec<ReviewStep>,
    pub data_columns: Vec<String>,
    pub data_rows: Vec<std::collections::BTreeMap<String, String>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewStep {
    pub request_id: String,
    pub name: String,
    pub method: String,
    /// Como está escrita, sem resolver variáveis.
    pub url: String,
    pub variables: Vec<ReviewVariable>,
    /// Problema que impediria o preparo, como uma variável indefinida.
    pub problem: Option<String>,
    /// Os mesmos problemas de `problem`, um a um, com a variável quando ela é o motivo. A janela
    /// usa esta lista para tratar variável que um script pode definir; o JSON não a traz.
    #[serde(skip)]
    pub issues: Vec<ReviewIssue>,
}

/// Um problema da revisão, com o texto que `problem` também traz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewIssue {
    pub message: String,
    /// Nome da variável, quando o problema é uma variável indefinida.
    pub variable: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewVariable {
    pub name: String,
    pub origin: VariableOrigin,
    /// Ausente quando só existe durante a execução: dados e extrações.
    pub value: Option<String>,
    /// Iterações, a partir de 1, cuja linha não tem esta coluna de dados.
    pub missing_rows: Vec<usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum VariableOrigin {
    Data,
    Extraction,
    Request,
    Environment,
    Folder,
    Collection,
}

/// Valida o plano e descreve o que será enviado. Nenhuma credencial é resolvida.
pub fn review(plan: &Plan, workspace: &Workspace) -> Result<Review, PlanError> {
    let steps = crate::plan::compile(plan, workspace)?;
    let environment = steps[0]
        .workspace
        .environments
        .first()
        .map(|environment| environment.name.clone());
    // Linhas com as mesmas colunas são preparadas da mesma forma.
    let mut groups = Groups::new();
    match &plan.data {
        Some(data) => {
            for (index, row) in data.rows().iter().enumerate() {
                let present = row.keys().map(String::as_str).collect();
                groups.entry(present).or_default().push(index + 1);
            }
        }
        None => {
            groups.insert(BTreeSet::new(), vec![1]);
        }
    }
    let mut extracted = BTreeSet::new();
    let extracted_before: Vec<BTreeSet<&str>> = steps
        .iter()
        .map(|compiled| {
            let before = extracted.clone();
            extracted.extend(
                compiled
                    .step
                    .extractions
                    .iter()
                    .map(|extraction| extraction.variable.as_str()),
            );
            before
        })
        .collect();
    // Calculado antes de descrever: o que autentica uma etapa é mascarado em todas.
    let mut credentials = BTreeSet::new();
    for (compiled, extracted) in steps.iter().zip(&extracted_before) {
        for present in groups.keys() {
            let probe = with_runtime_values(compiled, present, extracted);
            credentials.extend(credential_variables(probe, &compiled.step.request_id));
        }
    }
    let (data_columns, data_rows) = match &plan.data {
        Some(data) => (
            data.columns().to_vec(),
            data.rows()
                .iter()
                .map(|row| mask_row(row, &credentials))
                .collect(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    let steps = steps
        .iter()
        .zip(&extracted_before)
        .map(|(compiled, extracted)| describe(compiled, &groups, extracted, &credentials))
        .collect();
    Ok(Review {
        environment,
        on_error: plan.on_error,
        iterations: plan.data.as_ref().map_or(1, |data| data.rows().len()),
        steps,
        data_columns,
        data_rows,
    })
}

/// Colunas presentes e as iterações cujas linhas têm exatamente essas colunas.
type Groups<'a> = BTreeMap<BTreeSet<&'a str>, Vec<usize>>;

fn mask(name: &str, value: &str, credentials: &BTreeSet<String>) -> String {
    if (credentials.contains(name) || is_sensitive_name(name))
        && !SecretRef::is_reference(value)
        && !without_variables(value).trim().is_empty()
    {
        REDACTED.into()
    } else {
        value.into()
    }
}

fn mask_row(row: &Row, credentials: &BTreeSet<String>) -> Row {
    row.iter()
        .map(|(name, value)| (name.clone(), mask(name, value, credentials)))
        .collect()
}

/// Define o que só existirá na execução e deixa o núcleo aplicar a precedência.
fn with_runtime_values(
    compiled: &Compiled<'_>,
    present: &BTreeSet<&str>,
    extracted: &BTreeSet<&str>,
) -> Workspace {
    let mut workspace = compiled.workspace.clone();
    for name in present.iter().chain(extracted) {
        workspace.collections[0].requests[0]
            .variables
            .insert((*name).to_owned(), String::new());
    }
    workspace
}

/// Variáveis que formam a credencial de autenticação, com a herança e as cadeias do núcleo.
fn credential_variables(mut probe: Workspace, request_id: &str) -> Vec<String> {
    // Sobra só a credencial: o usuário do Basic conta apenas quando não há senha.
    let keep_credential = |auth_type, name: &mut String, value: &mut String| {
        if auth_type == AuthType::Basic && value.is_empty() {
            std::mem::swap(name, value);
        }
        name.clear();
    };
    let collection = &mut probe.collections[0];
    keep_credential(
        collection.auth_type,
        &mut collection.auth_name,
        &mut collection.auth_value,
    );
    // Cabeçalhos herdados também saem: só a credencial de autenticação interessa aqui.
    collection.headers.clear();
    for folder in &mut collection.folders {
        keep_credential(
            folder.auth_type,
            &mut folder.auth_name,
            &mut folder.auth_value,
        );
        folder.headers.clear();
    }
    let request = &mut collection.requests[0];
    keep_credential(
        request.auth_type,
        &mut request.auth_name,
        &mut request.auth_value,
    );
    request.url.clear();
    request.headers.clear();
    request.disabled_inherited_headers.clear();
    request.params.clear();
    request.body_type = BodyType::None;
    request.graphql = None;

    let mut emptied = BTreeSet::new();
    loop {
        let error = match probe.inspect(request_id) {
            Ok(inspection) => {
                return inspection
                    .variables
                    .keys()
                    .map(|&name| name.to_owned())
                    .collect();
            }
            Err(error) => error,
        };
        // Uma variável indefinida ou circular não pode esconder as demais.
        let (PrepareError::Undefined { name, .. } | PrepareError::VariableCycle { name, .. }) =
            error
        else {
            break;
        };
        // O limite de profundidade do núcleo repete o erro mesmo com a variável vazia.
        if !emptied.insert(name.clone()) {
            break;
        }
        probe.collections[0].requests[0]
            .variables
            .insert(name, String::new());
    }
    emptied.into_iter().collect()
}

fn describe(
    compiled: &Compiled<'_>,
    groups: &Groups<'_>,
    extracted: &BTreeSet<&str>,
    credentials: &BTreeSet<String>,
) -> ReviewStep {
    let request = compiled.request();
    let exported = sanitize_workspace_for_export(&json!({
        "url": request.url,
        "auth_type": request.auth_type,
        "auth_name": request.auth_name,
    }));

    let mut variables = BTreeMap::new();
    let mut problems: BTreeMap<(String, Option<String>), Vec<usize>> = BTreeMap::new();
    for (present, rows) in groups {
        let workspace = with_runtime_values(compiled, present, extracted);
        let inspection = match workspace.inspect(&compiled.step.request_id) {
            Ok(inspection) => inspection,
            Err(error) => {
                let variable = undefined_variable(&error);
                problems
                    .entry((error.to_string(), variable))
                    .or_default()
                    .extend(rows);
                continue;
            }
        };
        for (&name, scopes) in &inspection.variables {
            let (origin, value) = if present.contains(name) {
                (VariableOrigin::Data, None)
            } else if extracted.contains(name) {
                (VariableOrigin::Extraction, None)
            } else {
                let Some(&scope) = scopes.first() else {
                    continue;
                };
                let (origin, definitions) = match scope {
                    Scope::Request(item) => (VariableOrigin::Request, &item.variables),
                    Scope::Environment(item) => (VariableOrigin::Environment, &item.variables),
                    Scope::Folder(item) => (VariableOrigin::Folder, &item.variables),
                    Scope::Collection(item) => (VariableOrigin::Collection, &item.variables),
                };
                let value = definitions.get(name);
                (origin, value.map(|value| mask(name, value, credentials)))
            };
            let mut variable = ReviewVariable {
                name: name.to_owned(),
                origin,
                value,
                missing_rows: Vec::new(),
            };
            // A coluna prevalece sobre o que é usado nas linhas sem ela.
            if origin == VariableOrigin::Data {
                variable.missing_rows = groups
                    .iter()
                    .filter(|(present, _)| !present.contains(name))
                    .flat_map(|(_, rows)| rows.iter().copied())
                    .collect();
                variable.missing_rows.sort_unstable();
                variables.insert(name.to_owned(), variable);
            } else {
                variables.entry(name.to_owned()).or_insert(variable);
            }
        }
    }

    let total: usize = groups.values().map(Vec::len).sum();
    let issues: Vec<ReviewIssue> = problems
        .into_iter()
        .map(|((message, variable), mut rows)| {
            let message = if rows.len() == total {
                message
            } else {
                rows.sort_unstable();
                let label = if rows.len() == 1 {
                    "Iteração"
                } else {
                    "Iterações"
                };
                let rows: Vec<String> = rows.iter().map(usize::to_string).collect();
                format!("{label} {}: {message}", rows.join(", "))
            };
            ReviewIssue { message, variable }
        })
        .collect();
    let problem = (!issues.is_empty()).then(|| {
        issues
            .iter()
            .map(|issue| issue.message.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    });

    ReviewStep {
        request_id: request.id.clone(),
        name: request.name.clone(),
        method: request.method.clone(),
        url: exported.document["url"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        variables: variables.into_values().collect(),
        problem,
        issues,
    }
}

/// Nome da variável quando o erro é uma variável indefinida. Chave de `faker.` desconhecida não
/// conta: um script não a define.
fn undefined_variable(error: &PrepareError) -> Option<String> {
    match error {
        PrepareError::Undefined { name, .. } if !name.starts_with(FAKE_PREFIX) => {
            Some(name.clone())
        }
        _ => None,
    }
}
