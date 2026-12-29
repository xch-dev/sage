mod access;
mod contacts;
mod fees;
mod keys;
mod locking;
mod options;
mod partial_offers;
mod paths;
mod recipients;
mod request_outputs;
mod rpc_server;
mod singleton_payments;
mod spend_lock;
mod spend_preview;
mod splash;
mod vault_creation;
mod vault_keys;
mod vault_offers;
mod vault_recovery;
mod vault_transactions;
mod vaults;
mod wallet_connect;
mod wallets;
mod watch_wallets;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex as StdMutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use anyhow::{Result, bail};
use axum::{
    Router,
    body::Body,
    extract::State,
    http::{Request, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use bip39::Mnemonic;
use chia_wallet_sdk::{
    chia::{
        bls::master_to_wallet_unhardened,
        puzzle_types::{
            DeriveSynthetic, LineageProof,
            offer::{NotarizedPayment, Payment, SettlementPaymentsSolution},
            standard::StandardArgs,
        },
    },
    clvm_traits::clvm_quote,
    driver::{CatSpend, ClawbackV2, SettlementLayer, TransferNftById, encode_offer},
    prelude::*,
    puzzles::SETTLEMENT_PAYMENT_HASH,
    test::PeerSimulator,
    types::puzzles::{ANY_METADATA_UPDATER_HASH, HandleNftMetadata},
    utils::Address,
};
use rand::{RngExt, SeedableRng};
use rand_chacha::ChaCha8Rng;
use rustls::crypto::aws_lc_rs::default_provider;
use sage::{Sage, json_spend, run_vault_operations, rust_spend};
use sage_api::{
    Action as ApiAction, AddNftUri, Amount, BulkMintNfts, CancelOffer, CoinFilterMode,
    CoinSortMode, CoinSpendJson, CombineOffers, CreateDid, CreateTransaction, GetAreCoinsSpendable,
    GetCats, GetCoins, GetCoinsByIds, GetDids, GetHandle, GetHandles, GetNft,
    GetNftMetadataUpdater, GetNftThumbnail, GetOffer, GetOffers, GetPeers, GetPendingTransactions,
    GetSyncStatus, GetToken, GetVersion, GetWallet, HandleFilterMode, HandleStatus,
    HandleVerification, Id as ApiId, ImportOffer, ImportWallet, IssueCat, Login,
    LookupAddressHandles, MakeOffer, MakePartialOffer, NewNftUri, NftUpdaterKind, NftUriKind,
    OfferAmount, OfferAsset, OfferRecordStatus, ResolveHandle, Resync, SendXch, SignCoinSpends,
    SubmitTransaction, TakeOffer, UpdateCat, UpdateDid, UpdateNft, UpdateNftAction, UpdateOption,
    ViewCoinSpends, ViewOffer, wallet_connect::FilterUnlockedCoins,
};
use sage_api_macro::impl_endpoints;
use sage_database::{Asset, AssetKind, OfferStatus, ResizedImageKind, XchandleRow, XchandleStatus};
use sage_wallet::{SyncCommand, SyncEvent};
use serde::{Serialize, de::DeserializeOwned};
use tempfile::TempDir;
use tokio::{
    sync::{RwLock, mpsc, oneshot},
    time::timeout,
};
use tower::ServiceExt;
use tracing::debug;

use crate::make_router;

struct TestApp {
    sage: Arc<RwLock<Sage>>,
    router: Router<()>,
    rng: ChaCha8Rng,
    sim: PeerSimulator,
    events: mpsc::Receiver<SyncEvent>,
    xchandles: MockXchandles,
    _dir: TempDir,
}

/// A stand-in for the XCHandles API, so that tests never reach the real one. Paths without
/// a configured response answer that the index is stale, so lookups are unavailable and
/// fall back to the mappings stored in the wallet.
#[derive(Debug, Clone, Default)]
struct MockXchandles {
    requests: Arc<AtomicUsize>,
    responses: Arc<StdMutex<HashMap<String, (StatusCode, String)>>>,
    /// Let a test change a cached mapping between two lookups, before the
    /// mock answers and the resolver reads the cache.
    before_reply: Arc<StdMutex<Option<mpsc::UnboundedSender<oneshot::Sender<()>>>>>,
}

impl MockXchandles {
    fn pause_replies(&self) -> mpsc::UnboundedReceiver<oneshot::Sender<()>> {
        let (tx, rx) = mpsc::unbounded_channel();
        *self.before_reply.lock().unwrap() = Some(tx);
        rx
    }
    async fn start(&self) -> Result<String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let router = Router::new()
            .fallback(mock_xchandles_response)
            .with_state(self.clone());

        tokio::spawn(async move { axum::serve(listener, router).await });

        Ok(url)
    }

    fn request_count(&self) -> usize {
        self.requests.load(Ordering::Relaxed)
    }

    fn respond(&self, path: &str, status: StatusCode, body: &str) {
        self.responses
            .lock()
            .expect("mock lock poisoned")
            .insert(path.to_string(), (status, body.to_string()));
    }
}

async fn mock_xchandles_response(State(mock): State<MockXchandles>, uri: Uri) -> Response {
    mock.requests.fetch_add(1, Ordering::Relaxed);
    let before_reply = mock.before_reply.lock().unwrap().clone();
    if let Some(tx) = before_reply {
        let (resume, wait) = oneshot::channel();
        if tx.send(resume).is_ok() {
            let _ = wait.await;
        }
    }
    let response = mock
        .responses
        .lock()
        .expect("mock lock poisoned")
        .get(uri.path())
        .cloned();

    match response {
        Some((status, body)) => (status, body).into_response(),
        None => (
            StatusCode::SERVICE_UNAVAILABLE,
            r#"{"code":"index_stale","message":"The index is behind the chain"}"#,
        )
            .into_response(),
    }
}

impl TestApp {
    pub async fn new() -> Result<Self> {
        let _ = default_provider().install_default();

        let dir = TempDir::new()?;
        let rng = ChaCha8Rng::seed_from_u64(1337);
        let sim = PeerSimulator::new().await?;

        let mut sage = Sage::new(dir.path(), true);

        // Make sure we don't attempt to connect to actual nodes
        sage.config.network.target_peers = 1;
        sage.config.network.discover_peers = false;
        sage.config.network.default_network = "testnet11".to_string();

        let events = sage.initialize().await?;

        let xchandles = MockXchandles::default();
        let xchandles_url = xchandles.start().await?;

        for network in &mut sage.network_list.networks {
            if let Some(mut config) = network.xchandles() {
                config.api_url.clone_from(&xchandles_url);
                network.xchandles = Some(config);
            }
        }

        let sage = Arc::new(RwLock::new(sage));
        tokio::spawn(run_vault_operations(Arc::downgrade(&sage)));
        let router = make_router(sage.clone());

        let app = Self {
            sage,
            router,
            rng,
            sim,
            events,
            xchandles,
            _dir: dir,
        };

        let (peer, receiver) = app.sim.connect_raw().await?;

        app.sage
            .read()
            .await
            .command_sender
            .send(SyncCommand::AddPeer { peer, receiver })
            .await?;

        Ok(app)
    }

    async fn call_rpc<T: Serialize, R: DeserializeOwned>(&self, path: &str, body: T) -> Result<R> {
        let req = Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_string(&body)?))?;

        let response = self.router.clone().oneshot(req).await?;
        let status = response.status();

        if status != StatusCode::OK {
            let body = response.into_body();
            let body = axum::body::to_bytes(body, usize::MAX).await?;
            bail!(
                "RPC request failed with status {status}: {}",
                String::from_utf8(body.to_vec())?
            );
        }

        let body = response.into_body();
        let body = axum::body::to_bytes(body, usize::MAX).await?;

        Ok(serde_json::from_slice(&body)?)
    }

    async fn setup_bls(&mut self, balance: u64) -> Result<u32> {
        let coins = if balance > 0 { vec![balance] } else { vec![] };
        self.setup_bls_coins(&coins).await
    }

    /// Imports a new wallet that starts with a coin of each of the given amounts.
    async fn setup_bls_coins(&mut self, amounts: &[u64]) -> Result<u32> {
        let mnemonic = Mnemonic::from_entropy(&self.rng.random::<[u8; 16]>())?;

        if !amounts.is_empty() {
            let master_sk = SecretKey::from_seed(&mnemonic.to_seed(""));
            let p2_puzzle_hash = StandardArgs::curry_tree_hash(
                master_to_wallet_unhardened(&master_sk, 0)
                    .public_key()
                    .derive_synthetic(),
            );

            self.sim.lock().await.create_block();

            for &amount in amounts {
                self.sim
                    .lock()
                    .await
                    .new_coin(p2_puzzle_hash.into(), amount);
            }
        }

        let fingerprint = self
            .import_wallet(ImportWallet {
                name: "Alice".to_string(),
                key: mnemonic.to_string(),
                derivation_index: 0,
                hardened: None,
                unhardened: None,
                save_secrets: true,
                login: true,
                emoji: None,
            })
            .await?
            .fingerprint;

        self.consume_until(|event| matches!(event, SyncEvent::Subscribed))
            .await;

        // Creating a block directly doesn't send NewPeakWallet. Announce the funding
        // height before reconnecting so this peer can serve the wallet's known history.
        if !amounts.is_empty() {
            let (height, hash) = {
                let mut sim = self.sim.lock().await;
                let peak = (sim.height(), sim.header_hash());
                // The simulator records the next transaction at its current height.
                sim.create_block();
                peak
            };
            self.sage.read().await.peer_state.lock().await.update_peak(
                self.sim.socket_addr().ip(),
                height,
                hash,
            );
        }
        Ok(fingerprint)
    }

    async fn consume_until(&mut self, f: impl Fn(SyncEvent) -> bool) {
        loop {
            let next = timeout(Duration::from_secs(30), self.events.recv())
                .await
                .unwrap_or_else(|_| panic!("timed out listening for event"))
                .unwrap_or_else(|| panic!("missing next event"));

            debug!("Consuming event: {next:?}");

            if f(next) {
                return;
            }
        }
    }

    async fn wait_for_coins(&mut self) {
        self.consume_until(|event| matches!(event, SyncEvent::CoinsUpdated))
            .await;
    }

    #[allow(unused)]
    async fn wait_for_puzzles(&mut self) {
        self.consume_until(|event| matches!(event, SyncEvent::PuzzleBatchSynced))
            .await;
    }
}

impl_endpoints! {
    impl TestApp {
        (repeat pub async fn endpoint(&self, body: sage_api::Endpoint) -> Result<sage_api::EndpointResponse> {
            self.call_rpc(&format!("/{}", endpoint_string), body).await
        })
    }
}

#[tokio::test]
async fn test_rpc_version() -> Result<()> {
    let app = TestApp::new().await?;

    let response = app.get_version(GetVersion {}).await?;

    assert_eq!(response.version, env!("CARGO_PKG_VERSION"));

    Ok(())
}

#[tokio::test]
async fn test_initial_state() -> Result<()> {
    let mut app = TestApp::new().await?;

    let fingerprint = app.setup_bls(0).await?;

    let wallet = app
        .get_wallet(GetWallet { fingerprint: None })
        .await?
        .wallet
        .expect("should be logged in");

    assert_eq!(wallet.fingerprint, fingerprint);

    let peers = app.get_peers(GetPeers {}).await?.peers;

    assert_eq!(peers.len(), 1);
    assert_eq!(peers[0].peak_height, 0);
    assert!(!peers[0].user_managed);

    let status = app.get_sync_status(GetSyncStatus {}).await?;

    assert_eq!(status.synced_coins, 0);
    assert_eq!(status.total_coins, 0);
    assert_eq!(status.selectable_balance.to_u64(), Some(0));
    assert_eq!(status.unhardened_derivation_index, 1000);
    assert_eq!(status.hardened_derivation_index, 0);
    assert_eq!(
        status.receive_address,
        "txch19hutewzq3z4l6y3fsw5laatre79tuz5p43jlvag0yz466xx9l7vs4vnpem"
    );

    Ok(())
}

#[tokio::test]
async fn test_send_xch() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;

    let bob = app.setup_bls(1000).await?;
    let bob_address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;

    app.login(Login { fingerprint: alice }).await?;

    let balance = app
        .get_sync_status(GetSyncStatus {})
        .await?
        .selectable_balance
        .to_u64();
    assert_eq!(balance, Some(1000));

    app.wait_for_coins().await;

    app.send_xch(SendXch {
        confirmed_handles: Vec::new(),
        address: bob_address,
        amount: Amount::u64(1000),
        fee: Amount::u64(0),
        memos: vec![],
        clawback: None,
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
        deduct_fee: false,
    })
    .await?;

    app.wait_for_coins().await;

    let balance = app
        .get_sync_status(GetSyncStatus {})
        .await?
        .selectable_balance
        .to_u64();
    assert_eq!(balance, Some(0));

    app.login(Login { fingerprint: bob }).await?;

    app.wait_for_coins().await;

    let balance = app
        .get_sync_status(GetSyncStatus {})
        .await?
        .selectable_balance
        .to_u64();
    assert_eq!(balance, Some(2000));

    Ok(())
}

#[tokio::test]
async fn test_summary_fee_includes_undeclared_fee() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;

    let response = app
        .send_xch(SendXch {
            confirmed_handles: Vec::new(),
            address,
            amount: Amount::u64(400),
            fee: Amount::u64(100),
            memos: vec![],
            clawback: None,
            auto_submit: false,
            coin_ids: None,
            fee_per_cost: None,
            deduct_fee: false,
        })
        .await?;

    // A transaction Sage builds declares its whole fee.
    assert_eq!(response.summary.fee.to_u64(), Some(100));
    assert_eq!(response.summary.declared_fee.to_u64(), Some(100));

    // A dApp could add a spend that leaves value behind without declaring it as a fee.
    let mut coin_spends = response.coin_spends.clone();
    coin_spends.push(quoted_spend(250, Conditions::new())?);

    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends: coin_spends.clone(),
            for_signing: false,
        })
        .await?
        .summary;

    assert_eq!(summary.fee.to_u64(), Some(350));
    assert_eq!(summary.declared_fee.to_u64(), Some(100));

    // If the spends create more than they spend, the rest has to come from spends that
    // aren't there, so the actual fee isn't known, and the declared fee is shown.
    coin_spends.push(quoted_spend(
        0,
        Conditions::new().create_coin(Bytes32::default(), 1000, Memos::None),
    )?);

    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends,
            for_signing: false,
        })
        .await?
        .summary;

    assert_eq!(summary.fee.to_u64(), Some(100));
    assert_eq!(summary.declared_fee.to_u64(), Some(100));

    // The same goes for spends that leave less than they declare. Next to the wallet's own spends,
    // what others declare doesn't count.
    let declared = quoted_spend(0, Conditions::new().reserve_fee(1000))?;
    let mut coin_spends = response.coin_spends;
    coin_spends.push(declared.clone());

    for (coin_spends, fee) in [(vec![declared], 1000), (coin_spends, 100)] {
        let summary = app
            .view_coin_spends(ViewCoinSpends {
                coin_spends,
                for_signing: false,
            })
            .await?
            .summary;

        assert_eq!(summary.fee.to_u64(), Some(fee));
        assert_eq!(summary.declared_fee.to_u64(), Some(fee));
    }

    Ok(())
}

