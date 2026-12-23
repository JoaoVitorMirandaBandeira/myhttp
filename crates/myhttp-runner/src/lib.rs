//! Execução de coleções com dados de teste, asserções declarativas e encadeamento de respostas.

mod check;
mod data;
mod junit;
mod mask;
mod plan;
mod report;
mod review;
mod run;
mod script;

pub use data::{DataError, DataSet};
pub use junit::to_junit;
pub use plan::{Assertion, ErrorPolicy, Extraction, Plan, PlanError, Source, Step};
pub use report::{
    CheckReport, IterationReport, Report, ScriptReport, StepReport, StepStatus, TestReport,
};
pub use review::{Review, ReviewIssue, ReviewStep, ReviewVariable, VariableOrigin, review};
pub use run::{HttpSender, Progress, Sender, run, run_with_progress};
