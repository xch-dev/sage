use async_trait::async_trait;
use sage_auth::{Caller, CallerId, CallerLookupError, CallerSource, WalletScope};

use crate::{SageAppWalletScope, SharedSageApp, UserBridgeCapability};

/// The app as the gate sees it. Grant and scope changes update the running app in place, so this
/// always gives the current ones.
pub(crate) struct AppCallerSource(SharedSageApp);

impl AppCallerSource {
    pub(crate) fn new(app: &SharedSageApp) -> Self {
        Self(app.clone())
    }
}

#[async_trait]
impl CallerSource for AppCallerSource {
    async fn resolve(&self) -> Result<Caller, CallerLookupError> {
        // Read together, so an edit can't pair old grants with a new scope.
        Ok(self.0.with(|app| Caller {
            id: CallerId::App(app.common().id().to_string()),
            capabilities: app
                .effective_capabilities()
                .into_iter()
                .filter_map(UserBridgeCapability::shared_capability)
                .collect(),
            wallet_scope: match app.common().wallet_scope() {
                SageAppWalletScope::AllWallets => WalletScope::AllWallets,
                SageAppWalletScope::SelectedWallets { fingerprints } => {
                    WalletScope::SelectedWallets {
                        fingerprints: fingerprints.clone(),
                    }
                }
            },
        }))
    }
}

#[cfg(test)]
mod tests {
    use UserBridgeCapability::*;
    use sage_auth::{CallerId, CallerSource, Capability, WalletScope};

    use super::*;
    use crate::{app, sage_app};

    async fn capabilities(app: &SharedSageApp) -> Vec<Capability> {
        let caller = AppCallerSource::new(app).resolve().await.unwrap();
        assert_eq!(caller.id, CallerId::App("app-id".to_string()));
        assert_eq!(caller.wallet_scope, WalletScope::AllWallets);
        caller.capabilities.into_iter().collect()
    }

    #[tokio::test]
    async fn a_required_capability_the_user_cannot_toggle_is_granted() {
        let app = SharedSageApp::new(sage_app(&[WalletGetXchUsdPrice], &[]));
        assert_eq!(capabilities(&app).await, [Capability::WalletGetXchUsdPrice]);
    }

    #[tokio::test]
    async fn app_only_grants_are_left_out() {
        let app = app(&[
            WalletListenSelectedWalletChanged,
            StoragePersistentWebview,
            WalletGetCoins,
        ]);
        assert_eq!(capabilities(&app).await, [Capability::WalletGetCoins]);
    }

    #[tokio::test]
    async fn a_grant_change_applies_to_the_next_call() {
        let app = app(&[WalletGetCoins, WalletSendXch]);
        let source = AppCallerSource::new(&app);
        assert_eq!(source.resolve().await.unwrap().capabilities.len(), 2);
        app.replace_committed(sage_app(&[], &[WalletGetCoins]));
        assert_eq!(
            source.resolve().await.unwrap().capabilities,
            [Capability::WalletGetCoins].into()
        );
    }

    #[tokio::test]
    async fn the_apps_wallets_are_its_scope() {
        let mut sage_app = sage_app(&[], &[]);
        sage_app
            .common_mut()
            .update_wallet_scope(SageAppWalletScope::SelectedWallets {
                fingerprints: vec![7],
            });
        let app = SharedSageApp::new(sage_app);
        let caller = AppCallerSource::new(&app).resolve().await.unwrap();
        assert!(caller.wallet_scope.allows(7) && !caller.wallet_scope.allows(8));
    }
}
