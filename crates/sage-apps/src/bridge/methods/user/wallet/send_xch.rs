use std::sync::Arc;

use async_trait::async_trait;
use sage::Sage;
use sage_api::{HandleConfirmation, RecipientErrorKind, ResolveHandle, SendXch};
use serde::{Deserialize, Serialize};
use specta::Type;

use crate::{
    AppState, BridgeApprovalRequestResult, BridgeContext, BridgeHandleResult, BridgeMethod,
    BridgeMethodCapability, BridgeMethodHandleError, BridgeTools, HandleApprovalWallet,
    RustBridgeApprovalBody, RustBridgeApprovalRequest, RustBridgeApprovalResponse,
    RustBridgeRequest, UserBridgeCapability, WalletSendXchHandle, active_wallet_fingerprint,
    parse_required_params,
};

#[derive(Debug, Clone, Copy)]
pub struct WalletSendXch;

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct WalletSendXchParams {
    /// An address, or an XCHandles handle written as `@handle`. Sending to a handle always
    /// asks the user for approval, so that they can review the verified address it resolves
    /// to. It fails with `recipient_changed` if the handle changed since it was last sent to
    /// and the user didn't confirm the new address, or `recipient_unresolved` if it can't be
    /// verified.
    pub address: String,
    pub amount: String,
    pub fee: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memos: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clawback: Option<u64>,
}

/// Whether the recipient is an XCHandles handle, which is resolved by Sage.
fn is_handle_recipient(params: &WalletSendXchParams) -> bool {
    params.address.trim().starts_with('@')
}

impl HandleApprovalWallet {
    fn capture(sage: &Sage) -> Result<Self, BridgeMethodHandleError> {
        let wallet = sage
            .wallet()
            .map_err(|_| BridgeMethodHandleError::wallet_changed())?;
        if wallet.genesis_challenge != sage.network().genesis_challenge {
            return Err(BridgeMethodHandleError::wallet_changed());
        }
        Ok(Self {
            wallet: Arc::downgrade(&wallet),
            network: sage.network().name.clone(),
        })
    }

    fn check(&self, sage: &Sage) -> Result<(), BridgeMethodHandleError> {
        let current = Self::capture(sage)?;
        if !self.wallet.ptr_eq(&current.wallet) || self.network != current.network {
            return Err(BridgeMethodHandleError::wallet_changed());
        }
        Ok(())
    }
}

fn prepare_handle<'a>(
    sage: &Sage,
    state: &'a AppState,
    address: &str,
) -> impl Future<Output = Result<WalletSendXchHandle, BridgeMethodHandleError>> + use<'a> {
    let wallet = HandleApprovalWallet::capture(sage);
    let lookup = sage.prepare_handle_lookup(ResolveHandle {
        handle: address.trim().to_string(),
    });

    async move {
        let wallet = wallet?;
        let selected = lookup.await;
        // PeerState is reset in place on a network change. Its lock has been
        // released, so recheck the wallet before sending anything to the API or peer.
        wallet.check(&*state.read().await)?;
        let result = match selected {
            Ok(lookup) => {
                let outcome = lookup.verify().await;
                // Even a rejected lookup can invalidate a shared mapping. Keep the wallet
                // stable while applying the outcome, after all network I/O has finished.
                let sage = state.read().await;
                wallet.check(&sage)?;
                outcome.resolve().await
            }
            Err(error) => Err(error),
        };
        let (record, error) = match result {
            Ok(response) => (Some(response.handle), None),
            Err(error) => (None, Some(error.to_string())),
        };
        Ok(WalletSendXchHandle {
            record,
            error,
            wallet,
        })
    }
}

impl RustBridgeApprovalRequest {
    async fn resolve_send_handle(
        &mut self,
        state: &AppState,
    ) -> Result<(), BridgeMethodHandleError> {
        if let RustBridgeApprovalBody::SendXch { summary, handle } = &mut self.body
            && is_handle_recipient(summary)
        {
            let lookup = {
                let sage = state.read().await;
                prepare_handle(&sage, state, &summary.address)
            };
            *handle = Some(Box::new(lookup.await?));
        }
        Ok(())
    }

    fn check_handle_wallet(&self, sage: &Sage) -> Result<(), BridgeMethodHandleError> {
        if let RustBridgeApprovalBody::SendXch {
            handle: Some(handle),
            ..
        } = &self.body
        {
            handle.wallet.check(sage)?;
        }
        Ok(())
    }