/// Whoever has a transaction can leave out any spend that the wallet doesn't sign or insist on, so
/// nothing that a dApp adds to one of its transactions is promised.
#[tokio::test]
async fn test_summary_of_requested_spends() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    let puzzle_hash = Address::decode(&address)?.puzzle_hash;

    let mut coin_spends = app
        .send_xch(SendXch {
            confirmed_handles: Vec::new(),
            address,
            amount: Amount::u64(400),
            fee: Amount::u64(100),
            memos: vec![],
            clawback: None,
            auto_submit: false,
            coin_ids: None,
            fee_per_cost: None,
            deduct_fee: false,
        })
        .await?
        .coin_spends;
    let paid = quoted_spend(
        5000,
        Conditions::new().create_coin(puzzle_hash, 5000, Memos::None),
    )?;
    coin_spends.push(paid.clone());

    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends,
            for_signing: false,
        })
        .await?
        .summary;
    assert_eq!(summary.inputs.len(), 1);
    assert_eq!(summary.inputs[0].amount.to_u64(), Some(1000));
    assert_eq!(summary.inputs[0].outputs.len(), 2);
    assert_eq!(summary.unguaranteed_payments.len(), 1);

    // The wallet can take this back by itself, so it's still for the receiver.
    let receiver = Address::new(Bytes32::new([9; 32]), "txch".to_string()).encode()?;
    let summary = app
        .send_xch(SendXch {
            confirmed_handles: Vec::new(),
            address: receiver.clone(),
            amount: Amount::u64(400),
            fee: Amount::u64(0),
            memos: vec![],
            clawback: Some(1 << 40),
            auto_submit: false,
            coin_ids: None,
            fee_per_cost: None,
            deduct_fee: false,
        })
        .await?
        .summary;
    let outputs = &summary.inputs[0].outputs;
    assert!(outputs.iter().any(|output| output.address == receiver));

    // Somebody else could still take this back.
    let clawback = ClawbackV2::new(Bytes32::new([9; 32]), puzzle_hash, 1 << 40, 5000, false);
    let mut ctx = SpendContext::new();
    let memos = ctx.memos(&(puzzle_hash, (clawback.memo(), ())))?;
    let clawback_puzzle_hash = clawback.tree_hash().into();
    let conditions = Conditions::new().create_coin(clawback_puzzle_hash, 5000, memos);
    let coin_spend = quoted_spend_with(&mut ctx, 5000, conditions)?;
    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends: vec![coin_spend],
            for_signing: false,
        })
        .await?
        .summary;
    let output = &summary.unguaranteed_payments[0].outputs[0];
    assert_eq!(
        Address::decode(&output.address)?.puzzle_hash,
        clawback_puzzle_hash
    );
    assert!(!output.receiving);
    assert!(output.clawback.is_some());

    // The wallet doesn't sign anything here, so it doesn't insist on the payment either.
    let summary = app
        .view_coin_spends(ViewCoinSpends {
            coin_spends: vec![paid],
            for_signing: false,
        })
        .await?
        .summary;
    assert_eq!(summary.inputs.len(), 1);
    assert!(summary.inputs[0].asset.is_some());
    assert!(summary.inputs[0].outputs.is_empty());
    assert!(summary.unguaranteed_payments[0].asset.is_some());
    assert!(summary.unguaranteed_payments[0].outputs[0].receiving);

    Ok(())
}

/// A token with other revocation terms than the wallet has for it isn't the same thing, and the
/// wallet wouldn't always keep it.
#[tokio::test]
async fn test_token_with_other_revocation_terms() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    for (name, revocable) in [("Fixed", false), ("Revocable", true)] {
        app.issue_cat(IssueCat {
            name: name.to_string(),
            ticker: name.to_string(),
            amount: Amount::u64(100),
            revocable,
            fee: Amount::u64(0),
            auto_submit: true,
            fee_per_cost: None,
        })
        .await?;
        app.wait_for_coins().await;
    }

    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    let puzzle_hash = Address::decode(&address)?.puzzle_hash;
    let other = Some(Bytes32::new([9; 32]));

    for cat in app.get_cats(GetCats {}).await?.cats {
        let asset_id = cat.asset_id.expect("no asset id");
        let asset_id = Bytes32::try_from(hex::decode(asset_id)?)?;
        let held = cat
            .revocation_address
            .map(|address| anyhow::Ok(Address::decode(&address)?.puzzle_hash))
            .transpose()?;

        // An approval for an ordinary CAT must fail if the wallet now knows it is revocable.
        if held.is_some() {
            for partial in [false, true] {
                let error = request_token(&app, asset_id, None, partial, true)
                    .await
                    .expect_err("unapproved revocation terms")
                    .to_string();
                assert!(error.contains("revocation terms"), "{error}");
            }
            request_token(&app, asset_id, held, false, true).await?;
        }

        for hidden_puzzle_hash in [None, held, other] {
            // Receiving one that isn't revocable replaces the ones that are.
            let is_kept = hidden_puzzle_hash == held || hidden_puzzle_hash.is_none();

            // Asking for it in an offer. Without any terms, the ones that the wallet knows are used.
            if is_kept {
                request_token(&app, asset_id, hidden_puzzle_hash, false, false).await?;
            } else {
                for is_partial in [false, true] {
                    let made =
                        request_token(&app, asset_id, hidden_puzzle_hash, is_partial, false).await;
                    let error = made.expect_err("the offer was made").to_string();
                    assert!(error.contains("revocation terms"), "{error}");
                }
            }

            // What's shown for a transaction.
            let paid = token_spend(asset_id, hidden_puzzle_hash, puzzle_hash)?;
            let created_puzzle_hash = Bytes32::from(
                CatInfo::new(asset_id, hidden_puzzle_hash, puzzle_hash).puzzle_hash(),
            );
            let summary = app
                .view_coin_spends(ViewCoinSpends {
                    coin_spends: vec![json_spend(&paid)],
                    for_signing: false,
                })
                .await?
                .summary;
            // The wallet doesn't sign any of it, so nothing guarantees the payment.
            assert!(summary.inputs[0].outputs.is_empty());
            let [payment] = summary.unguaranteed_payments.as_slice() else {
                panic!("expected one payment");
            };
            let asset = payment.asset.as_ref().expect("no asset");
            let output = &payment.outputs[0];
            let is_revocable = hidden_puzzle_hash.is_some();
            assert_eq!(asset.revocation_address.is_some(), is_revocable);
            assert_eq!(output.receiving, is_kept);
            assert_eq!(
                Address::decode(&output.address)?.puzzle_hash,
                if is_kept {
                    puzzle_hash
                } else {
                    created_puzzle_hash
                }
            );

            // The same goes for an offer, which can't be taken.
            let settlement_hash = SETTLEMENT_PAYMENT_HASH.into();
            let offered = token_spend(asset_id, hidden_puzzle_hash, settlement_hash)?;
            let offer = encode_offer(&SpendBundle::new(vec![offered], Signature::default()))?;
            let view = app
                .view_offer(ViewOffer {
                    offer: offer.clone(),
                })
                .await?;
            let asset = &view.offer.maker[0].asset;
            assert_eq!(asset.revocation_address.is_some(), is_revocable);

            // An offer can also ask for it, but the wallet can only pay with what it has.
            let sent = Conditions::new().create_coin(settlement_hash, 1000, Memos::None);
            let requesting = vec![
                rust_spend(quoted_spend(1000, sent)?)?,
                requested_token_spend(asset_id, hidden_puzzle_hash)?,
            ];
            let requesting = encode_offer(&SpendBundle::new(requesting, Signature::default()))?;

            for (offer, is_possible) in [(offer, is_kept), (requesting, hidden_puzzle_hash == held)]
            {
                let taken = app
                    .take_offer(TakeOffer {
                        offer,
                        amount: None,
                        fee: Amount::u64(10),
                        fee_per_cost: None,
                        auto_submit: false,
                    })
                    .await;

                if is_possible {
                    taken?;
                } else {
                    let error = taken.expect_err("the offer was taken").to_string();
                    assert!(error.contains("revocation terms"), "{error}");
                }
            }
        }
    }

    Ok(())
}

/// Makes an offer that asks for a token with these terms.
async fn request_token(
    app: &TestApp,
    asset_id: Bytes32,
    hidden_puzzle_hash: Option<Bytes32>,
    is_partial: bool,
    require_explicit_terms: bool,
) -> Result<()> {
    let offered = OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(10),
    };
    let requested = OfferAmount {
        asset_id: Some(hex::encode(asset_id)),
        hidden_puzzle_hash: hidden_puzzle_hash.map(hex::encode),
        amount: Amount::u64(5),
    };

    if is_partial {
        app.make_partial_offer(MakePartialOffer {
            require_explicit_terms,
            offered_asset: offered,
            requested_asset: requested,
            min_requested_amount: None,
            required_fee: None,
            expires_at_second: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            coin_ids: None,
        })
        .await?;
    } else {
        app.make_offer(MakeOffer {
            require_explicit_terms,
            requested_assets: vec![requested],
            offered_assets: vec![offered],
            fee: Amount::u64(0),
            receive_address: None,
            confirmed_handles: Vec::new(),
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            expires_at_second: None,
            coin_ids: None,
            auto_import: false,
            never_expires: None,
            reserve_coins: None,
        })
        .await?;
    }

    Ok(())
}

/// What an offer uses to ask for 5 of a token.
fn requested_token_spend(
    asset_id: Bytes32,
    hidden_puzzle_hash: Option<Bytes32>,
) -> Result<CoinSpend> {
    let mut ctx = SpendContext::new();
    let other = Bytes32::new([9; 32]);
    let payment = Payment::new(other, 5, ctx.hint(other)?);
    let solution =
        SettlementPaymentsSolution::new(vec![NotarizedPayment::new(other, vec![payment])]);
    let spend = SettlementLayer.construct_spend(&mut ctx, solution)?;
    let info = CatInfo::new(asset_id, hidden_puzzle_hash, SETTLEMENT_PAYMENT_HASH.into());
    let puzzle = info.construct_puzzle(&mut ctx, spend.puzzle)?;
    let coin = Coin::new(Bytes32::default(), info.puzzle_hash().into(), 0);
    ctx.spend(coin, Spend::new(puzzle, spend.solution))?;
    Ok(ctx.take().remove(0))
}

/// Somebody else's spend that sends 1000 of a token. The coin doesn't have to exist.
fn token_spend(
    asset_id: Bytes32,
    hidden_puzzle_hash: Option<Bytes32>,
    receiver: Bytes32,
) -> Result<CoinSpend> {
    let mut ctx = SpendContext::new();
    let hint = ctx.hint(receiver)?;
    let conditions = Conditions::new().create_coin(receiver, 1000, hint);
    let spend = ctx.delegated_spend(conditions)?;

    let other = Bytes32::new([9; 32]);
    let sender = CatInfo::new(asset_id, hidden_puzzle_hash, other);
    let parent = Coin::new(other, sender.puzzle_hash().into(), 1000);
    let info = CatInfo::new(
        asset_id,
        hidden_puzzle_hash,
        ctx.tree_hash(spend.puzzle).into(),
    );
    let cat = Cat::new(
        Coin::new(parent.coin_id(), info.puzzle_hash().into(), 1000),
        Some(LineageProof {
            parent_parent_coin_info: other,
            parent_inner_puzzle_hash: sender.inner_puzzle_hash().into(),
            parent_amount: 1000,
        }),
        info,
    );
    Cat::spend_all(&mut ctx, &[CatSpend::new(cat, spend)])?;
    Ok(ctx.take().remove(0))
}

/// A spend of a coin whose puzzle outputs the given conditions, as a dApp could supply. The
/// coin doesn't have to exist.
fn quoted_spend(amount: u64, conditions: Conditions) -> Result<CoinSpendJson> {
    quoted_spend_with(&mut SpendContext::new(), amount, conditions)
}

fn quoted_spend_with(
    ctx: &mut SpendContext,
    amount: u64,
    conditions: Conditions,
) -> Result<CoinSpendJson> {
    let puzzle = ctx.alloc(&clvm_quote!(conditions))?;
    let coin = Coin::new(Bytes32::new([1; 32]), ctx.tree_hash(puzzle).into(), amount);

    Ok(json_spend(&CoinSpend::new(
        coin,
        ctx.serialize(&puzzle)?,
        ctx.serialize(&NodePtr::NIL)?,
    )))
}

