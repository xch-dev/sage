mod cert_verifier;
mod openapi;
mod rustls_config;
mod server;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use anyhow::Result;
use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
};

use sage::Sage;
use sage_api::{ErrorKind, RecipientError, RecipientErrorKind};
use sage_api_macro::impl_endpoints;
use sage_auth::{Gate, GateError, Refusal};
use serde::Serialize;
use tokio::sync::RwLock;

// Re-export for CLI usage
pub use openapi::generate_openapi as generate_openapi_spec;
pub use server::*;

#[derive(Debug, Clone)]
struct AppState {
    gate: Gate,
}

impl_endpoints! {
    (repeat async fn endpoint(State(state): State<AppState>, Json(req): Json<sage_api::Endpoint>) -> Response {
        respond(Box::pin(state.gate.rpc().endpoint(req)).await)
    })

    fn api_router() -> Router<AppState> {
        Router::new()
            (repeat .route(&format!("/{}", endpoint_string), post(endpoint)))
    }
}

/// Turns a refusal into `403 Forbidden`, saying which setting to change if that's the cause.
fn respond<T>(value: Result<T, GateError>) -> Response
where
    T: Serialize,
{
    match value {
        Ok(data) => handle(Ok(data)),
        Err(GateError::Wallet(error)) => handle::<T>(Err(error)),
        Err(GateError::Refused(
            error @ (Refusal::PermissionDenied { .. }
            | Refusal::InvalidRequest(_)
            | Refusal::WalletNotInScope),
        )) => (
            StatusCode::FORBIDDEN,
            format!("{error}: the RPC access setting in Sage doesn't allow it"),
        )
            .into_response(),
        Err(error @ (GateError::Refused(_) | GateError::NeedsApproval(_))) => {
            (StatusCode::FORBIDDEN, error.to_string()).into_response()
        }
    }
}

fn handle<T>(value: sage::Result<T>) -> Response
where
    T: Serialize,
{
    match value {
        Ok(data) => Json(data).into_response(),
        Err(error) => {
            if let Some(recipients) = error.recipient_errors() {
                return recipient_error_response(error.to_string(), recipients);
            }

            let status = match error.kind() {
                ErrorKind::Api | ErrorKind::Recipient | ErrorKind::VaultCustodyKey => {
                    StatusCode::BAD_REQUEST
                }
                ErrorKind::NotFound => StatusCode::NOT_FOUND,
                ErrorKind::Unauthorized => StatusCode::UNAUTHORIZED,
                ErrorKind::AlreadyRunning => StatusCode::CONFLICT,
                ErrorKind::DatabaseMigration
                | ErrorKind::SharedDatabaseMigration
                | ErrorKind::Wallet
                | ErrorKind::Internal
                | ErrorKind::Nfc => StatusCode::INTERNAL_SERVER_ERROR,
            };
            (status, error.to_string()).into_response()
        }
    }
}

/// The body of an error caused by recipients which couldn't be used.
#[derive(Serialize)]
struct RecipientErrorBody<'a> {
    kind: ErrorKind,
    reason: String,
    recipients: &'a [RecipientError],
}

/// Recipient errors are returned as JSON, so that callers can tell which recipients failed,
/// and confirm a changed handle by sending its new address in `confirmed_handles`. A handle
/// which changed is a conflict with what the caller expected, rather than a bad request.
fn recipient_error_response(reason: String, recipients: &[RecipientError]) -> Response {
    let status = if recipients
        .iter()
        .any(|recipient| recipient.kind == RecipientErrorKind::Changed)
    {
        StatusCode::CONFLICT
    } else {
        StatusCode::BAD_REQUEST
    };

    let body = RecipientErrorBody {
        kind: ErrorKind::Recipient,
        reason,
        recipients,
    };

    (status, Json(body)).into_response()
}

/// Runs the RPC server until it fails. This is what `sage-cli rpc start` runs.
pub async fn start_rpc(sage: Arc<RwLock<Sage>>) -> Result<()> {
    bind_rpc(sage).await?.serve().await
}

pub fn make_router(sage: Arc<RwLock<Sage>>) -> Router {
    api_router().with_state(AppState {
        gate: Gate::new(sage),
    })
}
