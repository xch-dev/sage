use async_trait::async_trait;
use sage::Sage;
use serde::de::DeserializeOwned;
use tokio::sync::RwLockReadGuard;

use crate::{
    AppState, AppsHostState, BridgeCapability, RustBridgeApprovalRequest,
    RustBridgeApprovalResponse, RustBridgeRequest, SharedSageApp, SystemBridgeCapability,
    UserBridgeCapability,
};

#[async_trait]
pub(crate) trait BridgeMethod: Send + Sync {
    fn name(&self) -> &'static str;
    fn capability(&self) -> BridgeMethodCapability;

    fn deprecated_in_favor_of(&self) -> Option<&'static str> {
        None
    }

    fn approval_request(
        &self,
        ctx: BridgeContext<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        let _ = (ctx, request);
        Ok(None)
    }

    async fn prepare_approval(
        &self,
        ctx: BridgeContext<'_>,
        _tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        self.approval_request(ctx, request)
    }

    /// Whether an approval only covers the wallet that was active when it was requested. These
    /// methods must act through [`BridgeTools::lock_wallet`], so that the wallet can't change
    /// after it's checked.
    fn binds_approval_to_wallet(&self) -> bool {
        false
    }

    /// Whether the method signs with the wallet's keys. Watch wallets have none, so these are
    /// refused before the user is asked to approve them.
    fn requires_signing(&self) -> bool {
        false
    }

    /// Whether the method signs with the key of one of the wallet's addresses, which a vault's don't
    /// have.
    fn signs_with_public_key(&self) -> bool {
        false
    }

    /// Override only when approved execution differs from the normal request path.
    async fn handle_approved(
        &self,
        _approval: &RustBridgeApprovalRequest,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
        response: Option<&RustBridgeApprovalResponse>,
    ) -> BridgeHandleResult {
        if response.is_some() {
            return Err(BridgeMethodHandleError::invalid_request(format!(
                "{} does not accept approval response data",
                self.name()
            )));
        }

        self.handle(ctx, tools, request).await
    }

    async fn handle(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BridgeMethodCapability {
    Ungated,
    Required(BridgeCapability),
}

#[derive(Debug)]
pub(crate) struct BridgeContext<'a> {
    pub app: &'a SharedSageApp,
}

#[derive(Debug)]
pub(crate) struct BridgeTools<'a> {
    pub app_handle: &'a tauri::AppHandle,
    pub app_state: &'a tauri::State<'a, AppState>,
    pub host_state: &'a tauri::State<'a, AppsHostState>,
    /// The wallet the user approved the request for, if the approval is bound to one.
    pub approved_fingerprint: Option<u32>,
}

impl<'a> BridgeTools<'a> {
    /// Locks Sage to act on the active wallet, which can't change while the guard is held. Fails if
    /// the request was approved for another wallet.
    pub async fn lock_wallet(&self) -> Result<RwLockReadGuard<'a, Sage>, BridgeMethodHandleError> {
        lock_approved_wallet(self.app_state, self.approved_fingerprint).await
    }
}

async fn lock_approved_wallet(
    app_state: &AppState,
    approved_fingerprint: Option<u32>,
) -> Result<RwLockReadGuard<'_, Sage>, BridgeMethodHandleError> {
    let sage = app_state.read().await;

    if let Some(approved_fingerprint) = approved_fingerprint
        && active_wallet_fingerprint(&sage) != Some(approved_fingerprint)
    {
        return Err(BridgeMethodHandleError::wallet_changed());
    }

    Ok(sage)
}

pub(crate) fn active_wallet_fingerprint(sage: &Sage) -> Option<u32> {
    sage.wallet().map(|wallet| wallet.fingerprint).ok()
}

#[derive(Debug, Clone)]
pub(crate) struct BridgeMethodHandleError {
    pub code: &'static str,
    pub message: String,
}

pub(crate) type BridgeApprovalRequestResult =
    Result<Option<RustBridgeApprovalRequest>, BridgeMethodHandleError>;

impl BridgeMethodHandleError {
    pub(super) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(crate) fn wallet_changed() -> Self {
        Self::new(
            "wallet_changed",
            "Active wallet changed since the approval was requested",
        )
    }