/// The SDK can trade metadata singletons, but Sage has no way to show them in an offer.
#[tokio::test]
async fn test_unsupported_singleton_on_either_side_of_an_offer() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(1000).await?;

    let mut ctx = SpendContext::new();
    let maker = Simulator::new().bls(1);
    let metadata = ctx.alloc_hashed(&())?;
    let (_, eve) = Launcher::new(maker.coin.coin_id(), 1).create_eve_metadata_singleton(
        &mut ctx,
        metadata,
        ANY_METADATA_UPDATER_HASH.into(),
        maker.puzzle_hash,
    )?;
    ctx.take();
    let _ = eve.transfer(
        &mut ctx,
        &StandardLayer::new(maker.pk),
        SETTLEMENT_PAYMENT_HASH.into(),
        Conditions::new(),
    )?;
    let offered = SpendBundle::new(ctx.take(), Signature::default());

    let mut payments = RequestedPayments::new();
    payments.xch.push(NotarizedPayment::new(
        maker.coin.coin_id(),
        vec![Payment::new(maker.puzzle_hash, 100, Memos::None)],
    ));
    let id = eve.info.launcher_id;
    payments.metadata_singletons.insert(
        id,
        vec![NotarizedPayment::new(
            maker.coin.coin_id(),
            vec![Payment::new(maker.puzzle_hash, 1, Memos::None)],
        )],
    );
    let mut info = AssetInfo::new();
    info.insert_metadata_singleton(
        id,
        MetadataSingletonAssetInfo::new(metadata, eve.info.metadata_updater_puzzle_hash),
    )?;
    let requested = Offer::new(
        SpendBundle::new(vec![], Signature::default()),
        OfferCoins::new(),
        payments,
        info,
    )
    .to_spend_bundle(&mut ctx)?;

    // Exercise the view and take checks independently of the earlier handle lookup.
    for network in &mut app.sage.write().await.network_list.networks {
        network.inherit = None;
        network.xchandles = None;
    }

    let wallet = app.sage.read().await.wallet()?;
    // The maker's unconfirmed partial-offer creation can include unrelated
    // spends. A singleton sent to settlement would be filled alongside it.
    use chia_wallet_sdk::driver::{
        PartialOfferAsset, PartialOfferBundle, PartialOfferInfo, encode_partial_offer,
    };
    let info = PartialOfferInfo::from_amounts(
        PartialOfferAsset::Xch,
        PartialOfferAsset::Cat {
            asset_id: Bytes32::new([7; 32]),
            hidden_puzzle_hash: None,
        },
        maker.puzzle_hash,
        std::num::NonZeroU64::MIN,
        std::num::NonZeroU64::MIN,
    );
    let memos = info.creation_memos(&mut ctx)?;
    StandardLayer::new(maker.pk).spend(
        &mut ctx,
        maker.coin,
        Conditions::new().create_coin(info.p2_puzzle_hash(), 1, memos),
    )?;
    let mut creation = offered.clone();
    creation.coin_spends.extend(ctx.take());
    let partial = PartialOfferBundle::from_maker_spend_bundle(&mut ctx, creation, info)?;
    let encoded = encode_partial_offer(&partial.clone().to_spend_bundle(&mut ctx)?)?;
    let error = wallet.take_partial_offer(&partial, 1, 0).await.unwrap_err();
    assert!(error.to_string().contains("metadata singleton"), "{error}");
    let view = app
        .view_offer(ViewOffer {
            offer: encoded.clone(),
        })
        .await
        .unwrap_err();
    assert!(view.to_string().contains("metadata singleton"), "{view}");
    assert!(
        app.import_offer(ImportOffer { offer: encoded })
            .await
            .is_err()
    );

    for bundle in [offered, requested] {
        let offer = encode_offer(&bundle)?;
        let error = wallet.take_offer(bundle, 0).await.unwrap_err();
        assert!(error.to_string().contains("metadata singleton"), "{error}");
        let view = app
            .view_offer(ViewOffer {
                offer: offer.clone(),
            })
            .await;
        let combine = app
            .combine_offers(sage_api::CombineOffers {
                offers: vec![offer.clone()],
            })
            .await;
        let import = app
            .import_offer(ImportOffer {
                offer: offer.clone(),
            })
            .await;
        let take = app
            .take_offer(TakeOffer {
                offer,
                amount: None,
                fee: Amount::u64(0),
                fee_per_cost: None,
                auto_submit: false,
            })
            .await;
        for error in [
            view.unwrap_err(),
            combine.unwrap_err(),
            import.unwrap_err(),
            take.unwrap_err(),
        ] {
            assert!(error.to_string().contains("metadata singleton"), "{error}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn test_taken_offer_declares_its_fee() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(1000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let offer_amount = |amount: u64| OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };

    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![offer_amount(100)],
            offered_assets: vec![offer_amount(300)],
            fee: Amount::u64(50),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: None,
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?
        .offer;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    let summary = app
        .take_offer(TakeOffer {
            amount: None,
            offer,
            fee: Amount::u64(20),
            auto_submit: false,
            fee_per_cost: None,
        })
        .await?
        .summary;

    // Both sides' fees are declared, so nothing is left over without being declared.
    assert_eq!(summary.fee.to_u64(), Some(70));
    assert_eq!(summary.declared_fee.to_u64(), Some(70));

    Ok(())
}

#[tokio::test]
async fn test_offer_with_a_past_expiration_is_refused() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs();

    let offer_amount = |amount: u64| OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };

    let request = |expires_at_second| MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        requested_assets: vec![offer_amount(100)],
        offered_assets: vec![offer_amount(300)],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second,
        never_expires: None,
        auto_import: true,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
        reserve_coins: None,
    };

    for expires_at_second in [0, now - 1, now] {
        let refused = app
            .sage
            .read()
            .await
            .make_offer(request(Some(expires_at_second)))
            .await;
        assert!(
            matches!(refused, Err(sage::Error::OfferExpirationInPast)),
            "an offer expiring at {expires_at_second} must be refused"
        );
    }
    let saved = app.sage.read().await.wallet()?.db.offers(None).await?;
    assert!(saved.is_empty(), "a refused offer must not be saved");

    app.make_offer(request(Some(now + 60 * 60))).await?;

    Ok(())
}

fn xch(amount: u64) -> OfferAmount {
    OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    }
}

/// Waits until this computer's clock reaches a Unix time.
async fn wait_until(timestamp: u64) -> Result<()> {
    while std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        < timestamp
    {
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    Ok(())
}

#[tokio::test]
async fn test_expired_offer_is_not_taken_or_submitted() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(1000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let offer_amount = |amount: u64| OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };

    // Long enough to take the offer before it expires, and short enough to wait for.
    let expires_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 20;

    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![offer_amount(100)],
            offered_assets: vec![offer_amount(300)],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: Some(expires_at),
            never_expires: None,
            auto_import: false,
            coin_ids: None,
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?
        .offer;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    let take = |auto_submit| TakeOffer {
        offer: offer.clone(),
        amount: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit,
    };

    // Taken while it's valid, and left waiting to be submitted.
    let taken = app.take_offer(take(false)).await?;

    let view = app
        .view_offer(ViewOffer {
            offer: offer.clone(),
        })
        .await?;
    assert_eq!(view.offer.expiration_timestamp, Some(expires_at));
    assert!(matches!(view.status, OfferRecordStatus::Active));

    wait_until(expires_at).await?;

    // From its deadline on, the offer is shown as expired, and isn't signed or submitted.
    let view = app
        .view_offer(ViewOffer {
            offer: offer.clone(),
        })
        .await?;
    assert!(matches!(view.status, OfferRecordStatus::Expired));

    for auto_submit in [false, true] {
        let refused = Box::pin(app.sage.read().await.take_offer(take(auto_submit))).await;
        assert!(
            matches!(refused, Err(sage::Error::OfferExpired)),
            "an expired offer must not be taken: {refused:?}"
        );
    }

    // What was signed before it expired isn't submitted after.
    let refused = app
        .sage
        .read()
        .await
        .submit_transaction(SubmitTransaction {
            spend_bundle: taken.spend_bundle,
        })
        .await;
    assert!(
        matches!(refused, Err(sage::Error::TransactionExpired)),
        "an expired transaction must not be submitted: {refused:?}"
    );

    let pending = app
        .get_pending_transactions(GetPendingTransactions {})
        .await?
        .transactions;
    assert!(pending.is_empty(), "nothing must be queued: {pending:?}");

    Ok(())
}

#[tokio::test]
async fn test_offer_that_has_not_expired_is_taken_and_submitted() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls_coins(&[500, 500]).await?;
    let bob = app.setup_bls(1000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let offer_amount = |amount: u64| OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };

    let expires_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_secs()
        + 60 * 60;

    // Each offer locks one of the coins.
    let mut offers = Vec::new();

    for _ in 0..2 {
        let offer = app
            .make_offer(MakeOffer {
                require_explicit_terms: false,
                confirmed_handles: Vec::new(),
                requested_assets: vec![offer_amount(100)],
                offered_assets: vec![offer_amount(300)],
                fee: Amount::u64(0),
                receive_address: None,
                expires_at_second: Some(expires_at),
                never_expires: None,
                auto_import: true,
                coin_ids: None,
                pre_split_fee: None,
                pre_split_fee_per_cost: None,
                reserve_coins: None,
            })
            .await?
            .offer;
        offers.push(offer);
    }

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    let take = |offer: &str, auto_submit| TakeOffer {
        offer: offer.to_string(),
        amount: None,
        fee: Amount::u64(0),
        fee_per_cost: None,
        auto_submit,
    };

    // Submitted when it's taken, as WalletConnect does.
    app.take_offer(take(&offers[0], true)).await?;
    app.wait_for_coins().await;

    // Submitted after it's taken, as the Offer page does.
    let taken = app.take_offer(take(&offers[1], false)).await?;
    app.submit_transaction(SubmitTransaction {
        spend_bundle: taken.spend_bundle,
    })
    .await?;
    app.wait_for_coins().await;

    for offer in &offers {
        let view = app
            .view_offer(ViewOffer {
                offer: offer.clone(),
            })
            .await?;
        assert!(
            matches!(view.status, OfferRecordStatus::Completed),
            "the offer must be taken: {:?}",
            view.status
        );
    }

    Ok(())
}

#[tokio::test]
async fn test_offer_not_completed_by_another_offer_of_the_same_coin() -> Result<()> {
    check_reused_xch_coin(300, 0).await
}

#[tokio::test]
async fn test_request_only_offer_with_a_fee() -> Result<()> {
    check_reused_xch_coin(0, 10).await
}

async fn check_reused_xch_coin(offered: u64, fee: u64) -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(1000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let coin_id = app
        .sage
        .read()
        .await
        .wallet()?
        .db
        .selectable_xch_coins()
        .await?[0]
        .coin_id();

    let offer_amount = |amount: u64| OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };

    // Both offers spend the same coin and differ only in what they ask for. When the
    // maker just pays a fee, neither offer creates a settlement coin.
    let make_offer = async |app: &TestApp, requested: u64| {
        app.make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![offer_amount(requested)],
            offered_assets: (offered > 0)
                .then(|| offer_amount(offered))
                .into_iter()
                .collect(),
            fee: Amount::u64(fee),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: Some(vec![coin_id.to_string()]),
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await
    };

    let first = make_offer(&app, 100).await?.offer;
    let second = make_offer(&app, 200).await?.offer;

    assert_only_second_offer_completed(&mut app, alice, bob, first, second).await
}

fn offer_requesting_cats(
    cats: impl IntoIterator<Item = (Bytes32, Option<Bytes32>, [u64; 2])>,
) -> Result<String> {
    use chia_wallet_sdk::{
        chia::puzzle_types::offer::{NotarizedPayment, Payment},
        driver::encode_offer,
    };

    let mut ctx = SpendContext::new();
    let mut info = AssetInfo::new();
    let mut requested = RequestedPayments::new();
    for (id, hidden_puzzle_hash, amounts) in cats {
        info.insert_cat(id, CatAssetInfo::new(hidden_puzzle_hash))?;
        let hint = ctx.hint(id)?;
        let payments = amounts.map(|amount| Payment::new(id, amount, hint));
        requested
            .cats
            .insert(id, vec![NotarizedPayment::new(id, payments.into())]);
    }
    let offer = Offer::new(
        SpendBundle::new(Vec::new(), Signature::default()),
        OfferCoins::new(),
        requested,
        info,
    );
    Ok(encode_offer(&offer.to_spend_bundle(&mut ctx)?)?)
}

