//! Dispatches the Tauri commands that map directly onto a [`Sage`] endpoint.
//!
//! These are the same endpoints the desktop app registers with `impl_endpoints_tauri!`, so the
//! sandbox stays in sync with the app as endpoints are added.

use std::pin::Pin;

use sage::Sage;
use sage_api::{wallet_connect::*, *};
use sage_api_macro::impl_endpoints_tauri;
use serde_json::Value;

use crate::BridgeError;

impl_endpoints_tauri! {
    /// Calls the endpoint named `command`, or returns `None` if there isn't one.
    pub async fn call_endpoint(sage: &mut Sage, command: &str, req: Value) -> Option<Result<Value, BridgeError>> {
        let result = match command {
            (repeat endpoint_string => boxed(move || async move {
                match serde_json::from_value::<Endpoint>(req) {
                    Ok(req) => sage.endpoint(req) maybe_await .map_err(BridgeError::from).and_then(BridgeError::to_value),
                    Err(error) => Err(BridgeError::invalid_request(&error)),
                }
            }).await,)
            _ => return None,
        };

        Some(result)
    }
}

/// Creates the future here rather than in the caller. Without optimizations, the caller's stack frame
/// would have room for every endpoint's future at once, which is too much for a thread.
fn boxed<'a, T, F>(future: impl FnOnce() -> F) -> Pin<Box<dyn Future<Output = T> + Send + 'a>>
where
    F: Future<Output = T> + Send + 'a,
{
    Box::pin(future())
}