    /// Check under the same guard that records the approval's fingerprint. A slow
    /// lookup must never be bound to a wallet selected while it was in flight.
    pub(crate) async fn approval_fingerprint(
        &self,
        state: &AppState,
    ) -> Result<Option<u32>, BridgeMethodHandleError> {
        let sage = state.read().await;
        self.check_handle_wallet(&sage)?;
        Ok(active_wallet_fingerprint(&sage))
    }

    async fn execute_approved_send(
        &self,
        sage: &Sage,
        response: Option<&RustBridgeApprovalResponse>,
    ) -> BridgeHandleResult {
        let (params, confirmed_address) = approved_send_xch_params(self, response)?;
        self.check_handle_wallet(sage)?;
        execute_send_xch(sage, params, confirmed_address).await
    }
}

/// The send XCH parameters the user approved, and the address they reviewed a handle
/// recipient as resolving to.
fn approved_send_xch_params(
    approval: &RustBridgeApprovalRequest,
    response: Option<&RustBridgeApprovalResponse>,
) -> Result<(WalletSendXchParams, Option<String>), BridgeMethodHandleError> {
    let RustBridgeApprovalBody::SendXch { summary, .. } = &approval.body else {
        return Err(BridgeMethodHandleError::invalid_request(
            "The send XCH approval does not match its bridge request",
        ));
    };

    let response = response.ok_or_else(|| {
        BridgeMethodHandleError::invalid_request(
            "An approved send XCH request requires a selected fee",
        )
    })?;
    let RustBridgeApprovalResponse::SendXch(response) = response;
    let selected_fee = &response.selected_fee;

    if selected_fee.is_empty() || !selected_fee.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(BridgeMethodHandleError::invalid_request(
            "The selected fee must be an integer number of mojos",
        ));
    }

    let selected_fee = selected_fee
        .parse::<u64>()
        .map_err(|_| {
            BridgeMethodHandleError::invalid_request(
                "The selected fee must be an integer number of mojos",
            )
        })?
        .to_string();

    let mut params = summary.clone();
    params.fee = selected_fee;

    let confirmed_address = if is_handle_recipient(&params) {
        response.confirmed_address.clone()
    } else {
        None
    };

    Ok((params, confirmed_address))
}

fn parse_amount(value: String) -> sage_api::Amount {
    match value.parse::<u64>() {
        Ok(number) => sage_api::Amount::Number(number),
        Err(_) => sage_api::Amount::String(value),
    }
}

impl From<WalletSendXchParams> for SendXch {
    fn from(v: WalletSendXchParams) -> Self {
        Self {
            address: v.address,
            amount: parse_amount(v.amount),
            fee: parse_amount(v.fee),
            memos: v.memos.unwrap_or_default(),
            clawback: v.clawback,
            auto_submit: true,
            coin_ids: None,
            confirmed_handles: Vec::new(),
            fee_per_cost: None,
            deduct_fee: false,
        }
    }
}

async fn execute_send_xch(
    sage: &Sage,
    params: WalletSendXchParams,
    confirmed_address: Option<String>,
) -> BridgeHandleResult {
    let mut request = SendXch::from(params);

    if let Some(address) = confirmed_address {
        request.confirmed_handles.push(HandleConfirmation {
            handle: request.address.trim().to_string(),
            address,
        });
    }

    let result = sage.send_xch(request).await.map_err(|err| {
        let message = format!("wallet.sendXch failed: {err}");

        // Apps can tell a handle which changed hands, which the user has to confirm in
        // Sage, from one which couldn't be resolved.
        match err.recipient_errors() {
            Some(errors)
                if errors
                    .iter()
                    .any(|error| error.kind == RecipientErrorKind::Changed) =>
            {
                BridgeMethodHandleError::new("recipient_changed", message)
            }
            Some(_) => BridgeMethodHandleError::new("recipient_unresolved", message),
            None => BridgeMethodHandleError::internal_error(message),
        }
    })?;

    Ok(Box::new(result))
}

