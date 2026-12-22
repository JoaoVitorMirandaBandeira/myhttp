//! Execução de coleções com dados de teste, asserções declarativas e encadeamento de respostas.

mod check;
mod data;
mod json_path;
mod mask;
mod plan;
mod report;
mod review;
mod run;

pub use data::{DataError, DataSet};
pub use plan::{Assertion, ErrorPolicy, Extraction, Plan, PlanError, Source, Step};
pub use report::{CheckReport, IterationReport, Report, StepReport, StepStatus};
pub use review::{Review, ReviewStep, ReviewVariable, VariableOrigin, review};
pub use run::{HttpSender, Sender, run};