#[tokio::test]
async fn saved_cat_terms_survive_legacy_singletons() -> Result<()> {
    use chia_wallet_sdk::driver::{OLD_SETTLEMENT_PAYMENT_HASH, decode_offer};
    use sage_api::GetOffersForAsset;
    use sage_database::OfferRow;

    let mut app = TestApp::new().await?;
    app.setup_bls(0).await?;
    let wallet = app.sage.read().await.wallet()?;
    let hash = |byte| Bytes32::new([byte; 32]);
    let cat = hash(2);
    let revoker = hash(3);
    let regular = offer_requesting_cats([(cat, None, [10, 20])])?;
    let regular_id = app
        .import_offer(ImportOffer { offer: regular })
        .await?
        .offer_id;
    let requested = offer_requesting_cats([(cat, Some(revoker), [10, 20])])?;
    let mut ctx = SpendContext::new();

    // The old parser ignored the retired settlement puzzle inside a metadata singleton.
    let mut maker = decode_offer(&requested)?;
    let owner = Simulator::new().bls(1);
    let metadata = ctx.alloc_hashed(&())?;
    let (_, eve) = Launcher::new(owner.coin.coin_id(), 1).create_eve_metadata_singleton(
        &mut ctx,
        metadata,
        ANY_METADATA_UPDATER_HASH.into(),
        owner.puzzle_hash,
    )?;
    ctx.take();
    let _ = eve.transfer(
        &mut ctx,
        &StandardLayer::new(owner.pk),
        OLD_SETTLEMENT_PAYMENT_HASH.into(),
        Conditions::new(),
    )?;
    maker.coin_spends.extend(ctx.take());
    assert!(matches!(
        Offer::from_spend_bundle(&mut ctx, &maker),
        Err(DriverError::OldSettlementPayment)
    ));

    // The old flattened payment check saw exactly one odd payment despite the empty group.
    let mut request = decode_offer(&requested)?;
    let mut payments = RequestedPayments::new();
    payments.options.insert(
        hash(4),
        vec![
            NotarizedPayment::new(hash(5), vec![Payment::new(hash(6), 1, Memos::None)]),
            NotarizedPayment::new(hash(7), vec![]),
        ],
    );
    let mut info = AssetInfo::new();
    info.insert_option(hash(4), OptionAssetInfo::new(hash(8), hash(9)))?;
    let option = Offer::new(
        SpendBundle::new(vec![], Signature::default()),
        OfferCoins::new(),
        payments,
        info,
    )
    .to_spend_bundle(&mut ctx)?;
    request.coin_spends.extend(option.coin_spends);
    assert!(matches!(
        Offer::from_spend_bundle(&mut ctx, &request),
        Err(DriverError::UnsupportedSingletonPayment)
    ));

    // A CAT spend whose inner puzzle the current SDK can no longer execute.
    // Its ordinary transfer keeps the same revocation layer.
    use chia_wallet_sdk::{clvm_traits::clvm_list, driver::SingleCatSpend};
    let conditions = Conditions::new().create_coin(SETTLEMENT_PAYMENT_HASH.into(), 30, Memos::None);
    let puzzle = ctx.alloc(&clvm_list!(
        3,
        clvm_list!(60, clvm_quote!(2), clvm_quote!(3), clvm_quote!(5)),
        clvm_quote!(conditions),
        ()
    ))?;
    let info = CatInfo::new(cat, Some(revoker), ctx.tree_hash(puzzle).into());
    let coin = Coin::new(hash(12), info.puzzle_hash().into(), 30);
    Cat::new(coin, None, info).spend(
        &mut ctx,
        SingleCatSpend::eve(
            coin,
            info.inner_puzzle_hash().into(),
            Spend::new(puzzle, NodePtr::NIL),
        ),
    )?;
    let retired = SpendBundle::new(ctx.take(), Signature::default());
    assert!(Offer::from_spend_bundle(&mut ctx, &retired).is_err());

    // When the retired puzzle is the hidden path, the child terms
    // cannot be inferred from the parent.
    let revoked_info = CatInfo::new(cat, Some(ctx.tree_hash(puzzle).into()), hash(14));
    let coin = Coin::new(hash(13), revoked_info.puzzle_hash().into(), 30);
    let mut spend = SingleCatSpend::eve(
        coin,
        revoked_info.inner_puzzle_hash().into(),
        Spend::new(puzzle, NodePtr::NIL),
    );
    spend.revoke = true;
    Cat::new(coin, None, revoked_info).spend(&mut ctx, spend)?;
    let revoked = SpendBundle::new(ctx.take(), Signature::default());
    assert!(Offer::from_spend_bundle(&mut ctx, &revoked).is_err());

    let mut tx = wallet.db.tx().await?;
    for (id, bundle) in [
        (hash(10), maker),
        (hash(11), request),
        (hash(12), retired),
        (hash(13), revoked),
    ] {
        tx.insert_offer(OfferRow {
            offer_id: id,
            encoded_offer: encode_offer(&bundle)?,
            expiration_height: None,
            expiration_timestamp: None,
            fee: 0,
            status: OfferStatus::Active,
            inserted_timestamp: 1,
        })
        .await?;
        tx.insert_offer_asset(id, cat, 30, 0, id == hash(10) || id == hash(11))
            .await?;
    }
    tx.commit().await?;
    let all = app.get_offers(GetOffers::default()).await?.offers;
    let filtered = app
        .get_offers_for_asset(GetOffersForAsset {
            asset_id: hex::encode(cat),
        })
        .await?
        .offers;
    for page in [&all, &filtered] {
        assert_eq!(page.len(), 5);
        let unreadable = page
            .iter()
            .find(|item| item.offer_id == hex::encode(hash(13)))
            .unwrap();
        assert!(unreadable.summary.maker.is_empty());
        assert!(unreadable.summary.taker.is_empty());
        let regular = page
            .iter()
            .find(|item| item.offer_id == regular_id)
            .unwrap();
        assert!(regular.summary.taker[0].asset.revocation_address.is_none());
    }
    for id in [hash(10), hash(11), hash(12)] {
        let offer_id = hex::encode(id);
        let single = app
            .get_offer(GetOffer {
                offer_id: offer_id.clone(),
            })
            .await?
            .offer;
        for record in [
            &single,
            all.iter().find(|r| r.offer_id == offer_id).unwrap(),
            filtered.iter().find(|r| r.offer_id == offer_id).unwrap(),
        ] {
            let side = if id == hash(12) {
                &record.summary.maker
            } else {
                &record.summary.taker
            };
            let address = side[0].asset.revocation_address.as_deref().unwrap();
            assert_eq!(Address::decode(address)?.puzzle_hash, revoker);
        }
        assert!(
            app.view_offer(ViewOffer {
                offer: single.offer
            })
            .await
            .is_err()
        );
    }
    Ok(())
}

#[tokio::test]
async fn requested_cats_keep_their_amounts_and_metadata_when_viewed_and_imported() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(0).await?;
    let hash = |n| Bytes32::new([n; 32]);
    let cats = [
        (hash(2), hash(3), [10, 20], "Red"),
        (hash(1), hash(4), [30, 40], "Blue"),
    ];
    let wallet = app.sage.read().await.wallet()?;
    for (hash, revocation, _, name) in cats {
        wallet
            .db
            .insert_asset(Asset {
                hash,
                name: Some(name.to_string()),
                ticker: Some(name.to_uppercase()),
                precision: 3,
                icon_url: None,
                description: None,
                is_sensitive_content: false,
                is_visible: true,
                hidden_puzzle_hash: Some(revocation),
                kind: AssetKind::Token,
            })
            .await?;
    }

    // The cache supplies metadata, but only this offer determines who can revoke its CATs.
    let different = offer_requesting_cats([
        (hash(2), None, [10, 20]),
        (hash(1), Some(hash(8)), [30, 40]),
    ])?;
    let terms = app
        .view_offer(ViewOffer {
            offer: different.clone(),
        })
        .await?
        .offer
        .taker;
    assert_eq!(terms[0].asset.revocation_address, None);
    let address = terms[1].asset.revocation_address.as_deref().unwrap();
    assert_eq!(Address::decode(address)?.puzzle_hash, hash(8));

    let offer_id = app
        .import_offer(ImportOffer { offer: different })
        .await?
        .offer_id;
    let saved = app.get_offer(GetOffer { offer_id }).await?.offer.summary;
    for term in terms {
        let stored = saved
            .taker
            .iter()
            .find(|item| item.asset.asset_id == term.asset.asset_id)
            .unwrap();
        assert_eq!(
            stored.asset.revocation_address,
            term.asset.revocation_address
        );
    }

    let offer =
        offer_requesting_cats(cats.map(|(id, hash, amounts, _)| (id, Some(hash), amounts)))?;
    let viewed = app
        .view_offer(ViewOffer {
            offer: offer.clone(),
        })
        .await?
        .offer;
    for (item, (id, ..)) in viewed.taker.iter().zip(cats) {
        assert_eq!(item.asset.asset_id, Some(hex::encode(id)));
    }
    let offer_id = app.import_offer(ImportOffer { offer }).await?.offer_id;
    let stored = app.get_offer(GetOffer { offer_id }).await?.offer.summary;
    for summary in [viewed, stored] {
        assert!(summary.maker.is_empty());
        assert_eq!(summary.taker.len(), cats.len());
        for (id, revocation, amounts, name) in cats {
            let id = hex::encode(id);
            let item = summary
                .taker
                .iter()
                .find(|item| item.asset.asset_id.as_ref() == Some(&id))
                .expect("missing requested CAT");
            assert_eq!(item.amount.to_u64(), Some(amounts.into_iter().sum()));
            assert_eq!(item.royalty.to_u64(), Some(0));
            assert_eq!(item.asset.name.as_deref(), Some(name));
            assert_eq!(item.asset.ticker, Some(name.to_uppercase()));
            let address = item.asset.revocation_address.as_deref().unwrap();
            assert_eq!(Address::decode(address)?.puzzle_hash, revocation);
        }
    }
    Ok(())
}

#[tokio::test]
async fn overflowing_requested_cat_rejects_import_before_caching_any_cats() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(0).await?;
    let first = Bytes32::new([1; 32]);
    let second = Bytes32::new([2; 32]);
    let offer = offer_requesting_cats([(first, None, [1, 2]), (second, None, [u64::MAX, 1])])?;

    let sage = app.sage.read().await;
    assert!(matches!(
        sage.import_offer(ImportOffer { offer }).await,
        Err(sage::Error::Driver(DriverError::AmountOverflow))
    ));
    let wallet = sage.wallet()?;
    assert!(wallet.db.asset(first).await?.is_none());
    assert!(wallet.db.asset(second).await?.is_none());
    Ok(())
}

#[tokio::test]
async fn test_cat_offer_not_completed_by_another_offer_of_the_same_coins() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(10_000).await?;
    let bob = app.setup_bls(1000).await?;

    // The fee is paid by the XCH coin, whose spend also carries the offer's terms, so the CAT
    // coin's spend is the same in both offers.
    let (first, second) = reused_cat_offers(&mut app, alice, true).await?;

    assert_only_second_offer_completed(&mut app, alice, bob, first, second).await
}

#[tokio::test]
async fn test_cat_offer_not_completed_by_another_offer_with_a_different_fee_coin() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(10_000).await?;
    let bob = app.setup_bls(1000).await?;

    // Taking the second offer spends the first one's CAT coin, but not its fee coin.
    let (first, second) = reused_cat_offers(&mut app, alice, false).await?;

    assert_only_second_offer_completed(&mut app, alice, bob, first, second).await
}

