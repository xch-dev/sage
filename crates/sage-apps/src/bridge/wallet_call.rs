use std::sync::Arc;

use async_trait::async_trait;
use sage::MakeOfferRoyalties;
use sage_api::{
    GetNetwork, GetSecretKey, GetWallet, MakeOffer, SendXch, SignCoinSpends,
    wallet_connect::SignMessageWithPublicKey,
};
use sage_auth::{Approval, ApprovalChange, ApprovalRequest, Gate, GateError, Pending, Session};
use serde::Deserialize;

use crate::{
    AppCallerSource, BridgeHandleResult, BridgeMethod, BridgeMethodCapability,
    BridgeMethodHandleError, PendingAppApproval, RustBridgeApprovalBody,
    RustBridgeApprovalResponse, RustBridgeRequest, SharedSageApp, WalletCreateOfferResult,
    WalletSignCoinSpendsResult, WalletSignMessageResult, approve_send_xch, create_offer_approval,
    gate_error, send_xch_approval, sign_coin_spends_approval,
};

/// A wallet call that may wait for approval. The value the user is asked about is the one that
/// runs, so the app's request is never read again.
#[derive(Debug, Clone)]
pub(crate) enum WalletCall {
    GetSecretKey(GetSecretKey),
    SendXch(SendXch),
    SignCoinSpends(SignCoinSpends),
    SignMessage(SignMessageWithPublicKey),
    CreateOffer {
        offer: MakeOffer,
        /// What the user is shown. The offer isn't made if it would pay anything else.
        royalties: MakeOfferRoyalties,
    },
}

impl WalletCall {
    /// What the user is shown.
    async fn approval_body(
        &self,
        gate: &Gate,
    ) -> Result<RustBridgeApprovalBody, BridgeMethodHandleError> {
        match self {
            Self::GetSecretKey(request) => Ok(RustBridgeApprovalBody::GetSecretKey {
                fingerprint: request.fingerprint,
            }),
            Self::SendXch(request) => Ok(send_xch_approval(gate, request).await),
            Self::SignCoinSpends(request) => sign_coin_spends_approval(gate, request).await,
            Self::SignMessage(request) => Ok(RustBridgeApprovalBody::SignMessage {
                message: request.message.clone(),
                public_key: request.public_key.clone(),
            }),
            Self::CreateOffer { offer, royalties } => {
                create_offer_approval(gate, offer, royalties).await
            }
        }
    }

    /// What the user chose to change about the call.
    fn change(
        &self,
        method: &str,
        response: Option<&RustBridgeApprovalResponse>,
    ) -> Result<Option<ApprovalChange>, BridgeMethodHandleError> {
        match (self, response) {
            (Self::SendXch(request), response) => approve_send_xch(request, response).map(Some),
            (_, None) => Ok(None),
            (_, Some(_)) => Err(BridgeMethodHandleError::invalid_request(format!(
                "{method} does not accept approval response data"
            ))),
        }
    }

    /// The call as it was approved, with what the user changed.
    fn approved(self, approval: &Approval) -> Result<Self, serde_json::Error> {
        Ok(match self {
            Self::SendXch(_) => Self::SendXch(SendXch::deserialize(&approval.request().request)?),
            // The user can't change these.
            call @ (Self::GetSecretKey(_)
            | Self::SignCoinSpends(_)
            | Self::SignMessage(_)
            | Self::CreateOffer { .. }) => call,
        })
    }

    async fn run(
        self,
        session: Session,
    ) -> Result<Box<dyn erased_serde::Serialize + Send>, GateError> {
        Ok(match self {
            Self::GetSecretKey(request) => Box::new(session.get_secret_key(request).await?),
            Self::SendXch(request) => Box::new(session.send_xch(request).await?),
            Self::SignCoinSpends(request) => Box::new(WalletSignCoinSpendsResult::from(
                session.sign_coin_spends(request).await?,
            )),
            Self::SignMessage(request) => Box::new(WalletSignMessageResult::from(
                session.sign_message_with_public_key(request).await?,
            )),
            Self::CreateOffer { offer, royalties } => Box::new(WalletCreateOfferResult::from(
                session.make_offer_with_royalties(offer, &royalties).await?,
            )),
        })
    }
}

/// A method that runs a [`WalletCall`].
#[async_trait]
pub(crate) trait WalletCallMethod: BridgeMethod {
    /// Validates the app's request.
    async fn call(
        &self,
        gate: &Gate,
        request: &RustBridgeRequest,
    ) -> Result<WalletCall, BridgeMethodHandleError>;

    fn wallet_error(&self, error: sage::Error) -> BridgeMethodHandleError {
        BridgeMethodHandleError::internal_error(format!("{} failed: {error}", self.name()))
    }
}

#[expect(clippy::large_enum_variant)]
pub(crate) enum Started {
    Done(BridgeHandleResult),
    NeedsApproval {
        needed: ApprovalRequest,
        body: RustBridgeApprovalBody,
        call: WalletCall,
    },
}

