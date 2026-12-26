//! XCHandles methods.
//!
//! Resolving a handle (`wallet.resolveHandle`, `wallet.getHandle`) sends it to the XCHandles
//! API, so the app decides what is sent to an outside server. Those methods need
//! `wallet.resolve_handle`, which is externally observable and so can't be granted together
//! with secret access. Reading handles Sage already knows (`wallet.getHandles`,
//! `wallet.lookupAddressHandles`) never leaves the device, and needs `wallet.get_handles`.
//!
//! Handle history (the address a handle last resolved to, the address last sent to, and any
//! change from it) is shared by every wallet on the network, so it's only returned by the
//! methods which need `wallet.get_handles`. Resolving a handle returns what the lookup found,
//! and whether it changed hands, but not the addresses it was used with before. The gate leaves
//! those out, and refuses to refresh handles or list contacts through `wallet.getHandles`.

use async_trait::async_trait;
use sage::Error;
use sage_api::{GetHandle, GetHandles, HandleErrorCode, LookupAddressHandles, ResolveHandle};

use crate::{
    BridgeContext, BridgeHandleResult, BridgeMethod, BridgeMethodCapability,
    BridgeMethodHandleError, BridgeTools, RustBridgeRequest, gate_error, parse_required_params,
};

/// Maps a failed request to a bridge error, giving each kind of `XCHandles` failure its own
/// code so that apps can tell them apart.
fn handle_error(method: &str, error: &Error) -> BridgeMethodHandleError {
    let code = match error.handle_error_code() {
        Some(HandleErrorCode::InvalidHandle) => "invalid_handle",
        Some(HandleErrorCode::UnsupportedNetwork) => "unsupported_network",
        Some(HandleErrorCode::NotFound) => "handle_not_found",
        Some(HandleErrorCode::Expired) => "handle_expired",
        Some(HandleErrorCode::Unavailable) => "handle_unavailable",
        Some(HandleErrorCode::VerificationFailed) => "handle_verification_failed",
        None => "internal_error",
    };

    BridgeMethodHandleError::new(code, format!("{method} failed: {error}"))
}

#[derive(Debug, Clone, Copy)]
pub struct WalletResolveHandle;

#[async_trait]
impl BridgeMethod for WalletResolveHandle {
    fn name(&self) -> &'static str {
        "wallet.resolveHandle"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("resolve_handle")
    }

    async fn handle(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params: ResolveHandle = parse_required_params(self, request)?;
        let result = tools
            .session(ctx.app)
            .resolve_handle(params)
            .await
            .map_err(|err| gate_error(self, err, false, |err| handle_error(self.name(), &err)))?;

        Ok(Box::new(result))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WalletGetHandle;

#[async_trait]
impl BridgeMethod for WalletGetHandle {
    fn name(&self) -> &'static str {
        "wallet.getHandle"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("get_handle")
    }

    async fn handle(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params: GetHandle = parse_required_params(self, request)?;
        let result = tools
            .session(ctx.app)
            .get_handle(params)
            .await
            .map_err(|err| gate_error(self, err, false, |err| handle_error(self.name(), &err)))?;

        Ok(Box::new(result))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WalletGetHandles;

#[async_trait]
impl BridgeMethod for WalletGetHandles {
    fn name(&self) -> &'static str {
        "wallet.getHandles"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("get_handles")
    }

    async fn handle(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params: GetHandles = parse_required_params(self, request)?;
        let result = tools
            .session(ctx.app)
            .get_handles(params)
            .await
            .map_err(|err| gate_error(self, err, false, |err| handle_error(self.name(), &err)))?;

        Ok(Box::new(result))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct WalletLookupAddressHandles;

#[async_trait]
impl BridgeMethod for WalletLookupAddressHandles {
    fn name(&self) -> &'static str {
        "wallet.lookupAddressHandles"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::Wallet("lookup_address_handles")
    }

    async fn handle(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params: LookupAddressHandles = parse_required_params(self, request)?;
        let result = tools
            .session(ctx.app)
            .lookup_address_handles(params)
            .await
            .map_err(|err| gate_error(self, err, false, |err| handle_error(self.name(), &err)))?;

        Ok(Box::new(result))
    }
}

#[cfg(test)]
mod tests {
    use sage_wallet::{HandleError, XchandlesApiError, XchandlesError};

    use super::*;

    #[test]
    fn handle_errors_have_distinct_codes() {
        let code = |error: XchandlesError| handle_error("wallet.resolveHandle", &error.into()).code;

        assert_eq!(code(HandleError::InvalidCharacter.into()), "invalid_handle");
        assert_eq!(
            code(XchandlesError::UnsupportedNetwork),
            "unsupported_network"
        );
        assert_eq!(
            code(XchandlesApiError::HandleNotFound.into()),
            "handle_not_found"
        );
        assert_eq!(
            code(XchandlesApiError::HandleExpired.into()),
            "handle_expired"
        );
        assert_eq!(
            code(XchandlesApiError::IndexStale.into()),
            "handle_unavailable"
        );
        assert_eq!(
            code(XchandlesError::InvalidLineage),
            "handle_verification_failed"
        );
        assert_eq!(
            handle_error("wallet.getHandles", &Error::NotLoggedIn).code,
            "internal_error"
        );
    }
}