/// Makes two offers of the same CAT coin for the same amount with a fee, asking for different
/// amounts of XCH. The fee is paid from the same XCH coin, or from a different one for each.
async fn reused_cat_offers(
    app: &mut TestApp,
    maker: u32,
    same_fee_coin: bool,
) -> Result<(String, String)> {
    app.login(Login { fingerprint: maker }).await?;
    app.wait_for_coins().await;

    // Split the XCH, so that there are two coins left after issuing the CAT.
    let own = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    app.send_xch(SendXch {
        confirmed_handles: Vec::new(),
        address: own,
        amount: Amount::u64(5000),
        fee: Amount::u64(0),
        memos: vec![],
        clawback: None,
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
        deduct_fee: false,
    })
    .await?;
    app.wait_for_coins().await;

    app.issue_cat(IssueCat {
        name: "Reused".to_string(),
        ticker: "RSD".to_string(),
        amount: Amount::u64(1000),
        revocable: false,
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let cat_id = app.get_cats(GetCats {}).await?.cats[0]
        .asset_id
        .clone()
        .expect("the CAT has an asset id");
    let asset_id = Bytes32::try_from(hex::decode(&cat_id)?)?;

    let (cat_coin_id, xch_coin_ids) = {
        let sage = app.sage.read().await;
        let db = &sage.wallet()?.db;

        (
            db.selectable_cat_coins(asset_id).await?[0].coin.coin_id(),
            db.selectable_xch_coins()
                .await?
                .iter()
                .map(Coin::coin_id)
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(xch_coin_ids.len(), 2);

    let make_offer = async |app: &TestApp, requested: u64, xch_coin_id: Bytes32| {
        app.make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![OfferAmount {
                asset_id: None,
                hidden_puzzle_hash: None,
                amount: Amount::u64(requested),
            }],
            offered_assets: vec![OfferAmount {
                asset_id: Some(cat_id.clone()),
                hidden_puzzle_hash: None,
                amount: Amount::u64(300),
            }],
            fee: Amount::u64(1),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: Some(vec![cat_coin_id.to_string(), xch_coin_id.to_string()]),
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await
    };

    let first = make_offer(app, 100, xch_coin_ids[0]).await?.offer;
    let second_fee_coin_id = if same_fee_coin {
        xch_coin_ids[0]
    } else {
        xch_coin_ids[1]
    };
    let second = make_offer(app, 200, second_fee_coin_id).await?.offer;

    Ok((first, second))
}

/// Takes the second of two offers which share coins spent for the same amounts, and checks that
/// only the second is completed, both when the offers are viewed and once the offer queue has
/// checked them. Taking the second offer spends the first one's coins, which cancels it.
async fn assert_only_second_offer_completed(
    app: &mut TestApp,
    maker: u32,
    taker: u32,
    first: String,
    second: String,
) -> Result<()> {
    app.login(Login { fingerprint: taker }).await?;
    app.wait_for_coins().await;

    app.take_offer(TakeOffer {
        amount: None,
        offer: second.clone(),
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;

    let status = async |app: &TestApp, offer: &str| -> Result<OfferRecordStatus> {
        Ok(app
            .view_offer(ViewOffer {
                offer: offer.to_string(),
            })
            .await?
            .status)
    };

    let mut second_status = status(app, &second).await?;

    for _ in 0..100 {
        if matches!(second_status, OfferRecordStatus::Completed) {
            break;
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
        second_status = status(app, &second).await?;
    }

    assert!(
        matches!(second_status, OfferRecordStatus::Completed),
        "{second_status:?}"
    );

    let first_status = status(app, &first).await?;
    assert!(
        matches!(first_status, OfferRecordStatus::Cancelled),
        "{first_status:?}"
    );

    app.login(Login { fingerprint: maker }).await?;
    app.wait_for_coins().await;

    let first_id = app
        .import_offer(ImportOffer { offer: first })
        .await?
        .offer_id;
    let second_id = app
        .import_offer(ImportOffer { offer: second })
        .await?
        .offer_id;

    let statuses = StdMutex::new(HashMap::new());

    app.consume_until(|event| {
        let mut statuses = statuses.lock().expect("lock poisoned");

        if let SyncEvent::OfferUpdated { offer_id, status } = event {
            statuses.insert(offer_id.to_string(), status);
        }

        statuses.contains_key(&first_id) && statuses.contains_key(&second_id)
    })
    .await;

    let statuses = statuses.into_inner().expect("lock poisoned");
    assert_eq!(statuses[&first_id], OfferStatus::Cancelled);
    assert_eq!(statuses[&second_id], OfferStatus::Completed);

    Ok(())
}

#[tokio::test]
async fn test_coin_id_lookups_reject_non_hex_input() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let coin_id = app
        .get_coins(GetCoins {
            asset_id: None,
            offset: 0,
            limit: 10,
            sort_mode: CoinSortMode::default(),
            filter_mode: CoinFilterMode::default(),
            ascending: false,
        })
        .await?
        .coins
        .into_iter()
        .next()
        .expect("should have a coin")
        .coin_id;

    let coins = app
        .get_coins_by_ids(GetCoinsByIds {
            coin_ids: vec![coin_id.clone(), format!("0x{coin_id}")],
        })
        .await?
        .coins;
    assert_eq!(coins.len(), 1);
    assert_eq!(coins[0].coin_id, coin_id);

    assert!(
        app.get_are_coins_spendable(GetAreCoinsSpendable {
            coin_ids: vec![coin_id.clone()],
        })
        .await?
        .spendable
    );

    // These used to be spliced into the SQL as X'...' literals, so this payload
    // matched every coin in the wallet.
    let injection = "00') OR 1=1 OR coin_hash IN (X'00".to_string();

    assert!(
        app.get_coins_by_ids(GetCoinsByIds {
            coin_ids: vec![injection.clone()],
        })
        .await
        .is_err()
    );
    assert!(
        app.get_are_coins_spendable(GetAreCoinsSpendable {
            coin_ids: vec![injection.clone()],
        })
        .await
        .is_err()
    );

    let sage = app.sage.read().await;
    let unlocked = sage
        .filter_unlocked_coins(FilterUnlockedCoins {
            coin_ids: vec![coin_id.clone()],
        })
        .await?
        .coin_ids;
    assert_eq!(unlocked, vec![coin_id]);
    assert!(
        sage.filter_unlocked_coins(FilterUnlockedCoins {
            coin_ids: vec![injection],
        })
        .await
        .is_err()
    );

    Ok(())
}

#[tokio::test]
async fn test_send_xch_with_coin_ids() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let selectable = async |app: &TestApp| -> Result<Vec<Coin>> {
        Ok(app
            .sage
            .read()
            .await
            .wallet()?
            .db
            .selectable_xch_coins()
            .await?)
    };
    let send = |coin_ids: Vec<String>, address: String, amount: u64| SendXch {
        confirmed_handles: Vec::new(),
        address,
        amount: Amount::u64(amount),
        fee: Amount::u64(0),
        memos: vec![],
        clawback: None,
        auto_submit: true,
        coin_ids: Some(coin_ids),
        fee_per_cost: None,
        deduct_fee: false,
    };

    let own = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    let start = selectable(&app).await?;
    assert_eq!(start.len(), 1);
    let first = start[0].coin_id();

    // A chosen coin is spent: 400 to ourselves, 600 change.
    app.send_xch(send(vec![first.to_string()], own.clone(), 400))
        .await?;
    app.wait_for_coins().await;

    let coins = selectable(&app).await?;
    let mut amounts: Vec<u64> = coins.iter().map(|coin| coin.amount).collect();
    amounts.sort_unstable();
    assert_eq!(amounts, vec![400, 600]);

    // A coin this wallet does not have, and one it has already spent, are refused.
    for coin_id in [Bytes32::new([7; 32]), first] {
        let error = app
            .send_xch(send(vec![coin_id.to_string()], own.clone(), 1))
            .await
            .expect_err("a coin the wallet cannot select must be refused");
        assert!(error.to_string().contains("cannot be selected"), "{error}");
    }

    // A coin backing an open offer is refused too: choosing it must not cancel the offer.
    let locked = coins
        .iter()
        .find(|coin| coin.amount == 400)
        .expect("400 coin");
    let free = coins
        .iter()
        .find(|coin| coin.amount == 600)
        .expect("600 coin");
    app.make_offer(MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
        reserve_coins: None,
        requested_assets: vec![OfferAmount {
            asset_id: None,
            hidden_puzzle_hash: None,
            amount: Amount::u64(1),
        }],
        offered_assets: vec![OfferAmount {
            asset_id: None,
            hidden_puzzle_hash: None,
            amount: Amount::u64(400),
        }],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second: None,
        never_expires: None,
        auto_import: true,
        coin_ids: Some(vec![locked.coin_id().to_string()]),
    })
    .await?;

    let error = app
        .send_xch(send(vec![locked.coin_id().to_string()], own.clone(), 1))
        .await
        .expect_err("a coin locked in an offer must be refused");
    assert!(error.to_string().contains("cannot be selected"), "{error}");

    app.send_xch(send(vec![free.coin_id().to_string()], own, 100))
        .await?;

    Ok(())
}

#[tokio::test]
async fn test_pre_split_offer() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let offer_amount = |amount: u64| OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };

    let response = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![offer_amount(1)],
            offered_assets: vec![offer_amount(300)],
            fee: Amount::u64(50),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: None,
            pre_split_fee: Some(Amount::u64(10)),
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?;

    assert!(response.pre_split_transaction_id.is_some());

    // The offer is imported even though auto_import is off, and is pending until the split
    // is confirmed, so it isn't shared before its coins exist.
    let status = async |app: &TestApp| -> Result<OfferRecordStatus> {
        Ok(app
            .get_offer(GetOffer {
                offer_id: response.offer_id.clone(),
            })
            .await?
            .offer
            .status)
    };
    assert!(matches!(status(&app).await?, OfferRecordStatus::Pending));

    let error = app
        .cancel_offer(CancelOffer {
            offer_id: response.offer_id.clone(),
            fee: Amount::u64(0),
            auto_submit: false,
            coin_ids: None,
            fee_per_cost: None,
        })
        .await
        .expect_err("a pending offer can't be cancelled on-chain");
    assert!(error.to_string().contains("split"), "{error}");

    app.consume_until(|event| {
        matches!(
            event,
            SyncEvent::OfferUpdated {
                status: OfferStatus::Active,
                ..
            }
        )
    })
    .await;
    assert!(matches!(status(&app).await?, OfferRecordStatus::Active));

    // Only the offered amount and its fee are locked by the offer, and the rest is spendable
    // once the wallet has synced the change.
    let mut amounts = Vec::new();

    for _ in 0..100 {
        amounts = app
            .sage
            .read()
            .await
            .wallet()?
            .db
            .selectable_xch_coins()
            .await?
            .iter()
            .map(|coin| coin.amount)
            .collect::<Vec<_>>();

        if !amounts.is_empty() {
            break;
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert_eq!(amounts, vec![640]);

    Ok(())
}

#[tokio::test]
async fn test_pre_split_cat_offer() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(10_000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    app.issue_cat(IssueCat {
        name: "Split".to_string(),
        ticker: "SPL".to_string(),
        amount: Amount::u64(1000),
        revocable: false,
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let cat_id = app.get_cats(GetCats {}).await?.cats[0]
        .asset_id
        .clone()
        .expect("the CAT has an asset id");
    let asset_id = Bytes32::try_from(hex::decode(&cat_id)?)?;

    let response = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            requested_assets: vec![OfferAmount {
                asset_id: None,
                hidden_puzzle_hash: None,
                amount: Amount::u64(1),
            }],
            offered_assets: vec![OfferAmount {
                asset_id: Some(cat_id),
                hidden_puzzle_hash: None,
                amount: Amount::u64(300),
            }],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: None,
            pre_split_fee: Some(Amount::u64(10)),
            pre_split_fee_per_cost: None,
            reserve_coins: None,
        })
        .await?;

    assert!(response.pre_split_transaction_id.is_some());

    let status = async |app: &TestApp| -> Result<OfferRecordStatus> {
        Ok(app
            .get_offer(GetOffer {
                offer_id: response.offer_id.clone(),
            })
            .await?
            .offer
            .status)
    };
    assert!(matches!(status(&app).await?, OfferRecordStatus::Pending));

    app.consume_until(|event| {
        matches!(
            event,
            SyncEvent::OfferUpdated {
                status: OfferStatus::Active,
                ..
            }
        )
    })
    .await;
    assert!(matches!(status(&app).await?, OfferRecordStatus::Active));

    // Only the offered CAT amount is locked by the offer. The split fee comes out of the XCH
    // left over from issuing the CAT, and the rest of both is spendable.
    let mut amounts = (Vec::new(), Vec::new());

    for _ in 0..100 {
        let sage = app.sage.read().await;
        let db = &sage.wallet()?.db;

        amounts = (
            db.selectable_cat_coins(asset_id)
                .await?
                .iter()
                .map(|cat| cat.coin.amount)
                .collect::<Vec<_>>(),
            db.selectable_xch_coins()
                .await?
                .iter()
                .map(|coin| coin.amount)
                .collect::<Vec<_>>(),
        );

        if !amounts.0.is_empty() && !amounts.1.is_empty() {
            break;
        }

        drop(sage);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert_eq!(amounts, (vec![700], vec![8990]));

    Ok(())
}

#[tokio::test]
async fn test_resolve_handle_rejects_invalid_handles() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(0).await?;

    for handle in ["@Alice", "al", "alice.xch", "@@alice"] {
        let error = app
            .resolve_handle(ResolveHandle {
                handle: handle.to_string(),
            })
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("status 400"), "{handle}: {error}");
        assert!(error.contains("Invalid handle"), "{handle}: {error}");
    }

    Ok(())
}

#[tokio::test]
async fn test_resolve_handle_rejects_unsupported_networks() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(0).await?;

    // A network which doesn't inherit from a built-in network has no XCHandles deployment,
    // and must not fall back to another network's. The tests configure their own API, so
    // that is removed too.
    for network in &mut app.sage.write().await.network_list.networks {
        network.inherit = None;
        network.xchandles = None;
    }

    let error = app
        .resolve_handle(ResolveHandle {
            handle: "alice".to_string(),
        })
        .await
        .unwrap_err()
        .to_string();

    assert!(error.contains("status 400"), "{error}");
    assert!(error.contains("not supported on this network"), "{error}");

    Ok(())
}

fn handles_request(filter: HandleFilterMode, include_unverified: bool) -> GetHandles {
    GetHandles {
        filter,
        include_unverified,
        refresh: false,
        search: None,
        offset: 0,
        limit: 50,
    }
}

fn stored_handle(
    registry_launcher_id: Bytes32,
    handle: &str,
    owner_launcher_id: Bytes32,
    resolved_puzzle_hash: Bytes32,
) -> XchandleRow {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();

    XchandleRow {
        registry_launcher_id,
        handle: handle.to_string(),
        handle_hash: Bytes32::new([1; 32]),
        owner_launcher_id,
        resolved_launcher_id: owner_launcher_id,
        resolved_puzzle_hash,
        expiration: now + 365 * 24 * 60 * 60,
        slot_coin_id: Bytes32::new([2; 32]),
        slot_counter: 0,
        slot_left_handle_hash: Bytes32::new([3; 32]),
        slot_right_handle_hash: Bytes32::new([4; 32]),
        slot_parent_id: Bytes32::new([5; 32]),
        slot_parent_parent_id: Bytes32::new([6; 32]),
        slot_parent_inner_puzzle_hash: Bytes32::new([7; 32]),
        slot_confirmation_height: 1,
        resolved_coin_id: Bytes32::new([8; 32]),
        resolved_confirmation_height: 1,
        indexed_height: 1,
        verified_height: 1,
        verified_timestamp: now - 60,
        last_verified_at: now - 60,
        status: XchandleStatus::Verified,
        status_reason: None,
        previous_resolved_launcher_id: None,
        previous_resolved_puzzle_hash: None,
        last_sent_puzzle_hash: None,
    }
}

fn handle_names(handles: &[sage_api::HandleRecord]) -> Vec<&str> {
    handles
        .iter()
        .map(|handle| handle.handle.as_str())
        .collect()
}

#[tokio::test]
async fn test_owned_handles_are_per_wallet() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(0).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_mutable_nft(&mut app).await?;
    let owned_nft = Address::decode(&nft_id)?.puzzle_hash;
    let resolved = Bytes32::new([0xaa; 32]);

    {
        let sage = app.sage.read().await;
        let registry = sage
            .network()
            .xchandles()
            .expect("testnet11 has a deployment")
            .registry_launcher_id;
        let db = &sage.wallet()?.shared_db;

        db.upsert_xchandle(&stored_handle(registry, "alice", owned_nft, resolved))
            .await?;
        db.upsert_xchandle(&stored_handle(
            registry,
            "zed",
            Bytes32::new([0xbb; 32]),
            resolved,
        ))
        .await?;
    }

    let owned = app
        .get_handles(handles_request(HandleFilterMode::Owned, false))
        .await?;
    assert_eq!(handle_names(&owned.handles), ["alice"]);
    assert_eq!(owned.total, 1);

    // Handle mappings are shared with the other wallets on the network, but only the wallet
    // holding the owner NFT owns the handle.
    app.login(Login { fingerprint: bob }).await?;

    let owned = app
        .get_handles(handles_request(HandleFilterMode::Owned, false))
        .await?;
    assert!(owned.handles.is_empty());
    assert_eq!(owned.total, 0);

    let all = app
        .get_handles(handles_request(HandleFilterMode::All, false))
        .await?;
    assert_eq!(handle_names(&all.handles), ["alice", "zed"]);

    Ok(())
}

#[tokio::test]
async fn test_known_handles() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_mutable_nft(&mut app).await?;
    let owned_nft = Address::decode(&nft_id)?.puzzle_hash;

    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;
    let wallet_puzzle_hash = Address::decode(&address)?.puzzle_hash;
    let other_puzzle_hash = Bytes32::new([0xaa; 32]);
    let other_nft = Bytes32::new([0xbb; 32]);

    {
        let sage = app.sage.read().await;
        let registry = sage
            .network()
            .xchandles()
            .expect("testnet11 has a deployment")
            .registry_launcher_id;
        let db = &sage.wallet()?.shared_db;

        db.upsert_xchandle(&stored_handle(
            registry,
            "alice",
            owned_nft,
            wallet_puzzle_hash,
        ))
        .await?;

        let mut bob = stored_handle(registry, "bob", other_nft, other_puzzle_hash);
        bob.previous_resolved_puzzle_hash = Some(Bytes32::new([0xcc; 32]));
        db.upsert_xchandle(&bob).await?;

        // Mappings which can't be relied on are only listed on request, and never used to
        // label an address.
        let mut carol = stored_handle(registry, "carol", owned_nft, wallet_puzzle_hash);
        carol.status = XchandleStatus::Unverified;
        carol.status_reason = Some("Handle not found".to_string());
        db.upsert_xchandle(&carol).await?;

        let mut dave = stored_handle(registry, "dave", other_nft, wallet_puzzle_hash);
        dave.expiration = 1;
        db.upsert_xchandle(&dave).await?;

        let mut erin = stored_handle(registry, "erin", other_nft, wallet_puzzle_hash);
        erin.status = XchandleStatus::Stale;
        db.upsert_xchandle(&erin).await?;

        // Too old to rely on, but still listed and looked up, marked as outdated.
        let mut gina = stored_handle(registry, "gina", other_nft, other_puzzle_hash);
        gina.last_verified_at -= 2 * 24 * 60 * 60;
        db.upsert_xchandle(&gina).await?;

        // A mapping from another registry is never used for this network's.
        db.upsert_xchandle(&stored_handle(
            Bytes32::new([0xdd; 32]),
            "frank",
            owned_nft,
            wallet_puzzle_hash,
        ))
        .await?;
    }

    let all = app
        .get_handles(handles_request(HandleFilterMode::All, false))
        .await?;
    assert_eq!(handle_names(&all.handles), ["alice", "bob", "gina"]);
    assert_eq!(all.total, 3);
    assert!(all.handles.iter().all(|handle| handle.cached));
    assert_eq!(all.handles[0].address, address);
    assert_eq!(all.handles[0].status, HandleStatus::Verified);
    assert_eq!(all.handles[1].status, HandleStatus::Changed);
    assert!(all.handles[1].previous_address.is_some());
    assert_eq!(all.handles[0].verification, HandleVerification::Verified);
    assert_eq!(all.handles[2].verification, HandleVerification::Outdated);

    let everything = app
        .get_handles(handles_request(HandleFilterMode::All, true))
        .await?;
    assert_eq!(
        handle_names(&everything.handles),
        ["alice", "bob", "carol", "dave", "erin", "gina"]
    );
    assert_eq!(
        everything
            .handles
            .iter()
            .map(|handle| handle.verification)
            .collect::<Vec<_>>(),
        [
            HandleVerification::Verified,
            HandleVerification::Verified,
            HandleVerification::Unverified,
            HandleVerification::Expired,
            HandleVerification::Stale,
            HandleVerification::Outdated,
        ]
    );
    assert_eq!(
        everything.handles[2].verification_reason.as_deref(),
        Some("Handle not found")
    );

    // Ownership is decided by the owner launcher ID in the slot, not by the NFT's display name.
    let owned = app
        .get_handles(handles_request(HandleFilterMode::Owned, false))
        .await?;
    assert_eq!(handle_names(&owned.handles), ["alice"]);

    let owned = app
        .get_handles(handles_request(HandleFilterMode::Owned, true))
        .await?;
    assert_eq!(handle_names(&owned.handles), ["alice", "carol"]);

    let page = app
        .get_handles(GetHandles {
            offset: 1,
            limit: 1,
            ..handles_request(HandleFilterMode::All, false)
        })
        .await?;
    assert_eq!(handle_names(&page.handles), ["bob"]);
    assert_eq!(page.total, 3);

    // A page past the end still reports the total.
    let past_end = app
        .get_handles(GetHandles {
            offset: 10,
            ..handles_request(HandleFilterMode::All, false)
        })
        .await?;
    assert!(past_end.handles.is_empty());
    assert_eq!(past_end.total, 3);

    // Searching matches handles past the first page, by handle or by the address they
    // resolve to.
    let search = |search: &str| GetHandles {
        search: Some(search.to_string()),
        limit: 1,
        ..handles_request(HandleFilterMode::All, false)
    };
    let found = app.get_handles(search(" @GIN ")).await?;
    assert_eq!(handle_names(&found.handles), ["gina"]);
    assert_eq!(found.total, 1);
    let found = app.get_handles(search(&address)).await?;
    assert_eq!(handle_names(&found.handles), ["alice"]);
    assert_eq!(found.total, 1);
    let found = app.get_handles(search("nobody")).await?;
    assert!(found.handles.is_empty());
    assert_eq!(found.total, 0);

    let unknown = hex::encode([0xee; 32]);
    let results = app
        .lookup_address_handles(LookupAddressHandles {
            addresses: vec![
                address.clone(),
                hex::encode(other_puzzle_hash),
                format!("0x{unknown}"),
                address.clone(),
            ],
        })
        .await?
        .results;

    assert_eq!(results.len(), 4);
    assert_eq!(results[0].address, address);
    assert_eq!(handle_names(&results[0].handles), ["alice"]);
    assert_eq!(handle_names(&results[1].handles), ["bob", "gina"]);
    assert_eq!(
        results[1].handles[1].verification,
        HandleVerification::Outdated
    );
    assert_eq!(results[2].address, format!("0x{unknown}"));
    assert!(results[2].handles.is_empty());
    assert_eq!(handle_names(&results[3].handles), ["alice"]);

    let empty = app
        .lookup_address_handles(LookupAddressHandles { addresses: vec![] })
        .await?;
    assert!(empty.results.is_empty());

    // The wallet's handle NFT names `@alice`. If it can't be verified, refreshing leaves the
    // store as it was rather than failing or trusting the name.
    for network in &mut app.sage.write().await.network_list.networks {
        if let Some(mut config) = network.xchandles() {
            config.api_url = "http://127.0.0.1:1".to_string();
            network.xchandles = Some(config);
        }
    }

    let refreshed = app
        .get_handles(GetHandles {
            refresh: true,
            ..handles_request(HandleFilterMode::Owned, false)
        })
        .await?;
    assert_eq!(handle_names(&refreshed.handles), ["alice"]);

    Ok(())
}