/// Refuses what the app may not do, before its request is parsed.
async fn precheck(
    gate: &Gate,
    app: &SharedSageApp,
    method: &dyn BridgeMethod,
) -> Result<(), BridgeMethodHandleError> {
    let BridgeMethodCapability::Wallet(operation) = method.capability() else {
        return Ok(());
    };
    app_session(gate, app)
        .precheck(operation)
        .await
        .map_err(|err| {
            gate_error(method, err, false, |err| {
                BridgeMethodHandleError::internal_error(err.to_string())
            })
        })
}

fn app_session(gate: &Gate, app: &SharedSageApp) -> Session {
    gate.session(Arc::new(AppCallerSource::new(app)))
}

/// Runs a wallet method that never needs approval.
pub(crate) async fn run_wallet_method(
    gate: &Gate,
    app: &SharedSageApp,
    method: &dyn BridgeMethod,
    request: &RustBridgeRequest,
) -> BridgeHandleResult {
    precheck(gate, app, method).await?;
    handle_as_app(gate, app, method, request).await
}

/// The gate checks the app again under the lock that the operation runs under.
async fn handle_as_app(
    gate: &Gate,
    app: &SharedSageApp,
    method: &dyn BridgeMethod,
    request: &RustBridgeRequest,
) -> BridgeHandleResult {
    method.handle_wallet(app_session(gate, app), request).await
}

/// Runs the call, unless the gate says that the user has to approve it first.
pub(crate) async fn start_wallet_call(
    gate: &Gate,
    app: &SharedSageApp,
    method: &dyn WalletCallMethod,
    request: &RustBridgeRequest,
) -> Result<Started, BridgeMethodHandleError> {
    precheck(gate, app, method).await?;
    let call = method.call(gate, request).await?;
    let session = app_session(gate, app);

    Ok(match Box::pin(call.clone().run(session)).await {
        Ok(result) => Started::Done(Ok(result)),
        Err(GateError::NeedsApproval(needed)) => {
            Box::pin(ask_for_approval(gate, *needed, call)).await?
        }
        Err(err) => Started::Done(Err(gate_error(method, err, false, |err| {
            method.wallet_error(err)
        }))),
    })
}

/// Builds what the user is shown. That reads the wallet again, so it's refused if the wallet or
/// network isn't the one the approval is for any more.
async fn ask_for_approval(
    gate: &Gate,
    needed: ApprovalRequest,
    call: WalletCall,
) -> Result<Started, BridgeMethodHandleError> {
    let body = call.approval_body(gate).await;

    let unreadable = |err: GateError| BridgeMethodHandleError::internal_error(err.to_string());
    let open = gate
        .owner()
        .get_wallet(GetWallet { fingerprint: None })
        .await
        .map_err(unreadable)?;
    let network = gate
        .owner()
        .get_network(GetNetwork {})
        .await
        .map_err(unreadable)?;
    if open.wallet.map(|wallet| wallet.fingerprint) != needed.fingerprint
        || network.network.name != needed.network
    {
        return Err(BridgeMethodHandleError::wallet_changed());
    }

    Ok(Started::NeedsApproval {
        needed,
        body: body?,
        call,
    })
}

/// Runs a call that the user approved.
pub(crate) async fn finish_wallet_call(
    gate: &Gate,
    app: &SharedSageApp,
    method: &dyn WalletCallMethod,
    mut pending: Pending<PendingAppApproval>,
    response: Option<&RustBridgeApprovalResponse>,
    now_ms: u64,
) -> BridgeHandleResult {
    let refused = |err| gate_error(method, err, true, |err| method.wallet_error(err));
    let missing = || {
        BridgeMethodHandleError::internal_error(format!(
            "{} was approved without a wallet call",
            method.name()
        ))
    };

    let call = pending.data.call.take().ok_or_else(missing)?;
    let change = call.change(method.name(), response)?;
    let (approval, _) = pending
        .approve(change, now_ms)
        .map_err(|(refusal, _)| refused(refusal.into()))?;
    let approval = approval.ok_or_else(missing)?;
    let call = call
        .approved(&approval)
        .map_err(|err| BridgeMethodHandleError::internal_error(err.to_string()))?;
    let session = app_session(gate, app).with_approval(approval);

    Box::pin(call.run(session)).await.map_err(refused)
}

#[cfg(test)]
mod tests {
    use sage_api::{GetDerivations, ImportWatchWallet, Login, Logout, SetNetworkOverride};
    use sage_auth::{
        APPROVAL_TIMEOUT_MS, Access, ApprovalQueue, GateError, Pendable, Pending, WalletRule,
        policy_for,
    };
    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;
    use crate::{
        AppState, BridgeCapability, BridgeRegistry, BridgeRegistryKind, RustBridgeApprovalRequest,
        SYSTEM_APP_DONATION_ID, SageAppWalletScope, SageRequestedPermissions,
        UserBridgeCapability::{self, *},
        WalletSendXchApprovalResponse, app, bridge_request, builtin_system_app_spec,
        get_user_capability_definition, login, sage_app, two_wallets, unix_timestamp_ms,
    };