#[async_trait]
impl BridgeMethod for WalletSendXch {
    fn name(&self) -> &'static str {
        "wallet.sendXch"
    }

    fn capability(&self) -> BridgeMethodCapability {
        BridgeMethodCapability::user(UserBridgeCapability::WalletSendXch)
    }

    fn approval_request(
        &self,
        ctx: BridgeContext<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        let params = parse_required_params::<WalletSendXchParams>(self, request)?;

        // A handle is always reviewed by the user, even with auto submit, since it can
        // change hands and only Sage can show what it resolves to now.
        if !is_handle_recipient(&params)
            && ctx
                .app
                .is_capability_granted(UserBridgeCapability::WalletSendXchAutoSubmit.into())
        {
            return Ok(None);
        }

        Ok(Some(RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::SendXch {
                summary: params,
                handle: None,
            },
        }))
    }

    async fn prepare_approval(
        &self,
        ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeApprovalRequestResult {
        let Some(mut approval) = self.approval_request(ctx, request)? else {
            return Ok(None);
        };

        approval.resolve_send_handle(tools.app_state).await?;
        Ok(Some(approval))
    }

    fn binds_approval_to_wallet(&self) -> bool {
        true
    }

    fn requires_signing(&self) -> bool {
        true
    }

    async fn handle_approved(
        &self,
        approval: &RustBridgeApprovalRequest,
        _ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        _request: &RustBridgeRequest,
        response: Option<&RustBridgeApprovalResponse>,
    ) -> BridgeHandleResult {
        let sage = tools.lock_wallet().await?;
        approval.execute_approved_send(&sage, response).await
    }

    async fn handle(
        &self,
        _ctx: BridgeContext<'_>,
        tools: BridgeTools<'_>,
        request: &RustBridgeRequest,
    ) -> BridgeHandleResult {
        let params: WalletSendXchParams = parse_required_params(self, request)?;

        // Handles always require approval, so this can't be reached with one, but the
        // approval is what confirms the handle's address.
        if is_handle_recipient(&params) {
            return Err(BridgeMethodHandleError::invalid_request(
                "Sending to a handle requires approval",
            ));
        }

        let sage = tools.lock_wallet().await?;
        execute_send_xch(&sage, params, None).await
    }
}

#[cfg(test)]
mod tests {
    use std::{
        pin::pin,
        time::{Duration, SystemTime, UNIX_EPOCH},
    };

    use chia_wallet_sdk::{test::PeerSimulator, utils::Address};
    use futures::poll;
    use rustls::crypto::aws_lc_rs::default_provider;
    use sage_api::{ImportWallet, Logout, SetNetwork};
    use sage_database::{XchandleRow, XchandleStatus};
    use sage_wallet::{Handle, SyncCommand};
    use tempfile::TempDir;
    use tokio::{
        io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
        net::TcpListener,
        sync::{RwLock, mpsc},
        time::{sleep, timeout},
    };

    use super::*;