#[tokio::test]
async fn test_lookup_address_handles_rejects_invalid_addresses() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(0).await?;

    let mainnet = Address::new(Bytes32::new([1; 32]), "xch".to_string()).encode()?;

    // Handles are rejected rather than resolved, since lookups never use the network.
    for address in [mainnet.as_str(), "@alice", "alice", "abcd"] {
        let error = app
            .lookup_address_handles(LookupAddressHandles {
                addresses: vec![address.to_string()],
            })
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("status 400"), "{address}: {error}");
    }

    let error = app
        .lookup_address_handles(LookupAddressHandles {
            addresses: vec![hex::encode([1; 32]); 1001],
        })
        .await
        .unwrap_err()
        .to_string();
    assert!(error.contains("status 400"), "{error}");
    assert!(error.contains("At most 1000"), "{error}");

    Ok(())
}

#[tokio::test]
async fn test_handle_endpoints_reject_invalid_handles() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(0).await?;

    for handle in ["@Alice", "al", "alice.xch"] {
        let error = app
            .get_handle(GetHandle {
                handle: handle.to_string(),
            })
            .await
            .unwrap_err()
            .to_string();

        assert!(error.contains("status 400"), "{handle}: {error}");
        assert!(error.contains("Invalid handle"), "{handle}: {error}");
    }

    Ok(())
}

#[tokio::test]
async fn test_handle_endpoints_reject_unsupported_networks() -> Result<()> {
    let mut app = TestApp::new().await?;
    app.setup_bls(0).await?;

    for network in &mut app.sage.write().await.network_list.networks {
        network.inherit = None;
        network.xchandles = None;
    }

    let errors = [
        app.get_handle(GetHandle {
            handle: "alice".to_string(),
        })
        .await
        .unwrap_err(),
        app.get_handles(handles_request(HandleFilterMode::All, false))
            .await
            .unwrap_err(),
        app.lookup_address_handles(LookupAddressHandles {
            addresses: vec![hex::encode([1; 32])],
        })
        .await
        .unwrap_err(),
    ];

    for error in errors {
        let error = error.to_string();
        assert!(error.contains("status 400"), "{error}");
        assert!(error.contains("not supported on this network"), "{error}");
    }

    Ok(())
}

fn find_nft<'a>(assets: &'a [OfferAsset], nft_id: &str) -> &'a OfferAsset {
    assets
        .iter()
        .find(|asset| asset.asset.asset_id.as_deref() == Some(nft_id))
        .expect("missing nft in offer summary")
}

/// Mints an NFT with the any metadata updater and `XCHandles` metadata, as a handle NFT would be.
async fn mint_mutable_nft(app: &mut TestApp) -> Result<String> {
    mint_mutable_nft_named(app, "@alice").await
}

/// Mints an NFT like [`mint_mutable_nft`], with the given display name.
async fn mint_mutable_nft_named(app: &mut TestApp, display_name: &str) -> Result<String> {
    app.create_did(CreateDid {
        name: "Alice".to_string(),
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let did_id = app.get_dids(GetDids {}).await?.dids[0].launcher_id.clone();
    let did_id = Address::decode(&did_id)?.puzzle_hash;

    let (coin_spends, launcher_id) = {
        let wallet = app.sage.read().await.wallet()?;
        let mut ctx = SpendContext::new();

        let metadata = ctx.alloc_hashed(&HandleNftMetadata {
            display_name: Some(display_name.to_string()),
            image_uris: vec!["https://example.com/alice.png".to_string()],
            image_hash: Some(Bytes32::new([1; 32])),
            ..Default::default()
        })?;

        let actions = [
            Action::fee(0),
            Action::mint_nft_from_did(
                Id::Existing(did_id),
                metadata,
                ANY_METADATA_UPDATER_HASH.into(),
                Bytes32::default(),
                0,
                1,
            ),
            Action::update_nft(
                Id::New(1),
                vec![],
                Some(TransferNftById::new(Some(Id::Existing(did_id)), vec![])),
            ),
        ];

        let outputs = wallet.spend(&mut ctx, vec![], &actions).await?;
        let launcher_id = outputs
            .nfts
            .values()
            .next()
            .expect("missing nft")
            .info
            .launcher_id;

        (ctx.take(), launcher_id)
    };

    app.sign_coin_spends(SignCoinSpends {
        coin_spends: serde_json::from_value(serde_json::to_value(&coin_spends)?)?,
        auto_submit: true,
        partial: false,
        aggregated_signature: None,
    })
    .await?;
    app.wait_for_coins().await;

    Ok(Address::new(launcher_id, "nft".to_string()).encode()?)
}

#[tokio::test]
async fn test_mutable_nft() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_mutable_nft(&mut app).await?;

    let nft = app
        .get_nft(GetNft {
            nft_id: nft_id.clone(),
        })
        .await?
        .nft
        .expect("missing nft");
    assert_eq!(nft.metadata_updater_kind, NftUpdaterKind::Any);
    assert_eq!(nft.name.as_deref(), Some("@alice"));
    assert_eq!(nft.data_uris, ["https://example.com/alice.png"]);
    assert_eq!(nft.edition_number, None);

    // Appending a URI is rejected before anything is signed, by both endpoints that can do it.
    let error = app
        .add_nft_uri(AddNftUri {
            nft_id: nft_id.clone(),
            uri: "https://example.com/other.png".to_string(),
            fee: Amount::u64(0),
            kind: NftUriKind::Data,
            auto_submit: false,
            fee_per_cost: None,
        })
        .await
        .expect_err("adding a URI to a mutable NFT must fail");
    assert!(
        error.to_string().contains("default metadata updater"),
        "{error}"
    );

    let error = app
        .create_transaction(CreateTransaction {
            confirmed_handles: Vec::new(),
            actions: vec![ApiAction::UpdateNft(UpdateNftAction {
                id: ApiId::Existing {
                    asset_id: nft_id.clone(),
                },
                new_uris: vec![NewNftUri {
                    kind: NftUriKind::Data,
                    uri: "https://example.com/other.png".to_string(),
                }],
                transfer: None,
            })],
            selected_coin_ids: vec![],
            auto_submit: false,
            fee_per_cost: None,
        })
        .await
        .expect_err("adding a URI to a mutable NFT must fail");
    assert!(
        error.to_string().contains("default metadata updater"),
        "{error}"
    );

    // The NFT is flagged as mutable on the maker side of an offer.
    let xch = OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(1),
    };
    let nft_amount = OfferAmount {
        asset_id: Some(nft_id.clone()),
        hidden_puzzle_hash: None,
        amount: Amount::u64(1),
    };

    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
            requested_assets: vec![xch.clone()],
            offered_assets: vec![nft_amount.clone()],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: true,
            coin_ids: None,
        })
        .await?
        .offer;

    let summary = app.view_offer(ViewOffer { offer }).await?.offer;
    let asset = find_nft(&summary.maker, &nft_id);
    assert_eq!(asset.nft_metadata_updater_kind, Some(NftUpdaterKind::Any));
    assert_eq!(asset.asset.name.as_deref(), Some("@alice"));
    assert!(
        summary
            .taker
            .iter()
            .all(|asset| asset.nft_metadata_updater_kind.is_none())
    );

    // The same is true for offers imported into the wallet.
    let offers = app.get_offers(GetOffers::default()).await?.offers;
    let asset = find_nft(&offers[0].summary.maker, &nft_id);
    assert_eq!(asset.nft_metadata_updater_kind, Some(NftUpdaterKind::Any));
    assert_eq!(asset.asset.name.as_deref(), Some("@alice"));

    // And on the taker side, when the NFT is requested.
    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
            requested_assets: vec![nft_amount],
            offered_assets: vec![xch],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: None,
        })
        .await?
        .offer;

    let summary = app.view_offer(ViewOffer { offer }).await?.offer;
    let asset = find_nft(&summary.taker, &nft_id);
    assert_eq!(asset.nft_metadata_updater_kind, Some(NftUpdaterKind::Any));
    assert_eq!(asset.asset.name.as_deref(), Some("@alice"));

    // NFTs minted by Sage use the default, append-only updater and aren't flagged.
    let did_id = app.get_dids(GetDids {}).await?.dids[0].launcher_id.clone();
    let default_nft_id = app
        .bulk_mint_nfts(serde_json::from_value::<BulkMintNfts>(serde_json::json!({
            "mints": [{}],
            "did_id": did_id,
            "fee": 0,
            "auto_submit": true,
        }))?)
        .await?
        .nft_ids
        .remove(0);
    app.wait_for_coins().await;

    let nft = app
        .get_nft(GetNft {
            nft_id: default_nft_id,
        })
        .await?
        .nft
        .expect("missing nft");
    assert_eq!(nft.metadata_updater_kind, NftUpdaterKind::Default);
    assert_eq!(nft.edition_number, Some(1));

    Ok(())
}