    struct Bridge {
        state: AppState,
        gate: Gate,
        app: SharedSageApp,
        first: u32,
        second: u32,
        _dir: TempDir,
    }

    impl Bridge {
        async fn new(granted: &[UserBridgeCapability]) -> Self {
            let (state, first, second, dir) = two_wallets().await;
            Self {
                gate: Gate::new(state.clone()),
                app: app(granted),
                state,
                first,
                second,
                _dir: dir,
            }
        }

        /// Grants only what `method` needs. An app can't hold the secret key and send as well.
        fn grant(&self, method: &str) {
            self.grant_in(method, SageAppWalletScope::AllWallets);
        }

        fn grant_in(&self, method: &str, scope: SageAppWalletScope) {
            let registry = BridgeRegistry::new(BridgeRegistryKind::User);
            let capability = registry.get(method).unwrap().capability().required();
            let Some(BridgeCapability::User(capability)) = capability else {
                panic!("{method} doesn't need a grant");
            };
            let mut app = sage_app(&[], &[capability]);
            app.common_mut().update_wallet_scope(scope);
            self.app.replace_committed(app);
        }

        async fn start(&self, method: &str, params: &Value) -> Result<Started, &'static str> {
            let registry = BridgeRegistry::new(BridgeRegistryKind::User);
            let request = bridge_request(method, params);
            let method = registry.get(method).unwrap().wallet_call().unwrap();
            start_wallet_call(&self.gate, &self.app, method, &request)
                .await
                .map_err(|err| err.code)
        }

        /// Asks for approval, and returns what the user decides on.
        async fn ask(&self, method: &str, params: &Value) -> Pending<PendingAppApproval> {
            let Ok(started) = self.start(method, params).await else {
                panic!("{method} was refused");
            };
            self.queue(method, params, started)
        }

        fn queue(
            &self,
            method: &str,
            params: &Value,
            started: Started,
        ) -> Pending<PendingAppApproval> {
            let Started::NeedsApproval { needed, body, call } = started else {
                panic!("{method} didn't ask for approval");
            };
            let data = PendingAppApproval {
                app_id: self.app.id(),
                registry_kind: BridgeRegistryKind::User,
                approval: RustBridgeApprovalRequest { body },
                request: bridge_request(method, params),
                call: Some(call),
                waiting_request: None,
            };
            let mut queue = ApprovalQueue::default();
            let id = queue
                .insert(
                    Pendable::Operation(needed),
                    data,
                    now(),
                    APPROVAL_TIMEOUT_MS,
                )
                .unwrap();
            queue.take(&id).unwrap()
        }

        /// Asks for approval of a call that a test changed.
        async fn ask_again(&self, call: WalletCall) -> Started {
            let session = app_session(&self.gate, &self.app);
            let Err(GateError::NeedsApproval(needed)) = Box::pin(call.clone().run(session)).await
            else {
                panic!("the call didn't need approval");
            };
            Box::pin(ask_for_approval(&self.gate, *needed, call))
                .await
                .unwrap_or_else(|err| panic!("{}", err.message))
        }

        async fn approve(
            &self,
            pending: Pending<PendingAppApproval>,
            response: Option<&RustBridgeApprovalResponse>,
        ) -> Result<Value, BridgeMethodHandleError> {
            let registry = BridgeRegistry::new(BridgeRegistryKind::User);
            let method = registry.get(&pending.data.request.method).unwrap();
            let method = method.wallet_call().unwrap();
            finish_wallet_call(&self.gate, &self.app, method, pending, response, now())
                .await
                .map(|result| {
                    erased_serde::serialize(&*result, serde_json::value::Serializer).unwrap()
                })
        }

