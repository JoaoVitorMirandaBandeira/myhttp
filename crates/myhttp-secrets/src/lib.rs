mod curl;
mod error;
mod migration;
mod redaction;
mod reference;
mod store;

pub use curl::{CurlCopy, CurlCopyError, copy_as_curl};
pub use error::SecretError;
pub use migration::{
    BackupGuidance, MigrationCandidate, MigrationOutcome, MigrationPlan, SecretLocation,
    apply_workspace_migration, plan_workspace_migration,
};
pub use redaction::{
    Redactor, SanitizedExport, is_sensitive_variable_name, sanitize_workspace_for_export,
};
pub use reference::{SECRET_REF_PREFIX, SecretRef, SecretValue};
pub use store::{
    EnvLookup, LinuxKeyringStore, MapEnv, MemorySecretStore, ProcessEnv, SecretResolver,
    SecretStore, StoredIn, UnavailableStore, VaultStatus,
};