    pub(super) fn invalid_request(message: impl Into<String>) -> Self {
        Self::new("invalid_request", message)
    }

    pub(super) fn internal_error(message: impl Into<String>) -> Self {
        Self::new("internal_error", message)
    }
}

pub(crate) type BridgeHandleResult =
    Result<Box<dyn erased_serde::Serialize + Send>, BridgeMethodHandleError>;

impl BridgeMethodCapability {
    pub(super) fn ungated() -> Self {
        Self::Ungated
    }

    pub(super) fn user(cap: UserBridgeCapability) -> Self {
        Self::Required(BridgeCapability::User(cap))
    }

    pub(super) fn system(cap: SystemBridgeCapability) -> Self {
        Self::Required(BridgeCapability::System(cap))
    }
}

pub(crate) fn parse_required_params<T>(
    method: &impl BridgeMethod,
    request: &RustBridgeRequest,
) -> Result<T, BridgeMethodHandleError>
where
    T: DeserializeOwned,
{
    let Some(params_json) = request.params_json.as_deref() else {
        return Err(BridgeMethodHandleError::new(
            "invalid_request",
            format!("{} requires params", method.name()),
        ));
    };

    serde_json::from_str(params_json).map_err(|err| {
        BridgeMethodHandleError::new(
            "invalid_request",
            format!("Failed to decode {} params: {err}", method.name()),
        )
    })
}

pub(crate) fn parse_optional_params<T>(
    method: &impl BridgeMethod,
    request: &RustBridgeRequest,
) -> Result<T, BridgeMethodHandleError>
where
    T: DeserializeOwned + Default,
{
    let Some(params_json) = request.params_json.as_deref() else {
        return Ok(T::default());
    };

    serde_json::from_str(params_json).map_err(|err| {
        BridgeMethodHandleError::new(
            "invalid_request",
            format!("Failed to decode {} params: {err}", method.name()),
        )
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use rustls::crypto::aws_lc_rs::default_provider;
    use sage_api::{ImportWallet, Login, Logout};
    use tempfile::TempDir;
    use tokio::sync::RwLock;

    use super::*;

    async fn import(sage: &mut Sage, key: &str) -> u32 {
        sage.import_wallet(ImportWallet {
            name: "Test".to_string(),
            key: key.to_string(),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: true,
            login: true,
            emoji: None,
        })
        .await
        .expect("failed to import a wallet")
        .fingerprint
    }

    #[tokio::test]
    async fn an_approval_only_locks_the_wallet_it_was_given_for() {
        let _ = default_provider().install_default();

        let dir = TempDir::new().unwrap();
        let mut sage = Sage::new(dir.path(), true);
        let _events = sage.initialize().await.expect("failed to initialize Sage");
        let other = import(&mut sage, &format!("{}about", "abandon ".repeat(11))).await;
        let approved = import(&mut sage, &format!("{}wrong", "zoo ".repeat(11))).await;
        assert_ne!(approved, other);

        let state: AppState = Arc::new(RwLock::new(sage));

        let sage = lock_approved_wallet(&state, Some(approved)).await.unwrap();
        assert_eq!(active_wallet_fingerprint(&sage), Some(approved));
        // The wallet can't be switched while the method acts on it.
        assert!(state.try_write().is_err());
        drop(sage);

        // A switch that gets the lock first is noticed by the method waiting for it.
        let mut switching = state.write().await;
        let waiting = tokio::spawn({
            let state = state.clone();
            async move {
                lock_approved_wallet(&state, Some(approved))
                    .await
                    .map(|_| ())
            }
        });
        tokio::task::yield_now().await;
        assert!(!waiting.is_finished());
        switching.login(Login { fingerprint: other }).await.unwrap();
        drop(switching);
        assert_eq!(waiting.await.unwrap().unwrap_err().code, "wallet_changed");

        // Requests that didn't need approval use whichever wallet is active.
        let sage = lock_approved_wallet(&state, None).await.unwrap();
        assert_eq!(active_wallet_fingerprint(&sage), Some(other));
        drop(sage);

        state.write().await.logout(Logout {}).await.unwrap();
        let error = lock_approved_wallet(&state, Some(approved))
            .await
            .map(|_| ())
            .unwrap_err();
        assert_eq!(error.code, "wallet_changed");
    }
}
