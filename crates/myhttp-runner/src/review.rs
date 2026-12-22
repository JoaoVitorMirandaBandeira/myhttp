//! Resumo do plano para conferência antes de iniciar, sem credenciais em texto claro.

use std::collections::BTreeSet;

use myhttp_core::{Scope, Workspace, without_variables};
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
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReviewVariable {
    pub name: String,
    pub origin: VariableOrigin,
    /// Ausente quando só existe durante a execução: dados e extrações.
    pub value: Option<String>,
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
    let (data_columns, data_rows) = match &plan.data {
        Some(data) => (
            data.columns().to_vec(),
            data.rows().iter().map(mask_row).collect(),
        ),
        None => (Vec::new(), Vec::new()),
    };
    let columns: BTreeSet<&str> = data_columns.iter().map(String::as_str).collect();
    let mut extracted = BTreeSet::new();
    let steps = steps
        .iter()
        .map(|compiled| {
            let step = describe(compiled, &columns, &extracted);
            extracted.extend(
                compiled
                    .step
                    .extractions
                    .iter()
                    .map(|extraction| extraction.variable.as_str()),
            );
            step
        })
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

fn mask(name: &str, value: &str) -> String {
    if is_sensitive_name(name)
        && !SecretRef::is_reference(value)
        && !without_variables(value).trim().is_empty()
    {
        REDACTED.into()
    } else {
        value.into()
    }
}

fn mask_row(row: &Row) -> Row {
    row.iter()
        .map(|(name, value)| (name.clone(), mask(name, value)))
        .collect()
}

fn describe(
    compiled: &Compiled<'_>,
    columns: &BTreeSet<&str>,
    extracted: &BTreeSet<&str>,
) -> ReviewStep {
    let request = compiled.request();
    let exported = sanitize_workspace_for_export(&json!({
        "url": request.url,
        "auth_type": request.auth_type,
        "auth_name": request.auth_name,
    }));

    // Define o que só existirá na execução e deixa o núcleo aplicar a precedência.
    let mut workspace = compiled.workspace.clone();
    for name in columns.iter().chain(extracted) {
        workspace.collections[0].requests[0]
            .variables
            .insert((*name).to_owned(), String::new());
    }
    let (variables, problem) = match workspace.inspect(&compiled.step.request_id) {
        Ok(inspection) => {
            let variables = inspection
                .variables
                .iter()
                .filter_map(|(&name, scopes)| {
                    let (origin, value) = if columns.contains(name) {
                        (VariableOrigin::Data, None)
                    } else if extracted.contains(name) {
                        (VariableOrigin::Extraction, None)
                    } else {
                        let (origin, variables) = match *scopes.first()? {
                            Scope::Request(item) => (VariableOrigin::Request, &item.variables),
                            Scope::Environment(item) => {
                                (VariableOrigin::Environment, &item.variables)
                            }
                            Scope::Folder(item) => (VariableOrigin::Folder, &item.variables),
                            Scope::Collection(item) => {
                                (VariableOrigin::Collection, &item.variables)
                            }
                        };
                        (origin, variables.get(name).map(|value| mask(name, value)))
                    };
                    Some(ReviewVariable {
                        name: name.to_owned(),
                        origin,
                        value,
                    })
                })
                .collect();
            (variables, None)
        }
        Err(error) => (Vec::new(), Some(error.to_string())),
    };

    ReviewStep {
        request_id: request.id.clone(),
        name: request.name.clone(),
        method: request.method.clone(),
        url: exported.document["url"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
        variables,
        problem,
    }
}