    fn send_xch_approval() -> RustBridgeApprovalRequest {
        RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::SendXch {
                handle: None,
                summary: WalletSendXchParams {
                    address: "reviewed-address".to_string(),
                    amount: "123".to_string(),
                    fee: "9000".to_string(),
                    memos: Some(vec!["reviewed-memo".to_string()]),
                    clawback: Some(42),
                },
            },
        }
    }

    fn approval_response(selected_fee: &str) -> RustBridgeApprovalResponse {
        RustBridgeApprovalResponse::SendXch(crate::WalletSendXchApprovalResponse {
            selected_fee: selected_fee.to_string(),
            confirmed_address: None,
        })
    }

    async fn test_wallet() -> (TempDir, AppState) {
        let _ = default_provider().install_default();
        let dir = TempDir::new().unwrap();
        let mut sage = Sage::new(dir.path(), true);
        sage.config.network.discover_peers = false;
        sage.config.network.target_peers = 0;
        let _events = sage.initialize().await.unwrap();
        sage.import_wallet(ImportWallet {
            name: "Test".to_string(),
            key: format!("{}about", "abandon ".repeat(11)),
            derivation_index: 0,
            hardened: None,
            unhardened: None,
            save_secrets: false,
            login: true,
            emoji: None,
        })
        .await
        .unwrap();
        (dir, Arc::new(RwLock::new(sage)))
    }

    async fn handle_approval(
        state: &AppState,
    ) -> Result<RustBridgeApprovalRequest, BridgeMethodHandleError> {
        let mut approval = send_xch_approval();
        let RustBridgeApprovalBody::SendXch { summary, .. } = &mut approval.body else {
            unreachable!();
        };
        summary.address = "@alice".to_string();
        approval.resolve_send_handle(state).await?;
        Ok(approval)
    }

    async fn local_api(state: &AppState) -> TcpListener {
        let api = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut sage = state.write().await;
        let mut config = sage.network().xchandles().unwrap();
        config.api_url = format!("http://{}", api.local_addr().unwrap());
        let current = sage.network().name.clone();
        sage.network_list
            .networks
            .iter_mut()
            .find(|n| n.name == current)
            .unwrap()
            .xchandles = Some(config);
        api
    }

    async fn connect_peer(state: &AppState) -> PeerSimulator {
        let sim = PeerSimulator::new().await.unwrap();
        let (peer, receiver) = sim.connect_raw().await.unwrap();
        let sage = state.read().await;
        let peers = sage.peer_state.clone();
        assert_eq!(peers.lock().await.peer_count(), 0);
        sage.command_sender
            .send(SyncCommand::AddPeer { peer, receiver })
            .await
            .unwrap();
        drop(sage);
        timeout(Duration::from_secs(5), async {
            while peers.lock().await.peer_count() == 0 {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        sim
    }

    #[tokio::test]
    async fn stale_lookup_cannot_use_a_new_network_peer() {
        let (_dir, state) = test_wallet().await;
        let api = local_api(&state).await;
        let mut sage = state.write().await;
        // Delay the first poll after snapshotting, so the sole peer belongs to the new network.
        let lookup = prepare_handle(&sage, &state, "@alice");
        sage.set_network(SetNetwork {
            name: "testnet11".to_owned(),
        })
        .await
        .unwrap();
        drop(sage);
        let _sim = connect_peer(&state).await;

        tokio::select! {
            _ = api.accept() => panic!("old network API contacted using a replacement network peer"),
            result = lookup => assert_eq!(result.unwrap_err().code, "wallet_changed"),
        }
    }

    #[tokio::test]
    async fn wallet_can_reopen_while_waiting_for_the_handle_api() {
        let (_dir, state) = test_wallet().await;
        let api = local_api(&state).await;
        let _sim = connect_peer(&state).await;
        let mut lookup = pin!(handle_approval(&state));
        let request = async {
            let mut connection = BufReader::new(api.accept().await.unwrap().0);
            let mut line = String::new();
            connection.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("GET /handle/alice?"));
            connection.into_inner()
        };
        let mut connection = tokio::select! {
            result = &mut lookup => panic!("lookup ended before the API request: {result:?}"),
            request = timeout(Duration::from_secs(5), request) => request.unwrap(),
        };

        // Keep the response pending until the same wallet has reopened on the same network.
        assert!(poll!(&mut lookup).is_pending());
        let mut sage = state
            .try_write()
            .expect("writer blocked during HTTP lookup");
        reopen_wallet(&mut sage).await;
        let db = sage.wallet().unwrap().shared_db.clone();
        let mapping = cache_verified_mapping(&sage).await;
        drop(sage);

        // A late rejection from the old session must not invalidate a newer mapping.
        let body = r#"{"code":"handle_not_found","message":"Handle not found"}"#;
        let response = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        connection.write_all(response.as_bytes()).await.unwrap();
        let result = lookup.await;
        let stored = db
            .xchandle(mapping.registry_launcher_id, &mapping.handle)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(stored.status, XchandleStatus::Verified);
        assert_eq!(result.unwrap_err().code, "wallet_changed");
    }

    async fn reopen_wallet(sage: &mut Sage) {
        let wallet = sage.wallet().unwrap();
        let original = Arc::downgrade(&wallet);
        let fingerprint = wallet.fingerprint;
        let genesis = wallet.genesis_challenge;
        drop(wallet);
        sage.switch_wallet().await.unwrap();
        let reopened = sage.wallet().unwrap();
        assert!(!original.ptr_eq(&Arc::downgrade(&reopened)));
        assert_eq!(fingerprint, reopened.fingerprint);
        assert_eq!(genesis, reopened.genesis_challenge);
    }

    #[tokio::test]
    async fn failed_switch_cannot_reuse_a_handle_approval() {
        let (_dir, state) = test_wallet().await;
        let approval = handle_approval(&state).await.unwrap();
        let mut sage = state.write().await;
        let wallet = sage.wallet().unwrap();
        // Saving the network succeeds but notifying sync fails before the wallet is replaced.
        sage.command_sender = mpsc::channel(1).0;
        assert!(
            sage.set_network(SetNetwork {
                name: "testnet11".to_owned()
            })
            .await
            .is_err()
        );
        assert!(Arc::ptr_eq(&wallet, &sage.wallet().unwrap()));
        assert_ne!(wallet.genesis_challenge, sage.network().genesis_challenge);
        drop(sage);
        assert_eq!(
            approval
                .approval_fingerprint(&state)
                .await
                .unwrap_err()
                .code,
            "wallet_changed"
        );
        assert_eq!(
            handle_approval(&state).await.unwrap_err().code,
            "wallet_changed"
        );
    }

    #[tokio::test]
    async fn handle_approval_uses_a_recent_verified_mapping_without_peers() {
        let (_dir, state) = test_wallet().await;
        let mut sage = state.write().await;
        sage.set_network(SetNetwork {
            name: "testnet11".to_owned(),
        })
        .await
        .unwrap();
        let fingerprint = sage.wallet().unwrap().fingerprint;
        let mapping = cache_verified_mapping(&sage).await;
        drop(sage);
        let approval = handle_approval(&state).await.unwrap();
        assert_eq!(
            approval.approval_fingerprint(&state).await.unwrap(),
            Some(fingerprint)
        );
        let RustBridgeApprovalBody::SendXch {
            handle: Some(handle),
            ..
        } = &approval.body
        else {
            panic!("missing handle")
        };
        assert!(handle.error.is_none());
        let record = handle.record.as_ref().unwrap();
        assert_eq!(record.handle, "alice");
        assert!(record.cached);
        assert_eq!(
            record.address,
            Address::new(mapping.resolved_puzzle_hash, "txch".to_owned())
                .encode()
                .unwrap()
        );

        reopen_wallet(&mut *state.write().await).await;
        assert_stale_approval(&state, &approval).await;
    }

    async fn cache_verified_mapping(sage: &Sage) -> XchandleRow {
        let wallet = sage.wallet().unwrap();
        let registry = sage.network().xchandles().unwrap().registry_launcher_id;
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let hash = wallet.genesis_challenge;
        let mapping = XchandleRow {
            registry_launcher_id: registry,
            handle: "alice".into(),
            handle_hash: Handle::parse("alice").unwrap().hash(),
            owner_launcher_id: hash,
            resolved_launcher_id: hash,
            resolved_puzzle_hash: hash,
            expiration: now + 3600,
            slot_coin_id: hash,
            slot_counter: 0,
            slot_left_handle_hash: hash,
            slot_right_handle_hash: hash,
            slot_parent_id: hash,
            slot_parent_parent_id: hash,
            slot_parent_inner_puzzle_hash: hash,
            slot_confirmation_height: 1,
            resolved_coin_id: hash,
            resolved_confirmation_height: 1,
            indexed_height: 1,
            verified_height: 1,
            verified_timestamp: now,
            last_verified_at: now,
            status: XchandleStatus::Verified,
            status_reason: None,
            previous_resolved_launcher_id: None,
            previous_resolved_puzzle_hash: None,
            last_sent_puzzle_hash: None,
        };
        wallet.shared_db.upsert_xchandle(&mapping).await.unwrap();
        mapping
    }

    #[tokio::test]
    async fn handle_lookup_allows_a_wallet_writer() {
        let (_dir, state) = test_wallet().await;
        // Pause the real lookup at peer selection, before it can report that there are no peers.
        let sage = state.read().await;
        let peers = sage.peer_state.clone();
        let wallet = sage.wallet().unwrap();
        drop(sage);
        let paused = peers.lock().await;
        // A single poll on this thread cannot change the sync worker's reference count.
        let refs = Arc::strong_count(&wallet);
        let mut lookup = pin!(handle_approval(&state));
        assert!(poll!(&mut lookup).is_pending());
        assert_eq!(
            Arc::strong_count(&wallet),
            refs,
            "lookup retained the wallet"
        );
        assert!(
            state.try_write().is_ok(),
            "wallet writer blocked during lookup"
        );
        drop(paused);

        let approval = lookup.await.unwrap();
        let fingerprint = state.read().await.wallet().unwrap().fingerprint;
        assert_eq!(
            approval.approval_fingerprint(&state).await.unwrap(),
            Some(fingerprint)
        );
        let RustBridgeApprovalBody::SendXch {
            handle: Some(handle),
            ..
        } = approval.body
        else {
            panic!("missing handle");
        };
        assert!(handle.record.is_none());
        assert!(handle.error.as_ref().unwrap().contains("No peers"));
        assert_eq!(
            serde_json::to_value(&handle).unwrap(),
            serde_json::json!({"error": handle.error})
        );
    }

    #[tokio::test]
    async fn handle_approval_rejects_a_network_switch_with_the_same_fingerprint() {
        let (_dir, state) = test_wallet().await;
        let approval = handle_approval(&state).await.unwrap();
        let mut sage = state.write().await;
        let fingerprint = sage.wallet().unwrap().fingerprint;
        sage.set_network(SetNetwork {
            name: "testnet11".to_string(),
        })
        .await
        .unwrap();
        assert_eq!(sage.wallet().unwrap().fingerprint, fingerprint);
        drop(sage);
        assert_stale_approval(&state, &approval).await;
    }

    async fn assert_stale_approval(state: &AppState, approval: &RustBridgeApprovalRequest) {
        assert_eq!(
            approval.approval_fingerprint(state).await.unwrap_err().code,
            "wallet_changed"
        );
        let sage = state.read().await;
        let Err(error) = approval
            .execute_approved_send(&sage, Some(&approval_response("0")))
            .await
        else {
            panic!("stale send was accepted");
        };
        assert_eq!(error.code, "wallet_changed");
    }

    #[tokio::test]
    async fn logout_during_handle_lookup_does_not_rebind_the_approval() {
        let (_dir, state) = test_wallet().await;
        let peers = state.read().await.peer_state.clone();
        let paused = peers.lock().await;
        let mut lookup = pin!(handle_approval(&state));
        assert!(poll!(&mut lookup).is_pending());
        let mut sage = state.try_write().unwrap();
        sage.logout(Logout {}).await.unwrap();
        drop(sage);
        drop(paused);

        assert_eq!(lookup.await.unwrap_err().code, "wallet_changed");
    }

    #[test]
    fn selected_fee_replaces_app_suggestion_and_uses_reviewed_summary() {
        let response = approval_response("0");
        let (params, _) = approved_send_xch_params(&send_xch_approval(), Some(&response))
            .expect("selected zero fee should be accepted");

        assert_eq!(params.address, "reviewed-address");
        assert_eq!(params.amount, "123");
        assert_eq!(params.fee, "0");
        assert_eq!(params.memos, Some(vec!["reviewed-memo".to_string()]));
        assert_eq!(params.clawback, Some(42));
    }

    #[test]
    fn selected_fee_is_canonicalized_without_losing_large_values() {
        let response = approval_response("00018446744073709551615");
        let (params, _) = approved_send_xch_params(&send_xch_approval(), Some(&response))
            .expect("u64 max fee should be accepted");

        assert_eq!(params.fee, u64::MAX.to_string());
    }

    #[test]
    fn confirmed_address_only_applies_to_handle_recipients() {
        let response = RustBridgeApprovalResponse::SendXch(crate::WalletSendXchApprovalResponse {
            selected_fee: "0".to_string(),
            confirmed_address: Some("xch1reviewed".to_string()),
        });

        let (_, confirmed) = approved_send_xch_params(&send_xch_approval(), Some(&response))
            .expect("approval should be accepted");
        assert_eq!(confirmed, None);

        let mut approval = send_xch_approval();
        let RustBridgeApprovalBody::SendXch { summary, .. } = &mut approval.body else {
            unreachable!();
        };
        summary.address = "@alice".to_string();

        let (params, confirmed) = approved_send_xch_params(&approval, Some(&response))
            .expect("approval should be accepted");
        assert_eq!(params.address, "@alice");
        assert_eq!(confirmed.as_deref(), Some("xch1reviewed"));
    }

    #[test]
    fn approved_send_xch_requires_a_selected_fee() {
        let error = approved_send_xch_params(&send_xch_approval(), None)
            .expect_err("app suggestion must not be used as a fallback");

        assert!(error.message.contains("requires a selected fee"));
    }

    #[test]
    fn invalid_selected_fees_are_rejected() {
        for fee in ["", "-1", "+1", "1.5", "1e3", " 1", "18446744073709551616"] {
            let response = approval_response(fee);
            assert!(
                approved_send_xch_params(&send_xch_approval(), Some(&response)).is_err(),
                "fee {fee:?} should be rejected"
            );
        }
    }

    #[test]
    fn send_xch_approval_body_must_match_the_method() {
        let approval = RustBridgeApprovalRequest {
            body: RustBridgeApprovalBody::OpenExternalUrl {
                url: "https://example.com".to_string(),
            },
        };
        let response = approval_response("0");

        assert!(approved_send_xch_params(&approval, Some(&response)).is_err());
    }

    #[test]
    fn approval_response_rejects_non_fee_fields() {
        let error = serde_json::from_value::<RustBridgeApprovalResponse>(serde_json::json!({
            "kind": "sendXch",
            "response": {
                "selectedFee": "0",
                "address": "attacker-controlled-address"
            }
        }))
        .expect_err("approval responses must reject fields outside their typed variant");

        assert!(error.to_string().contains("unknown field"));
    }
}
