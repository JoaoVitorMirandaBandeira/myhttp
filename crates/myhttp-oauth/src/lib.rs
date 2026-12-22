//! OAuth 2 sem interface: Authorization Code com PKCE, Client Credentials e renovação.
//!
//! Os tokens ficam no cofre (`myhttp-secrets`); os metadados guardam só referências.

mod callback;
mod config;
mod error;
mod session;
mod token;

pub use callback::{CallbackOptions, DEFAULT_CALLBACK_TIMEOUT};
pub use config::{ClientAuth, Flow, OAuthConfig};
pub use error::{CallbackError, OAuthError, ProviderError};
pub use session::{
    Clock, Failure, OAuthSession, PendingAuthorization, RENEWAL_MARGIN, TokenMetadata, TokenState,
};
pub use tokio_util::sync::CancellationToken;