        async fn approval_code(&self, pending: Pending<PendingAppApproval>) -> &'static str {
            let fee = fee("0");
            let sends = pending.data.request.method == "wallet.sendXch";
            let error = self.approve(pending, sends.then_some(&fee)).await;
            error.unwrap_err().code
        }

        async fn login_watch_wallet(&self) {
            let watch = ImportWatchWallet {
                name: "Watch".to_string(),
                addresses: vec![ADDRESS.to_string()],
                login: true,
                emoji: None,
            };
            let mut sage = self.state.write().await;
            sage.import_watch_wallet(watch).await.unwrap();
        }

        async fn public_key(&self) -> String {
            let derivations = GetDerivations {
                hardened: false,
                offset: 0,
                limit: 1,
            };
            let response = self.gate.owner().get_derivations(derivations).await;
            response.unwrap().derivations.remove(0).public_key
        }
    }

    /// The wallet has no coins, so a send that got past the gate fails there.
    fn assert_reached_wallet(started: Result<Started, &'static str>) {
        let Ok(Started::Done(Err(error))) = started else {
            panic!("the send didn't run");
        };
        assert_eq!(error.code, "internal_error");
        assert!(error.message.starts_with("wallet.sendXch failed: "));
        assert!(!error.message.contains("approval"), "{}", error.message);
    }

    fn now() -> u64 {
        unix_timestamp_ms() as u64
    }

    fn fee(fee: &str) -> RustBridgeApprovalResponse {
        RustBridgeApprovalResponse::SendXch(WalletSendXchApprovalResponse {
            selected_fee: fee.to_string(),
            confirmed_address: None,
        })
    }

    fn send_to(address: &str) -> Value {
        json!({ "address": address, "amount": "1", "fee": "9000" })
    }

    const ADDRESS: &str = "txch19hutewzq3z4l6y3fsw5laatre79tuz5p43jlvag0yz466xx9l7vs4vnpem";

    /// Spends a coin whose puzzle returns its solution, with a solution that has no conditions.
    fn coin_spend() -> Value {
        json!({
            "coin": {
                "parent_coin_info": "11".repeat(32),
                "puzzle_hash": "9dcf97a184f32623d11a73124ceb99a5709b083721e878a16d78f596718ba7b2",
                "amount": 1000
            },
            "puzzle_reveal": "01",
            "solution": "80"
        })
    }

    /// Requests that ask for approval, one for each method.
    fn requests() -> [(&'static str, Value); 5] {
        [
            ("wallet.getSecretKey", json!({})),
            ("wallet.sendXch", send_to(ADDRESS)),
            (
                "wallet.signMessage",
                json!({ "message": "hi", "publicKey": "a".repeat(96) }),
            ),
            (
                "wallet.createOffer",
                json!({ "offerAssets": [{ "amount": 1000 }], "requestAssets": [] }),
            ),
            (
                "wallet.signCoinSpends",
                json!({ "coinSpends": [coin_spend()], "partialSign": true }),
            ),
        ]
    }

    /// A request for each wallet method that never needs approval.
    fn direct_requests() -> [(&'static str, Value); 23] {
        let page = || json!({ "offset": 0, "limit": 10, "ascending": true, "find_value": null });
        [
            ("wallet.checkAddress", json!({ "address": ADDRESS })),
            (
                "wallet.filterUnlockedCoins",
                json!({ "coinNames": ["11".repeat(32)] }),
            ),
            ("wallet.getAssetBalance", json!({})),
            ("wallet.getAssetCoins", json!({})),
            ("wallet.getCoins", page()),
            ("wallet.getCoinsByIds", json!({ "coin_ids": [] })),
            ("wallet.getContacts", page()),
            (
                "wallet.getDerivations",
                json!({ "hardened": false, "offset": 0, "limit": 1 }),
            ),
            ("wallet.getHandle", json!({ "handle": "alice" })),
            ("wallet.getHandles", page()),
            ("wallet.getPendingTransactions", json!({})),
            ("wallet.getPublicKeys", json!({})),
            ("wallet.getSpendableCoinCount", json!({ "asset_id": null })),
            ("wallet.getSyncStatus", json!({})),
            ("wallet.getTransaction", json!({ "height": 1 })),
            ("wallet.getTransactions", page()),
            ("wallet.getVersion", json!({})),
            ("wallet.getWallet", json!({})),
            ("wallet.getXchUsdPrice", json!({})),
            ("wallet.lookupAddressContacts", json!({ "addresses": [] })),
            ("wallet.lookupAddressHandles", json!({ "addresses": [] })),
            ("wallet.resolveHandle", json!({ "handle": "alice" })),
            (
                "wallet.sendTransaction",
                json!({ "spendBundle": {
                    "coin_spends": [coin_spend()],
                    "aggregated_signature": format!("c0{}", "00".repeat(95)),
                } }),
            ),
        ]
    }

    #[tokio::test]
    async fn a_method_without_approval_is_checked_as_it_runs() {
        let bridge = Bridge::new(&[]).await;
        let registry = BridgeRegistry::new(BridgeRegistryKind::User);
        let requests = direct_requests();

        let mut methods: Vec<_> = registry
            .iter()
            .filter(|(_, method)| {
                matches!(method.capability(), BridgeMethodCapability::Wallet(_))
                    && method.wallet_call().is_none()
            })
            .map(|(name, _)| name)
            .collect();
        methods.sort_unstable();
        assert_eq!(methods, requests.each_ref().map(|(name, _)| *name));

        // Skips the check that comes before parsing, which would refuse these first.
        for (name, params) in &requests {
            let method = registry.get(name).unwrap();
            let request = bridge_request(name, params);
            let result = handle_as_app(&bridge.gate, &bridge.app, method, &request).await;
            assert_eq!(result.err().unwrap().code, "permission_denied", "{name}");
        }

        login(&bridge.state, bridge.second).await;
        for (name, params) in &requests {
            let method = registry.get(name).unwrap();
            let BridgeMethodCapability::Wallet(operation) = method.capability() else {
                unreachable!();
            };
            let Some(Access::Grant(policy)) = policy_for(operation) else {
                panic!("{name} can't be granted");
            };
            if matches!(policy.wallet, WalletRule::None) {
                continue;
            }
            let scope = SageAppWalletScope::SelectedWallets {
                fingerprints: vec![bridge.first],
            };
            bridge.grant_in(name, scope);
            let request = bridge_request(name, params);
            let result = handle_as_app(&bridge.gate, &bridge.app, method, &request).await;
            assert_eq!(
                result.err().unwrap().code,
                "app_not_enabled_for_scope",
                "{name}"
            );
        }
    }

    #[tokio::test]
    async fn a_method_without_approval_runs_with_the_grant() {
        let bridge = Bridge::new(&[]).await;
        let registry = BridgeRegistry::new(BridgeRegistryKind::User);
        let run = async |name: &str, params: Value| {
            let method = registry.get(name).unwrap();
            let request = bridge_request(name, &params);
            run_wallet_method(&bridge.gate, &bridge.app, method, &request)
                .await
                .map(|result| {
                    erased_serde::serialize(&*result, serde_json::value::Serializer).unwrap()
                })
                .map_err(|err| err.code)
        };

        let malformed = json!({ "refresh": 1 });
        assert_eq!(
            run("wallet.getHandles", malformed.clone()).await,
            Err("permission_denied")
        );
        bridge.grant("wallet.getHandles");
        assert_eq!(
            run("wallet.getHandles", malformed).await,
            Err("invalid_request")
        );
        let mut params = json!({ "offset": 0, "limit": 10 });
        assert!(run("wallet.getHandles", params.clone()).await.is_ok());
        // Only the owner may refresh, so this shows that the method runs as the app.
        params["refresh"] = json!(true);
        assert_eq!(
            run("wallet.getHandles", params).await,
            Err("invalid_request")
        );

        bridge.grant("wallet.getWallet");
        let wallet = run("wallet.getWallet", json!({})).await.unwrap();
        assert_eq!(wallet["wallet"]["fingerprint"], bridge.first);
    }

    #[tokio::test]
    async fn a_malformed_request_without_the_grant_is_permission_denied() {
        let bridge = Bridge::new(&[]).await;
        for (method, _) in requests() {
            let error = bridge.start(method, &json!({ "nope": 1 })).await;
            assert_eq!(error.err(), Some("permission_denied"), "{method}");
        }
        for (method, _) in requests() {
            bridge.grant(method);
            let error = bridge.start(method, &json!({ "nope": 1 })).await;
            assert_eq!(error.err(), Some("invalid_request"), "{method}");
        }
    }

    #[tokio::test]
    async fn an_approved_call_runs() {
        let bridge = Bridge::new(&[]).await;
        bridge.grant("wallet.getSecretKey");
        let key = bridge.ask("wallet.getSecretKey", &json!({})).await;
        let secrets = bridge.approve(key, None).await.unwrap();
        assert!(secrets["secrets"]["mnemonic"].is_string(), "{secrets}");

        let params = json!({ "message": "hi", "publicKey": bridge.public_key().await });
        bridge.grant("wallet.signMessage");
        let message = bridge.ask("wallet.signMessage", &params).await;
        assert!(bridge.approve(message, None).await.unwrap().is_string());
    }

    #[tokio::test]
    async fn the_coin_spends_shown_are_the_ones_signed() {
        let bridge = Bridge::new(&[]).await;
        bridge.grant("wallet.signCoinSpends");
        for partial in [true, false] {
            let params = json!({ "coinSpends": [coin_spend()], "partialSign": partial });
            let pending = bridge.ask("wallet.signCoinSpends", &params).await;
            let RustBridgeApprovalBody::SignCoinSpends {
                summary,
                partial_sign,
            } = &pending.data.approval.body
            else {
                panic!("wrong dialog");
            };
            assert_eq!(*partial_sign, partial);
            assert_eq!(summary.inputs.len(), 1);
            // The coin has no outputs, so all of it goes to the fee.
            assert_eq!(json!(summary.fee), json!(1000));

            let request = &pending.request().unwrap().request;
            assert_eq!(request["partial"], json!(partial));
            assert_eq!(request["auto_submit"], json!(false));
            assert_eq!(request["coin_spends"], json!([coin_spend()]));
            let signature = bridge.approve(pending, None).await.unwrap();
            assert!(signature.is_string(), "{signature}");
        }
    }

    #[tokio::test]
    async fn a_dialog_built_after_a_switch_is_refused() {
        let bridge = Bridge::new(&[]).await;
        for (method, params) in requests() {
            bridge.grant(method);
            login(&bridge.state, bridge.first).await;
            let mut pending = bridge.ask(method, &params).await;
            let needed = pending.request().unwrap().clone();
            let call = pending.data.call.take().unwrap();
            let asked = ask_for_approval(&bridge.gate, needed.clone(), call.clone()).await;
            assert!(asked.is_ok(), "{method}");

            let other_network = ApprovalRequest {
                network: "mainnet".to_string(),
                ..needed.clone()
            };
            let asked = ask_for_approval(&bridge.gate, other_network, call.clone()).await;
            assert_eq!(asked.err().map(|err| err.code), Some("wallet_changed"));

            login(&bridge.state, bridge.second).await;
            let asked = ask_for_approval(&bridge.gate, needed.clone(), call.clone()).await;
            assert_eq!(asked.err().map(|err| err.code), Some("wallet_changed"));

            bridge.state.write().await.logout(Logout {}).await.unwrap();
            let asked = ask_for_approval(&bridge.gate, needed, call).await;
            let code = asked.err().map(|err| err.code);
            assert_eq!(code, Some("wallet_changed"), "{method} after logging out");
        }
    }

    #[tokio::test]
    async fn an_approval_only_runs_on_the_wallet_it_was_given_for() {
        let bridge = Bridge::new(&[]).await;
        for (method, params) in requests() {
            bridge.grant(method);
            login(&bridge.state, bridge.first).await;
            let pending = bridge.ask(method, &params).await;
            login(&bridge.state, bridge.second).await;
            let code = bridge.approval_code(pending).await;
            assert_eq!(code, "wallet_changed", "{method} after a switch");

            // A switch that gets the lock first is noticed by the call waiting for it.
            login(&bridge.state, bridge.first).await;
            let pending = bridge.ask(method, &params).await;
            let mut switching = bridge.state.write().await;
            let approving = bridge.approval_code(pending);
            tokio::pin!(approving);
            tokio::select! {
                biased;
                _ = &mut approving => panic!("{method} didn't wait for the lock"),
                () = tokio::task::yield_now() => {}
            }
            let fingerprint = bridge.second;
            switching.login(Login { fingerprint }).await.unwrap();
            drop(switching);
            let code = approving.await;
            assert_eq!(code, "wallet_changed", "{method} during a switch");

            login(&bridge.state, bridge.first).await;
            let pending = bridge.ask(method, &params).await;
            bridge.state.write().await.logout(Logout {}).await.unwrap();
            let code = bridge.approval_code(pending).await;
            assert_eq!(code, "wallet_changed", "{method} after logging out");
        }
    }

    #[tokio::test]
    async fn switching_to_a_watch_wallet_cancels_an_approval() {
        for (method, params) in requests() {
            let bridge = Bridge::new(&[]).await;
            bridge.grant(method);
            let pending = bridge.ask(method, &params).await;
            bridge.login_watch_wallet().await;
            let code = bridge.approval_code(pending).await;
            assert_eq!(code, "wallet_changed", "{method}");
        }
    }

    #[tokio::test]
    async fn changing_network_cancels_an_approval() {
        let bridge = Bridge::new(&[]).await;
        for (method, params) in requests() {
            let network = async |name: Option<&str>| {
                let request = SetNetworkOverride {
                    fingerprint: bridge.first,
                    name: name.map(ToString::to_string),
                };
                let owner = bridge.gate.owner();
                owner.set_network_override(request).await.unwrap();
            };
            bridge.grant(method);
            network(None).await;
            let pending = bridge.ask(method, &params).await;
            network(Some("mainnet")).await;
            let code = bridge.approval_code(pending).await;
            assert_eq!(code, "wallet_changed", "{method}");
        }
    }

    #[tokio::test]
    async fn removing_a_grant_cancels_an_approval() {
        let bridge = Bridge::new(&[]).await;
        for (method, params) in requests() {
            bridge.grant(method);
            let pending = bridge.ask(method, &params).await;
            bridge.app.replace_committed(sage_app(&[], &[]));
            let code = bridge.approval_code(pending).await;
            assert_eq!(code, "permission_denied", "{method}");
        }
    }

    #[tokio::test]
    async fn an_expired_approval_is_a_timeout() {
        let bridge = Bridge::new(&[]).await;
        bridge.grant("wallet.getSecretKey");
        let registry = BridgeRegistry::new(BridgeRegistryKind::User);
        let method = registry.get("wallet.getSecretKey").unwrap();
        let method = method.wallet_call().unwrap();
        let pending = bridge.ask("wallet.getSecretKey", &json!({})).await;
        let expiry = pending.expires_at_ms();
        let result =
            finish_wallet_call(&bridge.gate, &bridge.app, method, pending, None, expiry).await;
        assert_eq!(result.err().unwrap().code, "approval_timeout");
    }

    #[tokio::test]
    async fn the_users_fee_is_what_runs() {
        let bridge = Bridge::new(&[]).await;
        bridge.grant("wallet.sendXch");
        let pending = bridge.ask("wallet.sendXch", &send_to(ADDRESS)).await;
        let call = pending.data.call.clone().unwrap();
        let change = call.change("wallet.sendXch", Some(&fee("5"))).unwrap();
        let now_ms = pending.created_at_ms();
        let (approval, _) = pending.approve(change, now_ms).unwrap();
        let approval = approval.unwrap();
        let WalletCall::SendXch(run) = call.approved(&approval).unwrap() else {
            panic!("the send became something else");
        };
        assert_eq!(run.fee.to_u64(), Some(5));
        assert_eq!(run.address, ADDRESS);
        assert_eq!(
            approval.request().request,
            serde_json::to_value(&run).unwrap()
        );

        let pending = bridge.ask("wallet.sendXch", &send_to(ADDRESS)).await;
        // The wallet has no coins, so reaching it fails. The gate would refuse with another message.
        let error = bridge.approve(pending, Some(&fee("5"))).await.unwrap_err();
        assert_eq!(error.code, "internal_error");
        assert!(!error.message.contains("approval"), "{}", error.message);
        assert!(error.message.starts_with("wallet.sendXch failed: "));
    }

    #[tokio::test]
    async fn a_confirmed_handle_is_what_runs() {
        let bridge = Bridge::new(&[]).await;
        bridge.grant("wallet.sendXch");
        let pending = bridge.ask("wallet.sendXch", &send_to("@alice")).await;
        let response = RustBridgeApprovalResponse::SendXch(WalletSendXchApprovalResponse {
            selected_fee: "5".to_string(),
            confirmed_address: Some(ADDRESS.to_string()),
        });
        let call = pending.data.call.clone().unwrap();
        let change = call.change("wallet.sendXch", Some(&response)).unwrap();
        let now_ms = pending.created_at_ms();
        let (approval, _) = pending.approve(change, now_ms).unwrap();
        let WalletCall::SendXch(run) = call.approved(&approval.unwrap()).unwrap() else {
            panic!("the send became something else");
        };
        assert_eq!(run.address, "@alice");
        assert_eq!(run.confirmed_handles.len(), 1);
        assert_eq!(run.confirmed_handles[0].handle, "@alice");
        assert_eq!(run.confirmed_handles[0].address, ADDRESS);

        let pending = bridge.ask("wallet.sendXch", &send_to("@alice")).await;
        // Nothing can look the handle up here, which is only tried once the gate lets it run.
        let error = bridge.approve(pending, Some(&response)).await.unwrap_err();
        assert_eq!(error.code, "recipient_unresolved", "{}", error.message);
    }

    #[tokio::test]
    async fn only_a_send_takes_a_response() {
        let bridge = Bridge::new(&[]).await;
        for (method, params) in requests() {
            bridge.grant(method);
            let sends = method == "wallet.sendXch";
            let pending = bridge.ask(method, &params).await;
            let fee = fee("0");
            let error = bridge.approve(pending, (!sends).then_some(&fee)).await;
            assert_eq!(error.unwrap_err().code, "invalid_request", "{method}");
        }
    }

    #[tokio::test]
    async fn automatic_sends_skip_approval_except_to_handles() {
        let bridge = Bridge::new(&[WalletSendXch, WalletSendXchAutoSubmit]).await;
        let started = bridge.start("wallet.sendXch", &send_to(ADDRESS)).await;
        assert_reached_wallet(started);

        for handle in ["@alice", " @alice"] {
            let pending = bridge.ask("wallet.sendXch", &send_to(handle)).await;
            let RustBridgeApprovalBody::SendXch { handle, .. } = &pending.data.approval.body else {
                panic!("wrong dialog");
            };
            assert!(handle.is_some());
        }
    }

    #[tokio::test]
    async fn the_donation_app_sends_without_a_dialog() {
        let manifest =
            include_str!("../../../../builtin-apps/src/system/apps/donation/sage-manifest.json");
        let manifest: Value = serde_json::from_str(manifest).unwrap();
        let requested =
            serde_json::from_value::<SageRequestedPermissions>(manifest["permissions"].clone())
                .unwrap();
        let spec = builtin_system_app_spec(SYSTEM_APP_DONATION_ID).unwrap();
        let required = requested.capabilities().required().copied();
        let required = required.collect::<Vec<_>>();
        let granted = required
            .iter()
            .chain(spec.user_grantable_capabilities)
            .copied()
            .filter(|c| get_user_capability_definition(*c).flags().user_grantable())
            .collect::<Vec<_>>();

        let bridge = Bridge::new(&[]).await;
        bridge.app.replace_committed(sage_app(&required, &granted));
        let started = bridge.start("wallet.sendXch", &send_to(ADDRESS)).await;
        assert_reached_wallet(started);
    }

    #[tokio::test]
    async fn a_watch_wallet_is_refused_before_the_dialog() {
        let bridge = Bridge::new(&[]).await;
        bridge.login_watch_wallet().await;
        for (method, params) in &requests()[1..] {
            bridge.grant(method);
            let error = bridge.start(method, params).await.err();
            assert_eq!(error, Some("watch_only"), "{method}");
        }
    }

    #[tokio::test]
    async fn the_secret_key_is_for_the_wallet_shown() {
        let bridge = Bridge::new(&[]).await;
        bridge.grant("wallet.getSecretKey");
        for wallet in [bridge.first, bridge.second] {
            login(&bridge.state, wallet).await;
            let pending = bridge.ask("wallet.getSecretKey", &json!({})).await;
            let RustBridgeApprovalBody::GetSecretKey { fingerprint } = pending.data.approval.body
            else {
                panic!("wrong dialog");
            };
            let request = pending.request().unwrap();
            assert_eq!(fingerprint, wallet);
            assert_eq!(request.request, json!({ "fingerprint": wallet }));
            assert_eq!(request.fingerprint, Some(wallet));
        }
    }

    #[tokio::test]
    async fn an_app_only_sees_the_key_of_a_wallet_in_its_scope() {
        let bridge = Bridge::new(&[]).await;
        let mut other = sage_app(&[], &[WalletGetSecretKey]);
        let scope = SageAppWalletScope::SelectedWallets {
            fingerprints: vec![bridge.second],
        };
        other.common_mut().update_wallet_scope(scope);
        bridge.app.replace_committed(other);
        let error = bridge.start("wallet.getSecretKey", &json!({})).await.err();
        assert_eq!(error, Some("app_not_enabled_for_scope"));
    }

    #[tokio::test]
    async fn the_royalties_shown_are_the_ones_enforced() {
        let bridge = Bridge::new(&[]).await;
        bridge.grant("wallet.createOffer");
        let cats = ["a".repeat(64), "b".repeat(64)];
        let params = json!({
            "offerAssets": [
                { "amount": 1000 },
                { "assetId": cats[0], "amount": 100 },
                { "assetId": cats[1], "amount": 200 }
            ],
            "requestAssets": []
        });
        // The offer really pays none, so the wallet refuses to make it with any other royalties.
        for (xch, first_cat, second_cat) in [(0, 0, 0), (30, 0, 0), (0, 7, 5)] {
            let mut pending = bridge.ask("wallet.createOffer", &params).await;
            let Some(WalletCall::CreateOffer { offer, royalties }) = pending.data.call.take()
            else {
                panic!("not an offer");
            };
            assert_eq!(royalties, MakeOfferRoyalties::default());
            let royalties = MakeOfferRoyalties {
                xch,
                cats: [(cats[1].clone(), second_cat), (cats[0].clone(), first_cat)]
                    .into_iter()
                    .filter(|(_, amount)| *amount > 0)
                    .collect(),
            };
            let call = WalletCall::CreateOffer { offer, royalties };
            let asked = bridge.ask_again(call).await;
            let pending = bridge.queue("wallet.createOffer", &params, asked);
            let RustBridgeApprovalBody::CreateOffer { summary } = &pending.data.approval.body
            else {
                panic!("wrong dialog");
            };
            let shown = summary.offered.iter().map(|asset| {
                let mojos = |amount: &str| amount.parse::<u64>().unwrap();
                (mojos(&asset.royalty), mojos(&asset.total))
            });
            assert_eq!(
                shown.collect::<Vec<_>>(),
                [
                    (xch, 1000 + xch),
                    (first_cat, 100 + first_cat),
                    (second_cat, 200 + second_cat),
                ]
            );

            let error = bridge.approve(pending, None).await.unwrap_err();
            let pays_royalties = xch + first_cat + second_cat > 0;
            assert_eq!(
                error.message.contains("royalties changed"),
                pays_royalties,
                "{}",
                error.message
            );
            assert!(!error.message.contains("the approval"), "{}", error.message);
        }
    }

    #[tokio::test]
    async fn an_offer_that_expired_while_waiting_is_invalid() {
        let bridge = Bridge::new(&[]).await;
        bridge.grant("wallet.createOffer");
        let (method, params) = &requests()[3];
        let mut pending = bridge.ask(method, params).await;
        let Some(WalletCall::CreateOffer {
            mut offer,
            royalties,
        }) = pending.data.call.take()
        else {
            panic!("not an offer");
        };
        offer.expires_at_second = Some(now() / 1000 - 1);
        let call = WalletCall::CreateOffer { offer, royalties };
        let pending = bridge.queue(method, params, bridge.ask_again(call).await);
        assert_eq!(bridge.approval_code(pending).await, "invalid_request");
    }
}