/// Creates a DID and mints an NFT with it, with a royalty in basis points.
async fn mint_royalty_nft(app: &mut TestApp, royalty_basis_points: u16) -> Result<String> {
    app.create_did(CreateDid {
        name: "Alice".to_string(),
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let did_id = app.get_dids(GetDids {}).await?.dids[0].launcher_id.clone();
    let nft_id = app
        .bulk_mint_nfts(serde_json::from_value::<BulkMintNfts>(serde_json::json!({
            "mints": [{ "royalty_ten_thousandths": royalty_basis_points }],
            "did_id": did_id,
            "fee": 0,
            "auto_submit": true,
        }))?)
        .await?
        .nft_ids
        .remove(0);
    app.wait_for_coins().await;

    Ok(nft_id)
}

/// The royalties shown before an offer is approved are the ones the offer it builds pays, and an
/// offer is only made with the royalties it was approved with.
#[tokio::test]
async fn test_make_offer_royalties_match_the_offer() -> Result<()> {
    Box::pin(check_make_offer_royalties(None)).await
}

/// As [`test_make_offer_royalties_match_the_offer`], for an offer which splits its coins first.
#[tokio::test]
async fn test_make_offer_royalties_match_the_pre_split_offer() -> Result<()> {
    Box::pin(check_make_offer_royalties(Some(Amount::u64(0)))).await
}

async fn check_make_offer_royalties(pre_split_fee: Option<Amount>) -> Result<()> {
    let pre_split = pre_split_fee.is_some();
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(10_000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_royalty_nft(&mut app, 300).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    let mut cat_ids = Vec::new();

    for ticker in ["RYL", "SML"] {
        app.issue_cat(IssueCat {
            name: ticker.to_string(),
            ticker: ticker.to_string(),
            amount: Amount::u64(1000),
            revocable: false,
            fee: Amount::u64(0),
            auto_submit: true,
            fee_per_cost: None,
        })
        .await?;
        app.wait_for_coins().await;

        let cats = app.get_cats(GetCats {}).await?.cats;
        let cat = cats
            .into_iter()
            .find(|cat| cat.ticker.as_deref() == Some(ticker))
            .expect("missing CAT");
        cat_ids.push(cat.asset_id.expect("the CAT has an asset id"));
    }

    let cat_id = cat_ids[0].clone();
    // A 3% royalty on 10 mojos rounds down to nothing.
    let small_cat_id = cat_ids[1].clone();

    let request = MakeOffer {
        require_explicit_terms: false,
        confirmed_handles: Vec::new(),
        requested_assets: vec![OfferAmount {
            asset_id: Some(nft_id.clone()),
            hidden_puzzle_hash: None,
            amount: Amount::u64(1),
        }],
        offered_assets: vec![
            OfferAmount {
                asset_id: None,
                hidden_puzzle_hash: None,
                amount: Amount::u64(1000),
            },
            OfferAmount {
                asset_id: Some(cat_id.clone()),
                hidden_puzzle_hash: None,
                amount: Amount::u64(100),
            },
            OfferAmount {
                asset_id: Some(small_cat_id.clone()),
                hidden_puzzle_hash: None,
                amount: Amount::u64(10),
            },
        ],
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second: None,
        never_expires: None,
        // As the Sage Apps bridge makes offers.
        auto_import: true,
        coin_ids: None,
        pre_split_fee,
        pre_split_fee_per_cost: None,
        reserve_coins: None,
    };

    let royalties = app
        .sage
        .read()
        .await
        .make_offer_royalties(request.clone())
        .await?;
    assert_eq!(royalties.xch, 30);
    assert_eq!(royalties.cats.get(&cat_id), Some(&3));
    assert_eq!(royalties.cats.len(), 1);

    // Royalties other than the approved ones are refused before anything is signed.
    let mut changed = royalties.clone();
    changed.xch += 1;
    let refused = app
        .sage
        .read()
        .await
        .make_offer_with_royalties(request.clone(), &changed)
        .await;
    assert!(matches!(refused, Err(sage::Error::OfferRoyaltiesChanged)));
    let saved = app.sage.read().await.wallet()?.db.offers(None).await?;
    assert!(saved.is_empty(), "a refused offer must not be saved");
    let pending = app
        .get_pending_transactions(GetPendingTransactions {})
        .await?
        .transactions;
    assert!(pending.is_empty(), "a refused offer must not split coins");

    let response = app
        .sage
        .read()
        .await
        .make_offer_with_royalties(request, &royalties)
        .await?;
    assert_eq!(response.pre_split_transaction_id.is_some(), pre_split);
    let offer = response.offer;

    let summary = app.view_offer(ViewOffer { offer }).await?.offer;
    let royalty = |asset_id: Option<&str>| {
        summary
            .maker
            .iter()
            .find(|asset| asset.asset.asset_id.as_deref() == asset_id)
            .expect("missing offered asset")
            .royalty
            .to_u64()
    };
    assert_eq!(royalty(None), Some(royalties.xch));
    assert_eq!(royalty(Some(&cat_id)), Some(3));
    assert_eq!(royalty(Some(&small_cat_id)), Some(0));

    let saved = app.sage.read().await.wallet()?.db.offers(None).await?;
    assert_eq!(saved.len(), 1);

    Ok(())
}

/// An NFT can reveal a trade price in a CAT that the offer doesn't request, and whoever takes the
/// offer pays that royalty, so it's listed with what the taker pays.
#[tokio::test]
async fn test_royalty_in_unrequested_cat_is_listed() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(2000).await?;
    let bob = app.setup_bls(1000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_royalty_nft(&mut app, 300).await?;

    app.issue_cat(IssueCat {
        name: "RYL".to_string(),
        ticker: "RYL".to_string(),
        amount: Amount::u64(1000),
        revocable: false,
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let cat_id = app.get_cats(GetCats {}).await?.cats[0]
        .asset_id
        .clone()
        .expect("the CAT has an asset id");

    // Sage only reveals trade prices in the assets an offer requests, so this offer is built by
    // hand: the NFT and one mojo of the CAT for 100 mojos of XCH, with a trade price in the CAT.
    let offer = {
        let wallet = app.sage.read().await.wallet()?;
        let mut ctx = SpendContext::new();

        let launcher_id = Address::decode(&nft_id)?.puzzle_hash;
        let asset_id = hex_bytes32(&cat_id)?;

        let mut asset_info = AssetInfo::new();
        asset_info.insert_cat(asset_id, CatAssetInfo::new(None))?;

        let trade_price =
            TradePrice::new(10_000, asset_info.settlement_puzzle_hash(Some(asset_id))?);

        let actions = [
            Action::update_nft(
                Id::Existing(launcher_id),
                vec![],
                Some(TransferNftById::new(None, vec![trade_price])),
            ),
            Action::fee(0),
            Action::send(
                Id::Existing(launcher_id),
                SETTLEMENT_PAYMENT_HASH.into(),
                1,
                Memos::None,
            ),
            Action::send(
                Id::Existing(asset_id),
                SETTLEMENT_PAYMENT_HASH.into(),
                1,
                Memos::None,
            ),
        ];

        let mut spends = wallet.prepare_spends_for_selection(&mut ctx, &[]).await?;
        wallet
            .select_spends(&mut ctx, &mut spends, &actions)
            .await?;

        let mut requested_payments = RequestedPayments::new();
        requested_payments.xch.push(NotarizedPayment::new(
            Offer::nonce(spends.non_settlement_coin_ids()),
            vec![Payment::new(
                wallet.change_p2_puzzle_hash().await?,
                100,
                Memos::None,
            )],
        ));

        spends.conditions.required = spends
            .conditions
            .required
            .extend(requested_payments.assertions(&mut ctx, &asset_info)?);

        let deltas = spends.apply(&mut ctx, &actions)?;
        wallet
            .complete_spends_with_vault_expiration(&mut ctx, &deltas, spends, None)
            .await?;

        let coin_spends = ctx.take();
        let offer = Offer::from_input_spend_bundle(
            &mut ctx,
            SpendBundle::new(coin_spends, Signature::default()),
            requested_payments,
            asset_info,
        )?;

        encode_offer(&offer.to_spend_bundle(&mut ctx)?)?
    };

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    // A 3% royalty on a trade price of 10,000 of a CAT that isn't otherwise paid to the maker.
    let assert_royalty_listed = |taker: &[OfferAsset]| {
        let asset = taker
            .iter()
            .find(|asset| asset.asset.asset_id.as_deref() == Some(cat_id.as_str()))
            .expect("the royalty's CAT is missing from what the taker pays");
        assert_eq!(asset.amount.to_u64(), Some(0));
        assert_eq!(asset.royalty.to_u64(), Some(300));
    };

    let view = app
        .view_offer(ViewOffer {
            offer: offer.clone(),
        })
        .await?;
    assert_royalty_listed(&view.offer.taker);

    // The maker's saved record of the offer lists it too.
    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let offer_id = app.import_offer(ImportOffer { offer }).await?.offer_id;
    let record = app.get_offer(GetOffer { offer_id }).await?.offer;
    assert_royalty_listed(&record.summary.taker);

    Ok(())
}

/// An NFT that one offer sells and another bids for passes straight from the seller to the bidder
/// when both are taken at once, by a wallet that never owns the NFT.
#[tokio::test]
async fn test_take_combined_offer_with_pass_through_nft() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(2).await?;
    let bob = app.setup_bls(1030).await?;
    let carol = app.setup_bls(10).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_royalty_nft(&mut app, 300).await?;

    let nft = || OfferAmount {
        asset_id: Some(nft_id.clone()),
        hidden_puzzle_hash: None,
        amount: Amount::u64(1),
    };
    let xch = |amount| OfferAmount {
        asset_id: None,
        hidden_puzzle_hash: None,
        amount: Amount::u64(amount),
    };
    let make_offer = |offered_assets, requested_assets| MakeOffer {
        require_explicit_terms: false,
        never_expires: None,
        reserve_coins: None,
        confirmed_handles: Vec::new(),
        requested_assets,
        offered_assets,
        fee: Amount::u64(0),
        receive_address: None,
        expires_at_second: None,
        auto_import: false,
        coin_ids: None,
        pre_split_fee: None,
        pre_split_fee_per_cost: None,
    };

    // Alice sells the NFT for 500, and Bob bids 1000 for it.
    let sell_offer = app
        .make_offer(make_offer(vec![nft()], vec![xch(500)]))
        .await?
        .offer;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    let buy_offer = app
        .make_offer(make_offer(vec![xch(1000)], vec![nft()]))
        .await?
        .offer;

    // Carol takes both, paying Alice and the 3% royalty on her price out of Bob's bid.
    app.login(Login { fingerprint: carol }).await?;
    app.wait_for_coins().await;

    let offer = app
        .combine_offers(CombineOffers {
            offers: vec![sell_offer, buy_offer],
        })
        .await?
        .offer;

    // The NFT is on both sides, with the royalty that each side pays for it.
    let view = app
        .view_offer(ViewOffer {
            offer: offer.clone(),
        })
        .await?
        .offer;
    let xch_of = |assets: &[OfferAsset]| {
        let asset = assets
            .iter()
            .find(|asset| asset.asset.asset_id.is_none())
            .expect("missing XCH in offer summary");
        (asset.amount.to_u64(), asset.royalty.to_u64())
    };
    assert_eq!(xch_of(&view.maker), (Some(1000), Some(30)));
    assert_eq!(xch_of(&view.taker), (Some(500), Some(15)));
    find_nft(&view.maker, &nft_id);
    find_nft(&view.taker, &nft_id);

    let summary = app
        .take_offer(TakeOffer {
            offer,
            amount: None,
            fee: Amount::u64(0),
            fee_per_cost: None,
            auto_submit: true,
        })
        .await?
        .summary;
    assert_eq!(summary.fee.to_u64(), Some(0));
    app.wait_for_coins().await;

    let wallet = app.sage.read().await.wallet()?;
    assert_eq!(wallet.db.xch_balance().await?, 495);
    let launcher_id = Address::decode(&nft_id)?.puzzle_hash;
    assert_eq!(wallet.db.nft(launcher_id).await?, None);
    drop(wallet);

    // Bob's wallet wasn't logged in for the take, and against the simulator it only finds the
    // coins from it by syncing from the start.
    app.login(Login { fingerprint: bob }).await?;
    app.resync(Resync {
        fingerprint: bob,
        delete_coins: true,
        delete_assets: false,
        delete_files: false,
        delete_offers: false,
        delete_addresses: false,
        delete_blocks: false,
    })
    .await?;

    let wallet = app.sage.read().await.wallet()?;

    for _ in 0..100 {
        if wallet.db.nft(launcher_id).await?.is_some() {
            break;
        }

        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    assert_ne!(wallet.db.nft(launcher_id).await?, None);
    assert_eq!(wallet.db.xch_balance().await?, 0);

    Ok(())
}

/// Removes an NFT's saved on-chain info from a wallet's database, as for offers imported
/// before that info was saved.
async fn forget_nft_info(app: &TestApp, fingerprint: u32, nft_id: &str) -> Result<()> {
    let path = app.sage.read().await.wallet_db_path(fingerprint)?;
    let pool = sqlx::SqlitePool::connect(&format!("sqlite://{}", path.display())).await?;
    let launcher_id = Address::decode(nft_id)?.puzzle_hash;

    sqlx::query("DELETE FROM nfts WHERE asset_id = (SELECT id FROM assets WHERE hash = ?)")
        .bind(launcher_id.to_vec())
        .execute(&pool)
        .await?;

    pool.close().await;

    Ok(())
}

#[tokio::test]
async fn test_requested_mutable_nft() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(1000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_mutable_nft(&mut app).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    // Bob doesn't own the NFT, so it's looked up from the network.
    let updater = app
        .get_nft_metadata_updater(GetNftMetadataUpdater {
            nft_id: nft_id.clone(),
        })
        .await?;
    assert_eq!(updater.metadata_updater_kind, Some(NftUpdaterKind::Any));
    assert_eq!(updater.name.as_deref(), Some("@alice"));

    let offer = app
        .make_offer(MakeOffer {
            require_explicit_terms: false,
            confirmed_handles: Vec::new(),
            pre_split_fee: None,
            pre_split_fee_per_cost: None,
            reserve_coins: None,
            requested_assets: vec![OfferAmount {
                asset_id: Some(nft_id.clone()),
                hidden_puzzle_hash: None,
                amount: Amount::u64(1),
            }],
            offered_assets: vec![OfferAmount {
                asset_id: None,
                hidden_puzzle_hash: None,
                amount: Amount::u64(1),
            }],
            fee: Amount::u64(0),
            receive_address: None,
            expires_at_second: None,
            never_expires: None,
            auto_import: false,
            coin_ids: None,
        })
        .await?
        .offer;

    // Importing saves the requested NFT's info, even if it wasn't known beforehand.
    forget_nft_info(&app, bob, &nft_id).await?;
    app.import_offer(ImportOffer { offer }).await?;

    let offers = app.get_offers(GetOffers::default()).await?.offers;
    let asset = find_nft(&offers[0].summary.taker, &nft_id);
    assert_eq!(asset.nft_metadata_updater_kind, Some(NftUpdaterKind::Any));
    assert_eq!(asset.asset.name.as_deref(), Some("@alice"));

    // Without saved info, the NFT is reported as unknown rather than append-only.
    forget_nft_info(&app, bob, &nft_id).await?;

    let offers = app.get_offers(GetOffers::default()).await?.offers;
    let asset = find_nft(&offers[0].summary.taker, &nft_id);
    assert_eq!(
        asset.nft_metadata_updater_kind,
        Some(NftUpdaterKind::Unknown)
    );

    Ok(())
}

#[tokio::test]
async fn test_thumbnail_of_requested_nft() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(1000).await?;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_mutable_nft(&mut app).await?;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    // Bob doesn't hold the NFT and hasn't looked it up, so it's unknown to his wallet.
    assert_eq!(nft_thumbnail(&mut app, &nft_id).await?, None);

    app.get_nft_metadata_updater(GetNftMetadataUpdater {
        nft_id: nft_id.clone(),
    })
    .await?;

    // Looking it up saves the NFT, but its data hasn't been downloaded yet. (The download
    // queue doesn't run in tests.)
    assert_eq!(nft_thumbnail(&mut app, &nft_id).await?, None);

    // Once the wallet has a thumbnail of the NFT's data, it's returned even though Bob
    // doesn't hold the NFT.
    // The image hash that `mint_mutable_nft` gives the NFT.
    let data_hash = Bytes32::new([1; 32]);
    let png = vec![1, 2, 3];
    {
        let wallet = app.sage.read().await.wallet()?;
        let mut tx = wallet.db.tx().await?;
        tx.insert_file(data_hash).await?;
        tx.insert_resized_image(data_hash, ResizedImageKind::Thumbnail, png)
            .await?;
        tx.commit().await?;
    }

    assert_eq!(
        nft_thumbnail(&mut app, &nft_id).await?.as_deref(),
        Some("AQID")
    );

    Ok(())
}

async fn nft_thumbnail(app: &mut TestApp, nft_id: &str) -> Result<Option<String>> {
    Ok(app
        .get_nft_thumbnail(GetNftThumbnail {
            nft_id: nft_id.to_string(),
        })
        .await?
        .thumbnail)
}

#[tokio::test]
async fn test_nft_metadata_updater_of_unspent_singleton() -> Result<()> {
    let mut app = TestApp::new().await?;

    let alice = app.setup_bls(1000).await?;
    let bob = app.setup_bls(0).await?;
    let bob_address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;

    app.login(Login { fingerprint: alice }).await?;
    app.wait_for_coins().await;

    let coin_id = app
        .sage
        .read()
        .await
        .wallet()?
        .db
        .selectable_xch_coins()
        .await?[0]
        .coin_id();

    // The coin's only odd child is unspent, so it looks like a singleton that has never
    // been spent since it was launched.
    app.send_xch(SendXch {
        confirmed_handles: Vec::new(),
        address: bob_address,
        amount: Amount::u64(1),
        fee: Amount::u64(1),
        memos: vec![],
        clawback: None,
        auto_submit: true,
        coin_ids: None,
        fee_per_cost: None,
        deduct_fee: false,
    })
    .await?;
    app.wait_for_coins().await;

    app.login(Login { fingerprint: bob }).await?;
    app.wait_for_coins().await;

    let updater = app
        .get_nft_metadata_updater(GetNftMetadataUpdater {
            nft_id: Address::new(coin_id, "nft".to_string()).encode()?,
        })
        .await?;
    assert_eq!(updater.metadata_updater_kind, None);
    assert_eq!(updater.name, None);

    Ok(())
}

/// NFTs, DIDs and options share the assets table with tokens, but a token lookup or a CAT
/// update mustn't treat them as tokens.
#[tokio::test]
async fn test_token_endpoints_ignore_other_assets() -> Result<()> {
    let mut app = TestApp::new().await?;

    let fingerprint = app.setup_bls(1000).await?;
    app.login(Login { fingerprint }).await?;
    app.wait_for_coins().await;

    app.create_did(CreateDid {
        name: "Alice".to_string(),
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;

    let did_id = app.get_dids(GetDids {}).await?.dids[0].launcher_id.clone();
    let did_hash = Address::decode(&did_id)?.puzzle_hash;
    let did_id = hex::encode(did_hash);

    let token = app
        .get_token(GetToken {
            asset_id: Some(did_id.clone()),
        })
        .await?
        .token;
    assert!(token.is_none(), "a DID isn't a token: {token:?}");

    assert!(matches!(
        app.sage.read().await.cache_cat(did_hash, None).await,
        Err(sage::Error::MissingCat(hash)) if hash == did_hash
    ));

    let offer = offer_requesting_cats([(did_hash, None, [1, 2])])?;
    assert!(
        app.view_offer(ViewOffer {
            offer: offer.clone()
        })
        .await
        .is_err()
    );
    assert!(app.import_offer(ImportOffer { offer }).await.is_err());

    let mut record = app
        .get_token(GetToken { asset_id: None })
        .await?
        .token
        .expect("XCH should be a token");
    record.asset_id = Some(did_id);
    record.name = Some("Renamed".to_string());
    assert!(
        app.update_cat(UpdateCat { record }).await.is_err(),
        "a DID can't be updated as a CAT"
    );
    assert_eq!(
        app.get_dids(GetDids {}).await?.dids[0].name.as_deref(),
        Some("Alice")
    );

    Ok(())
}

/// NFTs and DIDs can't be moved by an endpoint that sends or locks up tokens, or have their records
/// replaced by a token's.
#[tokio::test]
async fn test_token_actions_refuse_other_assets() -> Result<()> {
    let mut app = TestApp::new().await?;

    let fingerprint = app.setup_bls(1000).await?;
    app.login(Login { fingerprint }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_mutable_nft(&mut app).await?;
    let did_id = app.get_dids(GetDids {}).await?.dids[0].launcher_id.clone();
    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;

    for id in [&nft_id, &did_id] {
        let hash = hex::encode(Address::decode(id)?.puzzle_hash);
        let common = serde_json::json!({
            "asset_id": hash, "address": address, "addresses": [address], "amount": 1, "fee": 0,
            "max_coins": 2,
            "payments": [{"asset_id": hash, "address": address, "amount": 1}],
            "underlying": {"asset_id": hash, "amount": 1}, "strike": {"amount": 1},
            "expiration_seconds": 4_000_000_000_u64,
            "offered_assets": [{"asset_id": hash, "amount": 1}],
            "requested_assets": [{"amount": 1}],
            "offered_asset": {"asset_id": hash, "amount": 1},
            "requested_asset": {"amount": 1},
        });
        let errors = [
            app.send_cat(serde_json::from_value(common.clone())?)
                .await
                .unwrap_err(),
            app.bulk_send_cat(serde_json::from_value(common.clone())?)
                .await
                .unwrap_err(),
            app.multi_send(serde_json::from_value(common.clone())?)
                .await
                .unwrap_err(),
            app.auto_combine_cat(serde_json::from_value(common.clone())?)
                .await
                .unwrap_err(),
            app.mint_option(serde_json::from_value(common.clone())?)
                .await
                .unwrap_err(),
            app.make_offer(serde_json::from_value(common.clone())?)
                .await
                .unwrap_err(),
            app.make_partial_offer(serde_json::from_value(common.clone())?)
                .await
                .unwrap_err(),
            app.resync_cat(serde_json::from_value(common)?)
                .await
                .unwrap_err(),
        ];
        for error in errors {
            assert!(error.to_string().contains("Missing CAT"), "{error}");
        }
    }

    let xch = serde_json::json!({"asset_id": hex::encode(Bytes32::default())});
    let error = app.resync_cat(serde_json::from_value(xch)?).await;
    assert!(error.unwrap_err().to_string().contains("Missing CAT"));

    // An NFT's own endpoint still changes it.
    app.update_nft(UpdateNft {
        nft_id: nft_id.clone(),
        visible: false,
    })
    .await?;
    let nft = app.get_nft(GetNft { nft_id }).await?.nft.expect("the NFT");
    assert!(!nft.visible);

    Ok(())
}

/// Each record endpoint only changes its own kind of asset, whichever prefix the ID is given.
#[tokio::test]
async fn test_record_endpoints_ignore_other_assets() -> Result<()> {
    let mut app = TestApp::new().await?;

    let fingerprint = app.setup_bls(1000).await?;
    app.login(Login { fingerprint }).await?;
    app.wait_for_coins().await;

    // XCH is stored as a token, with this ID.
    let id = |prefix: &str| Address::new(Bytes32::default(), prefix.to_string()).encode();
    let nft_id = id("nft")?;
    let did_id = id("did:chia:")?;
    let option_id = id("option")?;
    let visible = false;

    let nft = app.update_nft(UpdateNft { nft_id, visible }).await;
    let did = app
        .update_did(UpdateDid {
            did_id,
            name: Some("Renamed".to_string()),
            visible,
        })
        .await;
    let option = app.update_option(UpdateOption { option_id, visible }).await;
    for error in [
        nft.unwrap_err().to_string(),
        did.unwrap_err().to_string(),
        option.unwrap_err().to_string(),
    ] {
        assert!(error.contains("Missing"), "{error}");
    }

    let token = app
        .get_token(GetToken { asset_id: None })
        .await?
        .token
        .expect("XCH should be a token");
    assert!(token.visible);
    assert_ne!(token.name.as_deref(), Some("Renamed"));

    // A DID is still updated by its own endpoint, and by no other.
    app.create_did(CreateDid {
        name: "Alice".to_string(),
        fee: Amount::u64(0),
        auto_submit: true,
        fee_per_cost: None,
    })
    .await?;
    app.wait_for_coins().await;
    let did_id = app.get_dids(GetDids {}).await?.dids[0].launcher_id.clone();
    let hash = Address::decode(&did_id)?.puzzle_hash;
    let nft_id = Address::new(hash, "nft".to_string()).encode()?;
    app.update_nft(UpdateNft { nft_id, visible })
        .await
        .unwrap_err();
    assert!(app.get_dids(GetDids {}).await?.dids[0].visible);
    app.update_did(UpdateDid {
        did_id,
        name: Some("Bob".to_string()),
        visible,
    })
    .await?;
    let did = app.get_dids(GetDids {}).await?.dids.remove(0);
    assert_eq!(did.name.as_deref(), Some("Bob"));
    assert!(!did.visible);

    Ok(())
}

#[tokio::test]
async fn test_records_describe_assets_and_pending_spends() -> Result<()> {
    let mut app = TestApp::new().await?;

    let fingerprint = app.setup_bls(1000).await?;
    app.login(Login { fingerprint }).await?;
    app.wait_for_coins().await;

    let nft_id = mint_mutable_nft(&mut app).await?;

    let nft = app
        .get_nft(GetNft {
            nft_id: nft_id.clone(),
        })
        .await?
        .nft
        .expect("missing nft");
    assert_eq!(nft.display_name.as_deref(), Some("@alice"));
    assert_eq!(nft.transaction_id, None);
    assert_eq!(nft.offer_id, None);

    let did = app.get_dids(GetDids {}).await?.dids.remove(0);
    assert_eq!(did.offer_id, None);

    // Coins looked up by id can be of any asset, so each one says which.
    let coins = app
        .get_coins_by_ids(GetCoinsByIds {
            coin_ids: vec![nft.coin_id.clone(), did.coin_id.clone()],
        })
        .await?
        .coins;
    let nft_coin = coins
        .iter()
        .find(|coin| coin.coin_id == nft.coin_id)
        .expect("missing nft coin");
    assert_eq!(nft_coin.asset_id.as_deref(), Some(nft_id.as_str()));
    let did_coin = coins
        .iter()
        .find(|coin| coin.coin_id == did.coin_id)
        .expect("missing did coin");
    assert_eq!(did_coin.asset_id.as_deref(), Some(did.launcher_id.as_str()));

    // The full puzzle hash includes the singleton layers, so it isn't the address.
    let coin = Coin::new(
        hex_bytes32(&nft_coin.parent_coin_id)?,
        hex_bytes32(&nft_coin.puzzle_hash)?,
        nft_coin.amount.to_u64().expect("amount should fit"),
    );
    assert_eq!(hex::encode(coin.coin_id()), nft.coin_id);
    assert_ne!(
        hex_bytes32(&nft_coin.puzzle_hash)?,
        Address::decode(&nft_coin.address)?.puzzle_hash
    );

    let xch_coin = app
        .get_coins(GetCoins {
            asset_id: None,
            offset: 0,
            limit: 1,
            sort_mode: CoinSortMode::default(),
            filter_mode: CoinFilterMode::default(),
            ascending: false,
        })
        .await?
        .coins
        .remove(0);
    assert_eq!(xch_coin.asset_id, None);

    // A transaction that spends the NFT shows on its record. It's recorded directly, since
    // the transaction queue waits before submitting it.
    let transaction_id = Bytes32::new([7; 32]);
    {
        let wallet = app.sage.read().await.wallet()?;
        let mut tx = wallet.db.tx().await?;
        tx.insert_mempool_item(transaction_id, Signature::default(), 0)
            .await?;
        tx.insert_mempool_coin(transaction_id, hex_bytes32(&nft.coin_id)?, true, false)
            .await?;
        tx.commit().await?;
    }

    let nft = app
        .get_nft(GetNft { nft_id })
        .await?
        .nft
        .expect("missing nft");
    assert_eq!(nft.transaction_id, Some(hex::encode(transaction_id)));

    Ok(())
}

fn hex_bytes32(value: &str) -> Result<Bytes32> {
    Ok(Bytes32::try_from(hex::decode(value)?.as_slice())?)
}
