pub(crate) use sage_wallet_methods::MethodError as BridgeMethodHandleError;

use async_trait::async_trait;
use sage_auth::{Access, policy_for};
use sage_wallet_methods::WalletMethod;
use serde::de::DeserializeOwned;

use crate::{
    AccessRefused, AppState, AppsHostState, BridgeCapability, RustBridgeApprovalBody,
    RustBridgeApprovalRequest, RustBridgeRequest, SharedSageApp, SystemBridgeCapability,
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

    /// The shared wallet method this is, if any. These don't use `handle` or `approval_request`.
    fn wallet_method(&self) -> Option<&'static dyn WalletMethod> {
        None
    }

    async fn handle(
        &self,
        _ctx: BridgeContext<'_>,
        _tools: BridgeTools<'_>,
        _request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        Err(BridgeMethodHandleError::internal_error(format!(
            "{} has no handler",
            self.name()
        )))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BridgeMethodCapability {
    Ungated,
    Required(BridgeCapability),
    /// A wallet operation, which the gate checks.
    Wallet(&'static str),
}

#[derive(Debug)]
pub(crate) struct BridgeContext<'a> {
    pub app: &'a SharedSageApp,
    /// What the user approved, if a dialog asked them.
    pub approved: Option<&'a RustBridgeApprovalBody>,
}

#[derive(Debug)]
pub(crate) enum BridgeTools<'a> {
    Desktop(DesktopTools<'a>),
    #[cfg(test)]
    Headless(&'a AppsHostState),
}

impl<'a> std::ops::Deref for BridgeTools<'a> {
    type Target = DesktopTools<'a>;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Desktop(tools) => tools,
            #[cfg(test)]
            Self::Headless(_) => panic!("this method requires a webview runtime"),
        }
    }
}

#[derive(Debug)]
pub(crate) struct DesktopTools<'a> {
    pub app_handle: &'a tauri::AppHandle,
    pub app_state: &'a tauri::State<'a, AppState>,
    pub host_state: &'a tauri::State<'a, AppsHostState>,
}

pub(crate) type BridgeApprovalRequestResult =
    Result<Option<RustBridgeApprovalRequest>, BridgeMethodHandleError>;

pub(crate) type BridgeHandleResult =
    Result<Box<dyn erased_serde::Serialize + Send>, BridgeMethodHandleError>;

impl BridgeMethodCapability {
    /// What an app must hold. The policy table says so for wallet operations.
    pub(crate) fn required(self) -> Option<BridgeCapability> {
        match self {
            Self::Ungated => None,
            Self::Required(capability) => Some(capability),
            Self::Wallet(operation) => match policy_for(operation) {
                Some(Access::Grant(policy)) => {
                    UserBridgeCapability::from_key(policy.capability.key()).map(Into::into)
                }
                Some(Access::OwnerOnly) | None => None,
            },
        }
    }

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

pub(crate) fn ensure_user_has_not_fixed_access(
    ctx: &BridgeContext<'_>,
) -> Result<(), BridgeMethodHandleError> {
    ctx.app
        .with(|app| app.granted_permissions().ensure_app_may_add())
        .map_err(|err| BridgeMethodHandleError::new("permission_denied", err.to_string()))
}

/// Says why a permission the user approved couldn't be added.
pub(crate) fn grant_failed(what: &str, err: &anyhow::Error) -> BridgeMethodHandleError {
    if err.is::<AccessRefused>() {
        return BridgeMethodHandleError::new("permission_denied", err.to_string());
    }
    BridgeMethodHandleError::internal_error(format!("failed to grant requested {what}: {err}"))
}
